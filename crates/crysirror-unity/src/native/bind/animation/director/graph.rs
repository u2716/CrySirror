// SPDX-License-Identifier: MPL-2.0
//! Compile serialized Timeline animation/activation tracks to clips bound
//! relative to the track's own asset file. Other PlayableAsset classes
//! require their managed CreatePlayable graph and fail explicitly.
use super::super::{offset::Frame, read_clip, resolve, stream::mask::AvatarMask};
use crate::{
    animator::{Binding, Clip},
    managed::{Fields, Value},
    native::{
        Engine, R, anyhow_err,
        assets::{Files, Source},
        host,
    },
    timeline::TimelineClip,
};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

pub(super) struct Graph {
    pub tracks: Vec<Track>,
    pub duration: f64,
    pub scripts: Vec<String>,
}
pub(super) struct Track {
    pub key: Source,
    pub content: Content,
    pub clips: Vec<Span>,
    pub channels: Vec<(Binding, usize)>,
    placement: Placement,
    mask: Option<AvatarMask>,
    // Override tracks share a single Animator output and bind pose.
    layers: Vec<Track>,
    // A track's decoded curves are immutable. Resolve the first lane once
    // per binding instead of hashing every channel on every frame.
    first: HashMap<Binding, usize>,
}
#[derive(Clone, Copy, Default)]
enum Placement {
    #[default]
    Unchanged,
    Fixed(Frame),
    Scene,
    Auto(Frame),
}

#[derive(Clone, Copy, Default)]
pub(super) struct Origin {
    frame: Frame,
    legacy_scene: bool,
}

impl Placement {
    fn read(f: &Fields) -> R<Self> {
        let track = Frame::read(f, "m_Position", "m_EulerAngles", "m_Rotation")?;
        Ok(match f.int("m_TrackOffset") {
            Some(0) => Self::Fixed(track),
            Some(1) => Self::Scene,
            Some(2) => Self::Auto(track),
            None if f.bool("m_ApplyOffsets") == Some(true) => Self::Fixed(track),
            None if f.bool("m_ApplyOffsets") == Some(false) => Self::Auto(Frame::default()),
            None => Self::Unchanged,
            Some(n) => return Err(host(format!("invalid Timeline TrackOffset {n}"))),
        })
    }
    fn bind(self, scene: Frame, controller: bool) -> Origin {
        match self {
            Self::Scene => Origin {
                frame: scene,
                legacy_scene: false,
            },
            Self::Auto(_) if controller => Origin {
                frame: scene,
                legacy_scene: true,
            },
            Self::Fixed(frame) | Self::Auto(frame) => Origin {
                frame,
                legacy_scene: false,
            },
            Self::Unchanged => Origin::default(),
        }
    }
}

impl Origin {
    fn clip(self, offset: Frame, start: Frame) -> Frame {
        let frame = if self.legacy_scene {
            self.frame
        } else {
            self.frame.compose(offset)
        };
        frame.compose(start)
    }
}

pub(super) enum Content {
    Animation {
        infinite: Option<Arc<Clip>>,
        infinite_frame: Frame,
        offset: f64,
    },
    Activation {
        after: i32,
    },
}
pub(super) struct Span {
    timing: TimelineClip,
    anim: Option<Arc<Clip>>,
    loop_override: Option<bool>,
    offset: Frame,
    start_inverse: Frame,
    pre: i64,
    post: i64,
    pre_seconds: f64,
    post_seconds: f64,
    blend_in: f64,
    blend_out: f64,
    in_curve: Option<Fields>,
    out_curve: Option<Fields>,
}

fn at(files: &mut Files, file: usize, f: &Fields, k: &str) -> R<Option<Source>> {
    resolve(files, file, f.pptr(k).unwrap_or_default())
}
fn class_name(files: &mut Files, src: Source, f: &Fields) -> R<String> {
    let script = at(files, src.file, f, "m_Script")?
        .ok_or_else(|| host("Timeline asset without MonoScript"))?;
    let sf = files.decode(script).map_err(anyhow_err)?;
    Ok(format!(
        "{}.{}",
        sf.string("m_Namespace").unwrap_or_default(),
        sf.string("m_ClassName").unwrap_or_default()
    ))
}

pub(super) fn compile(e: &Engine, asset: Source) -> R<Graph> {
    let mut files = e.files()?;
    let fields = files.decode(asset).map_err(anyhow_err)?;
    let ty = class_name(&mut files, asset, &fields)?;
    if ty != "UnityEngine.Timeline.TimelineAsset" {
        return Err(host(format!("unsupported PlayableAsset graph {ty}")));
    }
    let mut graph = Graph {
        tracks: Vec::new(),
        duration: 0.,
        scripts: Vec::new(),
    };
    let mut slots = HashMap::new();
    let mut clips = HashMap::new();
    fn clip(
        files: &mut Files,
        src: Source,
        slots: &mut HashMap<Source, usize>,
        scripts: &mut Vec<String>,
        cache: &mut HashMap<Source, Arc<Clip>>,
    ) -> R<Arc<Clip>> {
        if let Some(c) = cache.get(&src) {
            return Ok(c.clone());
        }
        let clip = Arc::new(read_clip(files, src, slots, scripts)?);
        cache.insert(src, clip.clone());
        Ok(clip)
    }
    let mut work = Vec::new();
    let mut visited = HashSet::new();
    fn children(
        files: &mut Files,
        file: usize,
        f: &Fields,
        k: &str,
        parent: Option<usize>,
        out: &mut Vec<(Source, Option<usize>)>,
    ) -> R<()> {
        for val in f.array(k).unwrap_or_default().iter().rev() {
            if let Value::PPtr(p) = val
                && let Some(s) = resolve(files, file, *p)?
            {
                out.push((s, parent))
            }
        }
        Ok(())
    }
    if fields.array("m_Tracks").is_none() {
        return Err(host("TimelineAsset track table missing"));
    }
    children(&mut files, asset.file, &fields, "m_Tracks", None, &mut work)?;
    while let Some((key, parent)) = work.pop() {
        if !visited.insert(key) {
            return Err(host("cyclic or repeated Timeline track"));
        }
        let f = files.decode(key).map_err(anyhow_err)?;
        if f.bool("m_Muted").unwrap_or(false) {
            continue;
        }
        let ty = class_name(&mut files, key, &f)?;
        let animation = ty == "UnityEngine.Timeline.AnimationTrack";
        let owner = animation.then(|| parent.unwrap_or(graph.tracks.len()));
        children(&mut files, key.file, &f, "m_Children", owner, &mut work)?;
        let mask = if animation
            && f.bool("m_ApplyAvatarMask").unwrap_or(true)
            && let Some(src) = at(&mut files, key.file, &f, "m_AvatarMask")?
        {
            let mask_fields = files.decode(src).map_err(anyhow_err)?;
            Some(AvatarMask::from_fields(&mask_fields)?)
        } else {
            None
        };
        let content = match ty.as_str() {
            "UnityEngine.Timeline.GroupTrack" => continue,
            "UnityEngine.Timeline.AnimationTrack" => {
                let source = match at(&mut files, key.file, &f, "m_InfiniteClip")? {
                    Some(s) => Some(s),
                    None => at(&mut files, key.file, &f, "m_AnimClip")?,
                };
                let infinite = source
                    .map(|s| clip(&mut files, s, &mut slots, &mut graph.scripts, &mut clips))
                    .transpose()?;
                if let Some(c) = &infinite {
                    graph.duration = graph.duration.max(f64::from(c.duration()));
                }
                let infinite_frame = if f.get("m_InfiniteClipOffsetPosition").is_some()
                    || f.get("m_InfiniteClipOffsetEulerAngles").is_some()
                {
                    Frame::read(
                        &f,
                        "m_InfiniteClipOffsetPosition",
                        "m_InfiniteClipOffsetEulerAngles",
                        "m_InfiniteClipOffsetRotation",
                    )?
                } else {
                    Frame::read(
                        &f,
                        "m_OpenClipOffsetPosition",
                        "m_OpenClipOffsetEulerAngles",
                        "m_OpenClipOffsetRotation",
                    )?
                };
                Content::Animation {
                    infinite,
                    infinite_frame,
                    offset: f
                        .float("m_OpenClipTimeOffset")
                        .or_else(|| f.float("m_InfiniteClipTimeOffset"))
                        .unwrap_or(0.),
                }
            }
            "UnityEngine.Timeline.ActivationTrack" => Content::Activation {
                after: f.int("m_PostPlaybackState").unwrap_or(3) as i32,
            },
            _ => return Err(host(format!("unsupported PlayableDirector track {ty}"))),
        };
        let mut spans = Vec::new();
        for field in f.array("m_Clips").unwrap_or_default() {
            let Value::Struct(c) = field else {
                return Err(host("invalid Timeline clip"));
            };
            let timing = TimelineClip::from_fields(c);
            if !timing.start.is_finite() || !timing.duration.is_finite() || timing.duration < 0. {
                return Err(host("invalid Timeline clip duration"));
            }
            graph.duration = graph.duration.max(timing.end());
            let mut loop_override = None;
            let mut offset = Frame::default();
            let mut remove_start = false;
            let anim = if matches!(content, Content::Animation { .. }) && !timing.asset.is_null() {
                let playable = resolve(&mut files, key.file, timing.asset)?
                    .ok_or_else(|| host("missing Timeline motion asset"))?;
                let pf = files.decode(playable).map_err(anyhow_err)?;
                let ty = class_name(&mut files, playable, &pf)?;
                if ty != "UnityEngine.Timeline.AnimationPlayableAsset" {
                    return Err(host(format!("unsupported animation track playable {ty}")));
                }
                offset = Frame::read(&pf, "m_Position", "m_EulerAngles", "m_Rotation")?;
                remove_start = pf.bool("m_RemoveStartOffset").unwrap_or(false);
                loop_override = match pf.int("m_Loop").unwrap_or(0) {
                    0 => None,
                    1 => Some(true),
                    2 => Some(false),
                    mode => return Err(host(format!("invalid Timeline LoopMode {mode}"))),
                };
                at(&mut files, playable.file, &pf, "m_Clip")?
                    .map(|s| clip(&mut files, s, &mut slots, &mut graph.scripts, &mut clips))
                    .transpose()?
            } else {
                None
            };
            let ease = |blend: &str, ease: &str| {
                c.float(blend)
                    .filter(|v| *v > 0.)
                    .or_else(|| c.float(ease))
                    .unwrap_or(0.)
            };
            let start_inverse = if remove_start {
                anim.as_deref()
                    .map(Frame::start)
                    .unwrap_or_default()
                    .inverse()
            } else {
                Frame::default()
            };
            spans.push(Span {
                timing,
                offset,
                start_inverse,
                anim,
                loop_override,
                pre: c.int("m_PreExtrapolationMode").unwrap_or(0),
                post: c.int("m_PostExtrapolationMode").unwrap_or(0),
                pre_seconds: c.float("m_PreExtrapolationTime").unwrap_or(0.),
                post_seconds: c.float("m_PostExtrapolationTime").unwrap_or(0.),
                blend_in: ease("m_BlendInDuration", "m_EaseInDuration"),
                blend_out: ease("m_BlendOutDuration", "m_EaseOutDuration"),
                in_curve: c.fields("m_MixInCurve").cloned(),
                out_curve: c.fields("m_MixOutCurve").cloned(),
            });
        }
        if matches!(content, Content::Animation { .. }) {
            extrapolation_times(&mut spans);
        }
        let mut channels = Vec::new();
        let mut first = HashMap::new();
        let infinite = match &content {
            Content::Animation { infinite, .. } => infinite.as_deref(),
            _ => None,
        };
        for clip in infinite
            .into_iter()
            .chain(spans.iter().filter_map(|s| s.anim.as_deref()))
        {
            for b in &clip.bindings {
                if mask.as_ref().is_some_and(|m| m.binding_weight(b) == 0.) {
                    continue;
                }
                first.entry(b.clone()).or_insert_with(|| {
                    let first = channels.len();
                    channels.extend((0..b.curves).map(|k| (b.clone(), k)));
                    first
                });
            }
        }
        // An otherwise empty parent may acquire root curves from an override.
        let placement = if animation && parent.is_none() {
            Placement::read(&f)?
        } else {
            Placement::Unchanged
        };
        let track = Track {
            mask,
            layers: Vec::new(),
            placement,
            first,
            channels,
            key,
            content,
            clips: spans,
        };
        if let Some(index) = parent.filter(|_| animation) {
            graph.tracks[index].add_layer(track);
        } else {
            graph.tracks.push(track);
        }
    }
    if fields.int("m_DurationMode") == Some(1) {
        graph.duration = fields.float("m_FixedDuration").unwrap_or(0.)
    } else if graph.duration > 0. {
        // TimelineAsset.CalculateDuration returns OneTickBefore the maximum
        // TrackAsset.end, so evaluating duration still samples that final clip.
        const TICK: f64 = 1.0e-12;
        graph.duration = ((graph.duration / TICK).round() - 1.).max(0.) * TICK;
    }
    Ok(graph)
}

fn extrapolation_times(spans: &mut [Span]) {
    // TrackAsset.UpdateDuration calculates these after deserialization.
    const EPS: f64 = 1.0e-14;
    spans.sort_by(|a, b| a.timing.start.total_cmp(&b.timing.start));
    let ranges: Vec<_> = spans
        .iter()
        .map(|s| (s.timing.start, s.timing.end(), s.post))
        .collect();
    for (i, span) in spans.iter_mut().enumerate() {
        let (start, end, _) = ranges[i];
        let mut after = f64::INFINITY;
        for (j, &(other, other_end, _)) in ranges.iter().enumerate() {
            if j == i {
                continue;
            }
            let gap = other - end;
            if gap >= -EPS {
                after = after.min(gap);
            }
            if other <= end && other_end > end {
                after = 0.;
            }
        }
        span.post_seconds = if after <= 1000. * EPS { 0. } else { after };
        if i == 0 {
            span.pre_seconds = start.max(0.);
            continue;
        }
        let mut nearest = None;
        let mut gap = f64::INFINITY;
        for &(_, previous_end, previous_post) in &ranges[..i] {
            let distance = start - previous_end;
            if distance < 0. {
                gap = 0.;
                break;
            }
            if distance < gap {
                nearest = Some(previous_post);
                gap = distance;
            }
        }
        span.pre_seconds = if gap <= 1000. * EPS || nearest.is_some_and(|post| post != 0) {
            0.
        } else {
            gap
        };
    }
}

fn extrapolate(x: f64, d: f64, mode: i64) -> f64 {
    if d == 0. {
        return 0.;
    }
    match mode {
        1 => x.clamp(0., d),
        2 if x < 0. => d - (-x % d),
        2 if x > d => x % d,
        2 => x,
        3 => d - (x.rem_euclid(2. * d) - d).abs(),
        _ => x,
    }
}

impl Span {
    fn local(&self, t: f64) -> Option<f64> {
        let c = &self.timing;
        let rel = t - c.start;
        let local = if c.contains(t) {
            rel
        } else if t < c.start && self.pre != 0 && -rel <= self.pre_seconds {
            extrapolate(rel, c.duration, self.pre)
        } else if t >= c.end() && self.post != 0 && t - c.end() < self.post_seconds {
            extrapolate(rel, c.duration, self.post)
        } else {
            return None;
        };
        Some(if t < 0. {
            t
        } else {
            c.clip_in + local * c.time_scale
        })
    }
    fn weight(&self, t: f64) -> f32 {
        let curve = |f: Option<&Fields>, time: f64, invert: bool| {
            let x = time.clamp(0., 1.) as f32;
            let v = f
                .and_then(|f| crate::particles::curve(f, x))
                .unwrap_or_else(|| {
                    let v = x * x * (3. - 2. * x);
                    if invert { 1. - v } else { v }
                });
            v.clamp(0., 1.)
        };
        let attack = if self.blend_in > 0. {
            curve(
                self.in_curve.as_ref(),
                (t - self.timing.start) / self.blend_in,
                false,
            )
        } else {
            1.
        };
        let release = if self.blend_out > 0. {
            curve(
                self.out_curve.as_ref(),
                (t - self.timing.end() + self.blend_out) / self.blend_out,
                true,
            )
        } else {
            1.
        };
        attack * release
    }
}

fn rotation(b: &Binding) -> bool {
    b.class_id == 4 && b.attribute == 2 && !b.pptr && b.curves == 4
}

impl Track {
    fn add_layer(&mut self, mut layer: Track) {
        for (binding, k) in layer.channels.drain(..) {
            if k == 0 && !self.first.contains_key(&binding) {
                self.first.insert(binding.clone(), self.channels.len());
                self.channels
                    .extend((0..binding.curves).map(|k| (binding.clone(), k)));
            }
        }
        layer.first.clear();
        self.layers.push(layer);
    }
    #[cfg(test)]
    pub(super) fn test_animation(key: Source) -> Self {
        Self {
            key,
            layers: vec![],
            mask: None,
            content: Content::Animation {
                infinite: None,
                infinite_frame: Frame::default(),
                offset: 0.,
            },
            clips: Vec::new(),
            channels: Vec::new(),
            placement: Placement::Unchanged,
            first: HashMap::new(),
        }
    }

    pub(super) fn active(&self, t: f64) -> bool {
        self.clips
            .iter()
            .any(|c| c.local(t).is_some() && c.weight(t) > 0.)
    }
    pub(super) fn origin(&self, e: &Engine, animator: i32, root: i32) -> R<Origin> {
        if !matches!(self.placement, Placement::Scene | Placement::Auto(_)) {
            return Ok(self.placement.bind(Frame::default(), false));
        }
        let controller = matches!(self.placement, Placement::Auto(_))
            && crate::native::bind::props::with_fields(e, animator, |f, _| {
                f.pptr("m_Controller").is_some_and(|p| !p.is_null())
            })?;
        let world = e.world()?;
        let t = world.transform_of(root)?;
        let scene = Frame::new(world.local_position(t)?, world.tr(t)?.rotation);
        Ok(self.placement.bind(scene, controller))
    }

    pub(super) fn sample(
        &self,
        t: f64,
        rest: &[Option<f32>],
        origin: Origin,
    ) -> Vec<(Binding, usize, f32)> {
        let mut sums = vec![0f32; self.channels.len()];
        let mut weights = vec![0f32; self.channels.len()];
        let mut values = rest.to_vec();
        for layer in std::iter::once(self).chain(&self.layers) {
            sums.fill(0.);
            weights.fill(0.);
            layer.accumulate(t, origin, &self.first, &mut sums, &mut weights);
            for (i, (b, k)) in self.channels.iter().enumerate() {
                if *k != 0 || weights[i] <= 0. {
                    continue;
                }
                let mask = layer.mask.as_ref().map_or(1., |m| m.binding_weight(b));
                if mask <= 0. {
                    continue;
                }
                // Blend the normalized clip mixer against the previous layer,
                // never against the scene rest pose again.
                let influence = weights[i].min(1.) * mask;
                if rotation(b) {
                    let mut q = glam::Quat::from_slice(&sums[i..]) * (influence / weights[i]);
                    if influence < 1.
                        && let [Some(x), Some(y), Some(z), Some(w)] = values[i..i + 4]
                    {
                        let base = glam::Quat::from_xyzw(x, y, z, w);
                        if base.dot(q) < 0. {
                            q = -q;
                        }
                        q = q + base * (1. - influence);
                    }
                    let q = crate::native::world::unit_rotation(q);
                    values[i..i + 4].copy_from_slice(&q.to_array().map(Some));
                } else if b.pptr {
                    if influence >= 0.5 {
                        values[i] = Some(sums[i]);
                    }
                } else {
                    for j in i..i + b.curves {
                        let sample = sums[j] / weights[j];
                        values[j] = Some(match values[j] {
                            Some(base) if influence < 1. => {
                                sample * influence + (1. - influence) * base
                            }
                            _ => sample,
                        });
                    }
                }
            }
        }
        self.channels
            .iter()
            .zip(values)
            .filter_map(|((b, k), v)| Some((b.clone(), *k, v?)))
            .collect()
    }

    fn accumulate(
        &self,
        t: f64,
        origin: Origin,
        first: &HashMap<Binding, usize>,
        sums: &mut [f32],
        weights: &mut [f32],
    ) {
        let mut mix = |clip: &Clip, time: f64, weight: f32, looping: bool, frame: Frame| {
            let mut samples = clip.sample_with_loop(time as f32, looping);
            frame.apply(clip, &mut samples);
            let mut lane = 0;
            for b in &clip.bindings {
                let curve = &samples[lane..lane + b.curves];
                lane += b.curves;
                let Some(&i) = first.get(b) else { continue };
                if b.pptr {
                    if weight > weights[i] {
                        sums[i] = curve[0];
                        weights[i] = weight;
                    }
                    continue;
                }
                // q and -q encode the same orientation. Linear mixing
                // must first put the two quaternions in one hemisphere.
                let sign = if rotation(b)
                    && weights[i] > 0.
                    && glam::Quat::from_slice(&sums[i..]).dot(glam::Quat::from_slice(curve)) < 0.
                {
                    -1.
                } else {
                    1.
                };
                for (k, &v) in curve.iter().enumerate() {
                    sums[i + k] += v * weight * sign;
                    weights[i + k] += weight;
                }
            }
        };
        if let Content::Animation {
            infinite: Some(c),
            offset,
            infinite_frame,
        } = &self.content
            && self.clips.is_empty()
        {
            // Timeline compiles its infinite clip with LoopMode.Off.
            mix(
                c,
                t + offset,
                1.,
                false,
                origin.clip(*infinite_frame, Frame::default()),
            )
        }
        for span in &self.clips {
            if let Some(c) = &span.anim
                && let Some(local) = span.local(t)
            {
                let w = span.weight(t);
                if w > 0. {
                    mix(
                        c,
                        local,
                        w,
                        span.loop_override.unwrap_or(c.looping),
                        origin.clip(span.offset, span.start_inverse),
                    );
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{PPtr, animator::crc32};

    fn object(entries: impl IntoIterator<Item = (&'static str, Value)>) -> Value {
        Value::Struct(Fields(
            entries
                .into_iter()
                .map(|(key, v)| (key.into(), v))
                .collect(),
        ))
    }
    fn alpha_clip(alpha: f32) -> Arc<Clip> {
        let data = object([(
            "m_ConstantClip",
            object([("data", Value::Floats(vec![alpha]))]),
        )]);
        let binding = object([
            ("attribute", Value::Int(i64::from(crc32("m_Alpha")))),
            ("typeID", Value::Int(225)),
        ]);
        let Value::Struct(fields) = object([
            (
                "m_MuscleClip",
                object([
                    ("m_Clip", object([("data", data)])),
                    ("m_StopTime", Value::Float(1.)),
                ]),
            ),
            (
                "m_ClipBindingConstant",
                object([("genericBindings", Value::Array(vec![binding]))]),
            ),
        ]) else {
            unreachable!()
        };
        Arc::new(Clip::decode(&fields).unwrap())
    }
    fn motion_clip(sign: f32) -> Arc<Clip> {
        let binding = |attribute, path| {
            object([
                ("typeID", Value::Int(4)),
                ("attribute", Value::Int(attribute)),
                ("path", Value::Int(path)),
            ])
        };
        let mut values = Vec::new();
        for x in [4., 6.] {
            values.extend([x, 0., 1.]);
            values.extend(
                (glam::Quat::from_rotation_y(std::f32::consts::FRAC_PI_2) * sign).to_array(),
            );
            values.extend([9., 8., 7.]);
            values.extend([2., 3., 4.]);
        }
        let dense = object([
            ("m_FrameCount", Value::Int(2)),
            ("m_CurveCount", Value::Int(13)),
            ("m_SampleRate", Value::Float(1.)),
            ("m_SampleArray", Value::Floats(values)),
        ]);
        let Value::Struct(fields) = object([
            (
                "m_MuscleClip",
                object([
                    ("m_Clip", object([("m_DenseClip", dense)])),
                    ("m_StopTime", Value::Float(1.)),
                    ("m_LoopTime", Value::Bool(true)),
                ]),
            ),
            (
                "m_ClipBindingConstant",
                object([(
                    "genericBindings",
                    Value::Array(vec![
                        binding(1, 0),
                        binding(2, 0),
                        binding(1, 100),
                        binding(3, 0),
                    ]),
                )]),
            ),
        ]) else {
            unreachable!()
        };
        Arc::new(Clip::decode(&fields).unwrap())
    }

    #[test]
    fn root_frame_precedes_child_pose_and_infinite_clips_hold() -> anyhow::Result<()> {
        use glam::{Quat, Vec3};
        let clip = motion_clip(1.);
        let mut channels = Vec::new();
        let mut first = HashMap::new();
        for b in &clip.bindings {
            first.insert(b.clone(), channels.len());
            channels.extend((0..b.curves).map(|k| (b.clone(), k)));
        }
        let fields = Fields(vec![
            ("m_TrackOffset".into(), Value::Int(0)),
            ("m_Position".into(), Value::Floats(vec![10., 0., 0.])),
            ("m_EulerAngles".into(), Value::Floats(vec![0., 90., 0.])),
        ]);
        let mut track = Track {
            layers: vec![],
            mask: None,
            key: Source {
                file: 0,
                path_id: 1,
            },
            channels,
            first,
            content: Content::Animation {
                infinite: Some(clip.clone()),
                offset: 0.,
                infinite_frame: Frame::default(),
            },
            clips: vec![],
            placement: Placement::read(&fields)?,
        };
        let scene = Frame::new(Vec3::Y * 10., Quat::IDENTITY);
        let fixed = track.placement.bind(scene, false);
        let pose = |tr: &Track, t, origin| {
            tr.sample(t, &[None; 13], origin)
                .into_iter()
                .map(|(_, _, x)| x)
                .collect::<Vec<_>>()
        };
        let held = pose(&track, 1.5, Origin::default());
        assert_eq!(held[0], 6.);
        assert_eq!(&held[7..], &[9., 8., 7., 2., 3., 4.]);
        let span = |clip: Arc<Clip>| Span {
            timing: TimelineClip {
                start: 0.,
                duration: 3.,
                clip_in: 0.,
                time_scale: 1.,
                asset: PPtr::default(),
                display_name: String::new(),
            },
            start_inverse: Frame::start(&clip).inverse(),
            anim: Some(clip),
            offset: Frame::new(Vec3::Z, Quat::IDENTITY),
            loop_override: None,
            pre: 0,
            post: 0,
            pre_seconds: 0.,
            post_seconds: 0.,
            blend_in: 0.,
            blend_out: 0.,
            in_curve: None,
            out_curve: None,
        };
        track.clips.push(span(clip));
        let check = |values: &[f32], expected: Vec3| {
            assert!(
                Vec3::from_slice(values).abs_diff_eq(expected, 1e-4),
                "{values:?} vs {expected:?}"
            );
            assert_eq!(&values[7..], &[9., 8., 7., 2., 3., 4.]);
        };
        check(&pose(&track, 0., fixed), Vec3::X * 11.);
        check(&pose(&track, 1.5, fixed), Vec3::X * 12.);
        check(
            &pose(&track, 1.5, Placement::Scene.bind(scene, false)),
            scene.position + Vec3::Z * 2.,
        );
        check(
            &pose(&track, 1.5, Placement::Auto(fixed.frame).bind(scene, true)),
            scene.position + Vec3::Z,
        );
        track.clips[0].loop_override = Some(false);
        check(&pose(&track, 1.5, fixed), Vec3::X * 13.);
        track.clips.push(span(motion_clip(-1.)));
        // Keep the original opposite signs, rather than cancelling the
        // first key in each input before they meet at the mixer.
        for c in &mut track.clips {
            c.start_inverse = Frame::default();
        }
        let mixed = pose(&track, 0.5, Origin::default());
        let expected = Quat::from_rotation_y(std::f32::consts::FRAC_PI_2);
        assert!(Quat::from_slice(&mixed[3..]).dot(expected).abs() > 0.99999);
        Ok(())
    }

    #[test]
    fn extrapolation_holds_the_outgoing_clip_through_the_gap() {
        let span = |start, post| Span {
            timing: TimelineClip {
                start,
                duration: 1.,
                clip_in: 0.,
                time_scale: 1.,
                asset: PPtr::default(),
                display_name: String::new(),
            },
            anim: None,
            start_inverse: Frame::default(),
            offset: Frame::default(),
            loop_override: None,
            pre: 1,
            post,
            pre_seconds: 0.,
            post_seconds: 0.,
            blend_in: 0.,
            blend_out: 0.,
            in_curve: None,
            out_curve: None,
        };
        let mut spans = [span(4., 1), span(1., 1)];
        extrapolation_times(&mut spans);
        assert_eq!(spans[0].local(0.), Some(0.));
        assert_eq!(spans[0].local(3.), Some(1.));
        assert_eq!(spans[1].local(3.), None);
        assert_eq!(spans[0].local(4.), None);
        assert_eq!(spans[1].local(4.), Some(0.));
        assert_eq!(spans[1].local(12.), Some(1.));
        spans[0].post = 0;
        extrapolation_times(&mut spans);
        assert_eq!(spans[0].local(3.), None);
        assert_eq!(spans[1].local(3.), Some(0.));
    }
    #[test]
    fn timeline_fades_from_rest_blends_overlaps_and_releases() {
        let fading = |start, alpha| Span {
            timing: TimelineClip {
                start,
                duration: 1.,
                clip_in: 0.,
                time_scale: 1.,
                asset: PPtr::default(),
                display_name: String::new(),
            },
            anim: Some(alpha_clip(alpha)),
            start_inverse: Frame::default(),
            offset: Frame::default(),
            loop_override: None,
            pre: 0,
            post: 0,
            pre_seconds: 0.,
            post_seconds: 0.,
            blend_in: 1.,
            blend_out: 0.,
            in_curve: None,
            out_curve: None,
        };
        let first = fading(0., 1.);
        let channel = (first.anim.as_ref().unwrap().bindings[0].clone(), 0);
        let track = Track {
            layers: vec![],
            mask: None,
            key: Source {
                file: 0,
                path_id: 1,
            },
            content: Content::Animation {
                infinite: None,
                infinite_frame: Frame::default(),
                offset: 0.,
            },
            placement: Placement::Unchanged,
            clips: vec![first, fading(0., 0.5)],
            first: HashMap::from([(channel.0.clone(), 0)]),
            channels: vec![channel],
        };
        assert_eq!(track.sample(-1., &[Some(0.2)], Origin::default())[0].2, 0.2);
        assert!(!track.active(0.));
        let result = track.sample(0.25, &[Some(0.2)], Origin::default())[0].2;
        // Hermite(0.25) = 5/32 on each input. The remaining 22/32 is rest.
        assert!((result - (1.5 * 5. / 32. + 0.2 * 22. / 32.)).abs() < 1e-6);
        assert_eq!(
            track.sample(0.75, &[Some(0.2)], Origin::default())[0].2,
            0.75
        );
        assert_eq!(track.sample(2., &[Some(0.2)], Origin::default())[0].2, 0.2);

        let mut parent = Track::test_animation(Source {
            file: 0,
            path_id: 7,
        });
        parent.add_layer(track);
        // The parent has no animation of its own. It must still bind all
        // override channels. A second layer must fade from the first layer.
        let mut top = Track::test_animation(Source {
            file: 0,
            path_id: 8,
        });
        top.clips.push(fading(0.25, 0.25));
        top.channels = parent.channels.clone();
        parent.add_layer(top);
        assert_eq!(parent.channels.len(), 1);
        assert_eq!(
            parent.sample(0.75, &[Some(0.2)], Origin::default())[0].2,
            0.5
        );
        assert_eq!(
            parent.sample(1.5, &[Some(0.2)], Origin::default())[0].2,
            0.2
        );
    }

    #[test]
    fn override_layers_share_track_offsets_and_respect_transform_paths() -> anyhow::Result<()> {
        let layer = |path_id, offset, sign| {
            let mut layer = Track::test_animation(Source { file: 0, path_id });
            let clip = motion_clip(sign);
            for b in &clip.bindings {
                layer.channels.extend((0..b.curves).map(|k| (b.clone(), k)));
            }
            layer.content = Content::Animation {
                infinite: Some(clip),
                infinite_frame: Frame::new(glam::Vec3::X * offset, glam::Quat::IDENTITY),
                offset: 0.,
            };
            layer
        };
        let mut track = Track::test_animation(Source {
            file: 0,
            path_id: 1,
        });
        track.add_layer(layer(2, 1., 1.));
        let mut top = layer(3, 5., -1.);
        top.mask = Some(AvatarMask::from_fields(&Fields(vec![
            ("m_Mask".into(), Value::Array(vec![Value::Int(1); 13])),
            (
                "m_Elements".into(),
                Value::Array(vec![object([
                    ("m_Path", Value::String(String::new())),
                    ("m_Weight", Value::Float(0.5)),
                ])]),
            ),
        ]))?);
        track.add_layer(top);
        let origin = Placement::Fixed(Frame::new(glam::Vec3::X * 10., glam::Quat::IDENTITY))
            .bind(Frame::default(), false);
        let pose: Vec<_> = track
            .sample(0., &[None; 13], origin)
            .into_iter()
            .map(|(_, _, v)| v)
            .collect();
        assert_eq!(pose.len(), 13);
        assert_eq!(pose[0], 17.);
        assert_eq!(&pose[7..10], &[9., 8., 7.]);
        let rot = glam::Quat::from_rotation_y(std::f32::consts::FRAC_PI_2);
        assert!(glam::Quat::from_slice(&pose[3..]).dot(rot).abs() > 0.99999);
        Ok(())
    }
}
