// SPDX-License-Identifier: MPL-2.0
//! SYS4485's native Cubism motion queue. The shared Web motion player
//! uses doubles and a different fade-out policy. Feed the shared Core model
//! directly with AGE's float samples and persist only its parameter changes.
use super::*;
use crate::age::live::Motion;
use crysirror_puppet_live2d::{cubism4::Model, motion::Target};

#[derive(serde::Deserialize)]
#[serde(rename_all = "PascalCase")]
struct File {
    meta: Meta,
    curves: Vec<Raw>,
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Meta {
    duration: f32,
    curve_count: usize,
    total_segment_count: Option<usize>,
    total_point_count: Option<usize>,
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Raw {
    target: String,
    id: String,
    fade_in_time: Option<f32>,
    fade_out_time: Option<f32>,
    segments: Vec<f32>,
}

struct Curve {
    target: Target,
    id: String,
    fade: [f32; 2],
    first: [f32; 2],
    segments: Vec<Segment>,
}

struct Segment {
    end: [f32; 2],
    kind: SegmentKind,
}

enum SegmentKind {
    Linear,
    Bezier(f32, f32),
    Step,
    Inverse,
}

pub(in crate::player) struct Data {
    duration: f32,
    curves: Vec<Curve>,
}

impl Data {
    pub(super) fn parse(bytes: &[u8]) -> Result<Self> {
        // 570610. AGE explicitly sets Loop from 34E and replaces both
        // motion fades (initially zero), irrespective of the JSON metadata.
        let File { meta, curves: raw } =
            serde_json::from_slice(bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(bytes))
                .context("AGE Live2D motion3 JSON")?;
        ensure!(
            meta.duration.is_finite() && meta.duration >= 0.,
            "invalid motion3 duration"
        );
        ensure!(
            raw.len() == meta.curve_count && raw.len() <= 65536,
            "invalid motion3 curve count"
        );
        let mut curves = Vec::with_capacity(raw.len());
        let (mut points, mut segments) = (raw.len(), 0usize);
        for r in raw {
            let target = match r.target.as_str() {
                "Model" => Target::Model,
                "Parameter" => Target::Parameter,
                "PartOpacity" => Target::PartOpacity,
                _ => bail!("unknown motion3 target {}", r.target),
            };
            let fade = [
                r.fade_in_time.unwrap_or(-1.),
                r.fade_out_time.unwrap_or(-1.),
            ];
            let v = &r.segments;
            ensure!(
                !r.id.is_empty() && v.len() >= 2 && v.iter().chain(&fade).all(|n| n.is_finite()),
                "invalid motion3 curve"
            );
            let mut curve = Curve {
                target,
                id: r.id,
                fade,
                first: [v[0], v[1]],
                segments: Vec::new(),
            };
            let mut rest = &v[2..];
            while let Some(&code) = rest.first() {
                let len = if code.trunc() == 1. { 7 } else { 3 };
                ensure!(rest.len() >= len, "truncated motion3 segment");
                let kind = match code as i32 {
                    0 => SegmentKind::Linear,
                    // 56F660 interpolates by span regardless of control
                    // point times or AreBeziersRestricted.
                    1 => SegmentKind::Bezier(rest[2], rest[4]),
                    2 => SegmentKind::Step,
                    3 => SegmentKind::Inverse,
                    _ => bail!("unknown motion3 segment {code}"),
                };
                points += (len - 1) / 2;
                segments += 1;
                ensure!(points <= 1 << 22, "motion3 point budget exceeded");
                curve.segments.push(Segment {
                    end: [rest[len - 2], rest[len - 1]],
                    kind,
                });
                rest = &rest[len..];
            }
            curves.push(curve);
        }
        ensure!(
            meta.total_segment_count.is_none_or(|n| n == segments)
                && meta.total_point_count.is_none_or(|n| n == points),
            "motion3 segment/point count mismatch"
        );
        Ok(Self {
            duration: meta.duration,
            curves,
        })
    }
}

impl Curve {
    fn value(&self, time: f32) -> f32 {
        // 570290: a key exactly on the boundary belongs to the next span.
        let [mut at, mut a] = self.first;
        for segment in &self.segments {
            let [end, b] = segment.end;
            if time < end {
                let r = ((time - at) / (end - at)).max(0.);
                let mix = |x: f32, y: f32| (y - x) * r + x;
                return match segment.kind {
                    SegmentKind::Linear => mix(a, b),
                    SegmentKind::Step => a,
                    SegmentKind::Inverse => b,
                    SegmentKind::Bezier(c, d) => {
                        let mid = mix(c, d);
                        mix(mix(mix(a, c), mid), mix(mid, mix(d, b)))
                    }
                };
            }
            at = end;
            a = b;
        }
        a
    }
}

fn ease(seconds: f32, duration: f32) -> f32 {
    if duration == 0. {
        return 1.;
    }
    let share = seconds / duration;
    if share >= 1. {
        1.
    } else if share > 0. {
        0.5 - 0.5 * (std::f64::consts::PI * f64::from(share)).cos() as f32
    } else {
        0.
    }
}

impl Data {
    fn update(
        &self,
        parameters: &mut [f32],
        defs: &crysirror_puppet_live2d::moc3::Parameters,
        indices: &BTreeMap<&str, usize>,
        pose: &mut BTreeMap<String, f32>,
        entry: &mut Motion,
        now: f32,
    ) -> Result<bool> {
        if entry.c3_start.is_none() && !entry.looping && self.duration > 0. {
            entry.c3_end = Some(now + self.duration);
        }
        let start = *entry.c3_start.get_or_insert(now);
        let elapsed = (now - start).max(0.);
        let mut time = elapsed;
        if entry.looping {
            ensure!(self.duration > 0., "zero-duration motion3 loop");
            // The native loop subtracts while strictly greater (not >=).
            // Reject input that would stall in float subtraction.
            ensure!(
                time / self.duration <= 65536.,
                "motion3 loop step budget exceeded"
            );
            while time > self.duration {
                time -= self.duration;
            }
        }
        let fades = [entry.fade_in, entry.fade_out].map(|ms| ms.unwrap_or(0) as f32 / 1000.);
        let weight = |[a, b]: [f32; 2]| {
            let fin = if a < 0. { fades[0] } else { a };
            let fout = if b < 0. { fades[1] } else { b };
            ease(elapsed, fin) * entry.c3_end.map_or(1., |end| ease(end - now, fout))
        };
        let base = weight([-1.; 2]);
        // 56F950 scans exactly three consecutive runs. AGE installs no
        // eye-blink or lip-sync parameter IDs, so Model curves have no target.
        let mut curves = self.curves.iter().peekable();
        while curves.next_if(|c| c.target == Target::Model).is_some() {}
        for target in [Target::Parameter, Target::PartOpacity] {
            while let Some(c) = curves.next_if(|c| c.target == target) {
                let index = indices.get(c.id.as_str()).copied();
                let source =
                    index.map_or_else(|| pose.get(&c.id).copied().unwrap_or(0.), |i| parameters[i]);
                let mut value = c.value(time);
                if target == Target::Parameter {
                    let w = if c.fade.iter().all(|&f| f < 0.) {
                        base
                    } else {
                        weight(c.fade)
                    };
                    value = source + (value - source) * w;
                }
                // 563570 applies even PartOpacity to a parameter. Absent
                // IDs are independent, unclamped values in the side table.
                if let Some(i) = index {
                    value = value.min(defs.max[i]).max(defs.min[i]);
                    parameters[i] = value;
                }
                ensure!(value.is_finite(), "motion3 nonfinite parameter {}", c.id);
                if let Some(v) = pose.get_mut(&c.id) {
                    *v = value;
                } else {
                    ensure!(pose.len() < 65536, "motion3 pose budget");
                    pose.insert(c.id.clone(), value);
                }
            }
        }
        if elapsed >= self.duration {
            if !entry.looping {
                return Ok(false);
            }
            entry.c3_start = Some(now);
        }
        if entry.c3_end.is_some_and(|e| now > e) {
            return Ok(false);
        }
        // 567A80 / 57D6D0 pass a boolean as seconds, *after* this
        // sample. The captured fade does not shorten a one-shot's end.
        if let Some(fade) = entry.requested_fade.take() {
            entry.c3_end.get_or_insert(now + if fade { 1. } else { 0. });
        }
        Ok(true)
    }
}

pub(super) fn sample(
    model: &mut Model,
    tracks: &BTreeMap<u32, Data>,
    slot: &mut Slot,
    now: u64,
) -> Result<()> {
    if !slot.activated || slot.release != 0 {
        return Ok(());
    }
    let Some(last) = slot.last_update else {
        slot.last_update = Some(now);
        return Ok(());
    };
    if now <= last {
        return Ok(());
    }
    slot.last_update = Some(now);
    // 4A9380: only selector 1 resumes A. This update advances no
    // queue time and does not touch the parameters.
    if slot.motions.is_empty()
        && slot.which == 1
        && let Some(a) = slot.held[0]
    {
        slot.motions.push(a);
        return Ok(());
    }
    slot.queue_time += (now - last) as f32 / 1000.;
    if slot.motions.is_empty() {
        return Ok(());
    }
    let moc = model.moc().clone();
    let defs = &moc.parameters;
    let indices = defs
        .ids
        .iter()
        .enumerate()
        .map(|(i, k)| (k.as_str(), i))
        .collect();
    let mut kept = 0;
    for k in 0..slot.motions.len() {
        let entry = &mut slot.motions[k];
        let data = tracks
            .get(&entry.file)
            .context("AGE Live2D motion3 not resident")?;
        if data.update(
            &mut model.parameters,
            defs,
            &indices,
            &mut slot.pose,
            entry,
            slot.queue_time,
        )? {
            slot.motions.swap(k, kept);
            kept += 1;
        }
    }
    slot.motions.truncate(kept);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crysirror_puppet_live2d::moc3::Moc3;
    use serde_json::json;

    fn model() -> Result<Model> {
        let mut moc = Moc3::default();
        moc.parameters.ids = vec!["x".into()];
        moc.parameters.default = vec![0.];
        moc.parameters.min = vec![-10.];
        moc.parameters.max = vec![10.];
        moc.parts.ids = vec!["opacity".into()];
        moc.parts.visible = vec![true];
        Model::new(std::sync::Arc::new(moc))
    }
    fn slot(entry: Motion) -> Slot {
        let mut s = Slot::default();
        s.cubism3 = true;
        s.activated = true;
        s.last_update = Some(0);
        s.motions.push(entry);
        s
    }
    fn data(curves: serde_json::Value) -> Result<Data> {
        Data::parse(&serde_json::to_vec(&json!({
            "Meta":{"CurveCount":curves.as_array().unwrap().len(),"Duration":1,"Fps":30,
                "Loop":true,"FadeInTime":99,"FadeOutTime":99,"AreBeziersRestricted":false},
            "Curves":curves
        }))?)
    }
    fn constant(n: f32) -> Result<Data> {
        data(json!([{"Target":"Parameter","Id":"x","Segments":[0,n,0,1,n]}]))
    }

    #[test]
    fn motion3_segment_modes_span_bezier_and_bad_streams() -> Result<()> {
        let d = data(json!([{"Target":"Parameter","Id":"x",
            "Segments":[0,0,1,0.05,0,0.1,0,1,8,2,2,3,3,3,7,0,4,1]}]))?;
        let c = &d.curves[0];
        assert_eq!(c.value(0.5), 1.);
        assert_eq!(c.value(1.5), 8.);
        assert_eq!(c.value(2.), 7.);
        assert_eq!(c.value(3.5), 4.);
        assert_eq!(c.value(15.), 1.);
        for segments in [json!([0, 0, 1, 0.1, 2]), json!([0, 0, 4, 1, 8])] {
            assert!(data(json!([{"Target":"Parameter","Id":"x","Segments":segments}])).is_err());
        }
        Ok(())
    }

    #[test]
    fn motion3_ordered_runs_write_clamped_parameter_and_unweighted_virtual_part() -> Result<()> {
        let d = data(json!([
            {"Target":"Model","Id":"EyeBlink","Segments":[0,0,0,1,0]},
            {"Target":"Parameter","Id":"x","FadeInTime":1,"Segments":[0,30,0,1,30]},
            {"Target":"PartOpacity","Id":"opacity","Segments":[0,17,0,1,17]},
            {"Target":"Parameter","Id":"ignored","Segments":[0,5,0,1,5]}
        ]))?;
        let tracks = BTreeMap::from([(0, d)]);
        let mut m = model()?;
        let mut s = slot(Motion::default());
        s.activated = false;
        sample(&mut m, &tracks, &mut s, 125)?;
        assert!(s.pose.is_empty());
        s.activated = true;
        s.last_update = Some(125);
        sample(&mut m, &tracks, &mut s, 250)?;
        assert_eq!(m.parameters, [0.]);
        assert_eq!(m.part_opacities, [1.]);
        assert_eq!(s.pose["opacity"], 17.);
        assert!(!s.pose.contains_key("ignored"));
        sample(&mut m, &tracks, &mut s, 750)?;
        assert_eq!(m.parameters, [10.]);
        assert_eq!(s.pose["x"], 10.);
        sample(&mut m, &tracks, &mut s, 1250)?;
        assert!(s.motions.is_empty());
        Ok(())
    }

    #[test]
    fn motion3_queue_fades_from_prior_result_once_and_defers_loop_exit() -> Result<()> {
        let tracks = BTreeMap::from([(0, constant(2.)?), (1, constant(10.)?)]);
        let mut m = model()?;
        let mut s = slot(Motion {
            looping: true,
            fade_out: Some(250),
            requested_fade: Some(true),
            ..Default::default()
        });
        s.motions.push(Motion {
            file: 1,
            fade_in: Some(1000),
            second: true,
            ..Default::default()
        });
        sample(&mut m, &tracks, &mut s, 250)?;
        assert_eq!(s.motions[0].c3_end, Some(1.25));
        assert_eq!(m.parameters, [2.]);
        sample(&mut m, &tracks, &mut s, 750)?;
        assert_eq!(m.parameters, [6.]);
        sample(&mut m, &tracks, &mut s, 750)?;
        assert_eq!(s.queue_time, 0.75);
        sample(&mut m, &tracks, &mut s, 1250)?;
        assert_eq!(m.parameters, [10.]);
        assert_eq!(s.motions.len(), 1);
        sample(&mut m, &tracks, &mut s, 1500)?;
        assert!(s.motions.is_empty());
        Ok(())
    }

    #[test]
    fn motion3_new_motion_does_not_truncate_one_shot_and_only_one_resumes_a() -> Result<()> {
        let tracks = BTreeMap::from([(0, constant(3.)?), (1, constant(8.)?)]);
        for which in [1, 2] {
            let mut m = model()?;
            let mut s = slot(Motion {
                file: 1,
                second: true,
                requested_fade: Some(false),
                ..Default::default()
            });
            s.held[0] = Some(Motion {
                looping: true,
                ..Default::default()
            });
            s.which = which;
            sample(&mut m, &tracks, &mut s, 250)?;
            assert_eq!(s.motions[0].c3_end, Some(1.25));
            sample(&mut m, &tracks, &mut s, 1250)?;
            assert!(s.motions.is_empty());
            sample(&mut m, &tracks, &mut s, 1500)?;
            assert_eq!(m.parameters, [8.]);
            assert_eq!(s.queue_time, if which == 1 { 1.25 } else { 1.5 });
            sample(&mut m, &tracks, &mut s, 1750)?;
            assert_eq!(m.parameters, if which == 1 { [3.] } else { [8.] });
        }
        Ok(())
    }

    #[test]
    fn motion3_loop_exact_endpoint_then_restart_and_zero_fade_exit() -> Result<()> {
        let tracks = BTreeMap::from([(
            0,
            data(json!([{"Target":"Parameter","Id":"x","Segments":[0,0,0,1,8]}]))?,
        )]);
        let mut m = model()?;
        let mut s = slot(Motion {
            looping: true,
            ..Default::default()
        });
        sample(&mut m, &tracks, &mut s, 250)?;
        sample(&mut m, &tracks, &mut s, 1250)?;
        assert_eq!(m.parameters, [8.]);
        s.motions[0].requested_fade = Some(false);
        sample(&mut m, &tracks, &mut s, 1500)?;
        assert_eq!(m.parameters, [2.]);
        assert_eq!(s.motions[0].c3_end, Some(1.5));
        sample(&mut m, &tracks, &mut s, 1750)?;
        assert_eq!(m.parameters, [4.]);
        assert!(s.motions.is_empty());
        Ok(())
    }
}
