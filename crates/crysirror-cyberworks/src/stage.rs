// SPDX-License-Identifier: MPL-2.0
//! 458940, 475ED0 and 42F950. The f0 directory associates each numbered
//! layer with its image IDs and placement rows. Host layers own all pixels.
use super::*;
use crysirror_resource::io::{read_all_checked, read_exact_at};
use crysirror_core::service::{MediaPhase, MediaRequest};
use std::collections::BTreeMap;

#[derive(Clone, serde::Serialize, serde::Deserialize)]
struct Parked {
    frame: i32,
    point: [i32; 3],
    path: String,
    size: [u32; 2],
}
/// A looping movie shown by a layer (430BA0).
#[derive(Clone, serde::Serialize, serde::Deserialize)]
struct Reel {
    id: u32,
    asset: String,
}
#[derive(Default, Clone, serde::Serialize, serde::Deserialize)]
pub(super) struct Stage {
    /// Running layer movies by texture path. Layer sources refer to them.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    reels: BTreeMap<String, Reel>,
    #[serde(default, skip_serializing_if = "profile2005::Sprites::empty")]
    pub(super) legacy: profile2005::Sprites,
    pub(super) masked: std::collections::BTreeSet<i32>,
    #[serde(skip)]
    pub(super) tone: Option<tone::Tone>,
    pub(super) sources: BTreeMap<i32, (String, [u32; 2])>,
    parked: BTreeMap<i32, Parked>,
    #[serde(skip)]
    parallel: BTreeMap<i32, u64>,
    #[serde(skip)]
    frozen: BTreeMap<i32, u64>,
    threshold: Option<i32>,
    tremors: BTreeMap<i32, Tremor>,
    paused: bool,
    paused_at: u64,
    last_motion: BTreeMap<i32, i32>,
    zoom: BTreeMap<i32, f32>,
    pub(super) bounds: Option<(i32, [i32; 3], [i32; 3])>,
    pub(super) visible: BTreeMap<i32, (i32, [i32; 3])>,
    pub(super) saved: [Option<[i32; 3]>; 10],
}

pub(super) struct Definition {
    images: Vec<i32>,
    composites: Vec<i32>,
    movies: Vec<i32>,
    points: Vec<[i32; 3]>,
}
impl Definition {
    pub fn parse(b: &[u8]) -> Result<Self> {
        Self::for_profile(b, false)
    }
    pub(super) fn for_profile(b: &[u8], legacy: bool) -> Result<Self> {
        ensure!(
            b.len() <= 1 << 20 && b.len().is_multiple_of(4),
            "invalid f0 table size"
        );
        let mut words = b.as_chunks::<4>().0.iter().copied().map(i32::from_le_bytes);
        let mut vector = || -> Result<Vec<i32>> {
            let n = usize::try_from(words.next().context("missing f0 count")?)?;
            ensure!(n <= words.len(), "short f0 index");
            Ok(words.by_ref().take(n).collect())
        };
        let images = vector()?;
        // The 2005 reader stores two consecutive frame banks, then
        // four words per point. 2018 adds a third bank and a trailer.
        let composites = vector()?;
        let movies = if legacy { Vec::new() } else { vector()? };
        let count = usize::try_from(words.next().context("missing f0 positions")?)?;
        ensure!(
            words.len()
                == count
                    .checked_mul(4)
                    .and_then(|n| n.checked_add(if legacy { 0 } else { 4 }))
                    .context("oversized f0 point array")?,
            "invalid f0 positions"
        );
        let mut points = Vec::with_capacity(count);
        for _ in 0..count {
            let [x, y, z, _] = std::array::from_fn(|_| words.next().unwrap());
            points.push([x, y, z]);
        }
        Ok(Self {
            images,
            composites,
            movies,
            points,
        })
    }
    // 44CB90 numbers the second bank after all ordinary images.
    pub(super) fn sprite(&self, index: i32) -> Option<i32> {
        let i = (index.max(1) - 1) as usize;
        self.composites
            .get(i.checked_sub(self.images.len())?)
            .copied()
    }
    // 475ED0 numbers the third bank after both picture banks.
    pub(super) fn movie(&self, index: i32) -> Option<i32> {
        let i = (index.max(1) - 1) as usize;
        self.movies
            .get(i.checked_sub(self.images.len() + self.composites.len())?)
            .copied()
    }
    pub(super) fn resolve(&self, index: i32) -> Result<i32> {
        let i = usize::try_from(index.max(1) - 1)?;
        if let Some(sprite) = self.sprite(index) {
            bail!("animated f0 frame {index} needs c0 table {sprite} in a static image slot");
        }
        self.images
            .get(i)
            .copied()
            .with_context(|| format!("unsupported f0 image {index}"))
    }
    pub(super) fn point(&self, index: i32, saved: &[Option<[i32; 3]>; 10]) -> Result<[i32; 3]> {
        if (-1000..=-991).contains(&index)
            && let Some(p) = saved[(index + 1000) as usize]
        {
            return Ok(p);
        }
        self.points
            .get(index.max(0) as usize)
            .copied()
            .with_context(|| format!("missing f0 point {index}"))
    }
}

impl Image {
    pub(super) fn take_animation(&mut self) -> Option<(i32, [i32; 3], profile2005::Animation)> {
        self.animation.take().map(|a| (self.slot, self.to, a))
    }
}

pub(super) struct Image {
    /// Asset of a layer movie. The path is empty until the movie starts.
    movie: Option<String>,
    reel: u32,
    animation: Option<profile2005::Animation>,
    slot: i32,
    frame: i32,
    path: String,
    size: [u32; 2],
    from: [i32; 3],
    to: [i32; 3],
    duration: u32,
    selector: i32,
    transition: i32,
    zoom: Option<(f32, f32)>,
    curve: Option<curve::Curve>,
    hide: bool,
}

pub(super) fn submit(
    h: &mut dyn HostServices,
    id: ClientId,
    ops: Vec<serde_json::Value>,
) -> Result<()> {
    if !ops.is_empty() {
        h.submit_engine(id, 1, &serde_json::to_vec(&json!({"layers":ops}))?)?;
    }
    Ok(())
}

impl Stage {
    // 430740 compares the native draw-order key, not the f0 file ID.
    pub fn refresh(&self, h: &mut dyn HostServices, id: ClientId) -> Result<()> {
        let mut ops = Vec::with_capacity(self.visible.len());
        self.legacy.visibility(&mut ops, &self.masked);
        // 4352F0 computes the lower pass for each native z. It is
        // independent of the l0 visibility mask; it does not hide a layer.
        for lower in [true, false] {
            for (slot, (_, [_, _, z])) in &self.visible {
                if self.lower_pass(*z) == lower {
                    ops.push(
                        json!({"op":"set_visible","id":slot+1,"visible":!self.masked.contains(z)}),
                    );
                }
            }
        }
        submit(h, id, ops)
    }
    pub fn len(&self) -> usize {
        self.visible.len()
    }
    pub fn clear(&mut self, h: &mut dyn HostServices, id: ClientId) -> Result<()> {
        let mut ops = self
            .visible
            .keys()
            .map(|slot| json!({"op":"remove","id":slot+1}))
            .collect();
        self.legacy.clear(&mut ops);
        submit(h, id, ops)?;
        self.parallel.clear();
        self.frozen.clear();
        self.visible.clear();
        self.sources.clear();
        self.tremors.clear();
        self.zoom.clear();
        self.bounds = None;
        self.last_motion.clear();
        self.sweep(h, id)
    }
    /// Forget the layers recorded for `restore`.
    pub fn unpark(&mut self) {
        self.parked.clear();
    }
    /// Release layer movies without a layer.
    fn sweep(&mut self, h: &mut dyn HostServices, id: ClientId) -> Result<()> {
        if self.reels.is_empty() {
            return Ok(());
        }
        let shown = self.sources.values().map(|(path, _)| path);
        let used: std::collections::BTreeSet<_> =
            shown.chain(self.parked.values().map(|p| &p.path)).collect();
        for (_, reel) in self.reels.extract_if(.., |path, _| !used.contains(path)) {
            h.media_request(id, MediaRequest::Remove { id: reel.id })?;
        }
        Ok(())
    }
    fn play(
        &self,
        h: &mut dyn HostServices,
        id: ClientId,
        asset: &str,
        others: &BTreeMap<String, Reel>,
    ) -> Result<(String, u32)> {
        // The full-screen movie uses 1. The host accepts up to 1023.
        let reel = (2..1024)
            .find(|n| self.reels.values().chain(others.values()).all(|r| r.id != *n))
            .context("too many layer movies")?;
        let texture = h.media_request(
            id,
            MediaRequest::Play {
                id: reel,
                asset: asset.into(),
                looping: true,
                audio: false,
                gain: 1.,
            },
        )?;
        Ok((texture.relative().into(), reel))
    }
    fn picture_size(
        h: &mut dyn HostServices,
        id: ClientId,
        reel: u32,
    ) -> Result<Option<[u32; 2]>> {
        let info = h.media_info(id, reel)?;
        ensure!(
            info.phase != MediaPhase::Failed,
            "layer movie decoder failed"
        );
        Ok(info.size.filter(|_| info.published_frames > 0))
    }
    /// Start the movie of a new layer. The old layer stays until the first
    /// picture is ready.
    pub fn ready(
        &mut self,
        h: &mut dyn HostServices,
        id: ClientId,
        img: &mut Image,
    ) -> Result<bool> {
        let Some(asset) = &img.movie else {
            return Ok(true);
        };
        if img.path.is_empty() {
            let running = self.reels.iter().find(|(_, reel)| reel.asset == *asset);
            (img.path, img.reel) = match running {
                Some((path, reel)) => (path.clone(), reel.id),
                None => self.play(h, id, asset, &BTreeMap::new())?,
            };
        }
        let Some(size) = Self::picture_size(h, id, img.reel)? else {
            return Ok(false);
        };
        img.size = size;
        self.reels.insert(
            img.path.clone(),
            Reel {
                id: img.reel,
                asset: asset.clone(),
            },
        );
        Ok(true)
    }
    /// Start the movies of a saved stage beside the current ones.
    pub fn rewind(
        &self,
        h: &mut dyn HostServices,
        id: ClientId,
        saved: &mut Self,
        config: &Config,
    ) -> Result<()> {
        let mut paths = BTreeMap::new();
        let mut reels = BTreeMap::new();
        for (old, reel) in std::mem::take(&mut saved.reels) {
            ensure!(
                config.layer_movies.contains(&reel.asset),
                "invalid saved layer movie"
            );
            let (path, n) = self.play(h, id, &reel.asset, &reels)?;
            paths.insert(old, path.clone());
            reels.insert(path, Reel { id: n, ..reel });
        }
        let shown = saved.sources.values_mut().map(|(path, _)| path);
        for path in shown.chain(saved.parked.values_mut().map(|p| &mut p.path)) {
            if let Some(new) = paths.get(path) {
                path.clone_from(new);
            }
        }
        saved.reels = reels;
        Ok(())
    }
    pub fn rewound(&self, h: &mut dyn HostServices, id: ClientId) -> Result<bool> {
        for reel in self.reels.values() {
            if Self::picture_size(h, id, reel.id)?.is_none() {
                return Ok(false);
            }
        }
        Ok(true)
    }
    // 456FC0 removes a visible entry and records it for 457130. 455F20
    // removes without recording. Only descriptors travel through the VM.
    pub fn withdraw(
        &mut self,
        h: &mut dyn HostServices,
        id: ClientId,
        slot: i32,
        preserve: bool,
    ) -> Result<()> {
        if let Some(&(frame, point)) = self.visible.get(&slot) {
            if preserve {
                let (path, size) = self
                    .sources
                    .get(&slot)
                    .context("missing layer source")?
                    .clone();
                self.parked.insert(
                    slot,
                    Parked {
                        frame,
                        point,
                        path,
                        size,
                    },
                );
            }
            submit(h, id, vec![json!({"op":"remove","id":slot+1})])?;
            self.forget(slot);
        }
        Ok(())
    }
    pub fn restore(&mut self, h: &mut dyn HostServices, id: ClientId) -> Result<()> {
        let mut ops = Vec::new();
        for (slot, entry) in std::mem::take(&mut self.parked) {
            let [x, y, z] = entry.point;
            let [w, height] = entry.size;
            ops.push(
                json!({"op":"put","layer":{"id":slot+1,"order":[1,z],"rect":[x,y,w,height],
                "visible":!self.masked.contains(&z),"filter":self.filter(),"paint":{"kind":"image","asset":entry.path}}}),
            );
            self.visible.insert(slot, (entry.frame, entry.point));
            self.sources.insert(slot, (entry.path, entry.size));
        }
        submit(h, id, ops)
    }
    pub fn remember(&mut self, slot: i32, pos: i32) -> Result<()> {
        *self
            .saved
            .get_mut(usize::try_from(pos)?)
            .context("invalid saved layer point")? = self.visible.get(&slot).map(|p| p.1);
        Ok(())
    }
    pub fn current(&self, slot: i32) -> i32 {
        self.visible.get(&slot).map_or(9999, |p| p.0)
    }
    pub fn forget(&mut self, slot: i32) {
        self.legacy.forget(slot);
        self.parallel.remove(&slot);
        self.frozen.remove(&slot);
        self.visible.remove(&slot);
        self.sources.remove(&slot);
        self.zoom.remove(&slot);
        self.tremors.remove(&slot);
    }
    pub fn show(&mut self, h: &mut dyn HostServices, id: ClientId, img: Image) -> Result<State> {
        self.legacy.forget(img.slot);
        self.tremors.remove(&img.slot);
        let layer = img.slot + 1;
        let [x, y, _] = img.from;
        let [w, height] = img.size;
        let mut ops = vec![json!({"op":"put","layer":{
            "id":layer,"order":[1,img.to[2]],"rect":[x,y,w,height],
            "visible":!self.masked.contains(&img.to[2]),"filter":self.filter(),"paint":{"kind":"image","asset":img.path}
        }})];
        for (prop, from, to) in [("x", x, img.to[0]), ("y", y, img.to[1])] {
            if from != to {
                ops.push(json!({"op":"begin_motion","id":layer,"track":{"property":prop,"from":from,"to":to,"duration":img.duration}}));
            }
        }
        let hide = img.selector == 2 && self.visible.contains_key(&img.slot);
        if img.selector == 2 {
            let (a, b) = if hide { (255, 0) } else { (0, 255) };
            ops.push(json!({"op":"begin_motion","id":layer,"track":{"property":"opacity","from":a,"to":b,"duration":img.duration}}));
        }
        if let Some((a, b)) = img.zoom {
            for property in ["scale_x", "scale_y"] {
                ops.push(json!({"op":"begin_motion","id":layer,"track":{"property":property,"from":a,"to":b,"duration":img.duration}}));
            }
            self.zoom.insert(img.slot, b);
        }
        submit(h, id, ops)?;
        self.parallel.remove(&img.slot);
        self.frozen.remove(&img.slot);
        if img.selector == 4 && img.duration != 0 {
            self.parallel
                .insert(img.slot, h.now_ms().saturating_add(img.duration.into()));
        }
        self.visible.insert(img.slot, (img.frame, img.to));
        self.sources.insert(img.slot, (img.path, img.size));
        if img.selector == 1 {
            return effect::transition(h, id, img.transition, None);
        }
        if matches!(img.selector, 2 | 3 | 4 | 6 | 9 | 10) {
            self.last_motion.insert(img.slot, img.selector);
        }
        if matches!(img.selector, 2 | 3 | 6) {
            return Ok(State::Slide {
                slot: img.slot,
                until: h.now_ms().saturating_add(img.duration.into()),
                hide,
            });
        }
        Ok(img.curve.map_or(State::Running, |curve| {
            State::Motion(curve::Playing {
                curve,
                slot: img.slot,
                rect: [x, y, w as i32, height as i32],
                start: h.now_ms(),
                hide: img.hide,
            })
        }))
    }
}

impl Player {
    pub(super) fn layer(&mut self, h: &mut dyn HostServices, slot: i32, r: &Record) -> Result<()> {
        let table = *self
            .config
            .layers
            .get(usize::try_from(slot)?)
            .context("layer slot out of range")?;
        let legacy = self.config.profile == "2005";
        let selector = r.args.first().context("missing M$ operation")?.number()?;
        // 46F3F0 routes selector 8 through the previous motion type.
        let selector = if selector == 8 {
            *self
                .stage
                .last_motion
                .get(&slot)
                .context("M$8 needs an established motion type")?
        } else {
            selector
        };
        let mut motion = None;
        let mut transition = 9999;
        let mut zoom = None;
        let (frame, from, to, duration) = match selector {
            0 => {
                let [_, effect, sync] = r.expect()?;
                let _sync = sync.number()?;
                self.stage.withdraw(h, self.id, slot, false)?;
                self.state = effect::transition(h, self.id, self.vars.value(effect), None)?;
                return Ok(());
            }
            1 => {
                let [_, variant, image, point, effect, sync] = r.expect()?;
                let _flags = (variant.number()?, sync.number()?);
                transition = self.vars.value(effect);
                let pos = point.number()?;
                (self.vars.value(image), pos, pos, 0)
            }
            2 | 3 | 4 | 6 => {
                let [_, image, start, end, ms] = r.expect()?;
                let mut ms = u32::try_from(ms.number()?)?;
                if selector == 6 {
                    zoom = Some(if ms == 0 {
                        (*self.stage.zoom.get(&slot).unwrap_or(&1.), 1.)
                    } else {
                        (1., ms as f32 / 1000.)
                    });
                    ms = 1000;
                }
                (self.vars.value(image), start.number()?, end.number()?, ms)
            }
            5 => {
                if let [script::Arg::Number(5), script::Arg::Number(115)] = r.args.as_ref() {
                    r.expect::<2>()?;
                    self.stage.tremors.remove(&slot);
                    if self.stage.visible.contains_key(&slot) {
                        submit(h, self.id, vec![offset(slot, [0, 0])])?;
                    }
                } else {
                    let [_, axis, amount, ms] = r.numbers()?;
                    ensure!((1..=3).contains(&axis), "invalid M$5 axis");
                    let ms = u64::try_from(ms)?.max(1);
                    let next = h.now_ms().saturating_add(ms);
                    self.stage.tremors.insert(
                        slot,
                        Tremor {
                            axis,
                            amount,
                            ms,
                            next,
                            step: 0,
                        },
                    );
                    self.stage.pause(h.now_ms(), false);
                }
                return Ok(());
            }
            7 => {
                // 458940 binds the two positional limits to one active slot.
                if r.args.get(1).context("missing bounds switch")?.number()? != 0 {
                    r.numbers::<2>()?;
                    if self.stage.bounds.is_some_and(|p| p.0 == slot) {
                        self.stage.bounds = None;
                    }
                } else {
                    let [_, _, a, b] = r.numbers()?;
                    let store = h.storage(self.id)?;
                    let path = VfsPath::new(
                        Mount::Asset,
                        &format!("{}/{table}.dat", self.config.scripts),
                    )?;
                    let saved = self.stage.saved;
                    self.state = State::Bounds(self.pool.spawn(move |cancel| {
                        let bytes =
                            read_all_checked(store.open_asset(&path)?.as_ref(), 1 << 20, &|| {
                                cancel.check()
                            })?;
                        let def = Definition::for_profile(&bytes, legacy)?;
                        Ok((slot, def.point(a, &saved)?, def.point(b, &saved)?))
                    })?);
                }
                return Ok(());
            }
            9 | 10 => {
                let [_, image, start, index, flags] = r.expect()?;
                let index = u32::try_from(index.number()?)?;
                let _flags = flags.number()?;
                let id = self
                    .config
                    .curves
                    .get(index as usize)
                    .context("missing r0 path")?;
                motion = Some((
                    index,
                    VfsPath::new(Mount::Asset, &format!("{}/{id}.dat", self.config.scripts))?,
                ));
                let pos = start.number()?;
                (self.vars.value(image), pos, pos, 0)
            }
            _ => bail!("unsupported M$ selector {selector}"),
        };
        if self.stage.bounds.is_some_and(|p| p.0 == slot)
            && matches!(selector, 2 | 3 | 4 | 6 | 9 | 10)
        {
            self.stage.bounds = None;
        }
        let store = h.storage(self.id)?;
        let path = VfsPath::new(
            Mount::Asset,
            &format!("{}/{table}.dat", self.config.scripts),
        )?;
        let root = self.config.picture_root()?.to_owned();
        let picture_ids = self.picture_ids.clone();
        let sprites = self.config.sprites.clone();
        let movies = self.config.layer_movies.clone();
        let saved = self.stage.saved;
        self.state = State::Drawing(self.pool.spawn(move |cancel| {
            let def = Definition::for_profile(
                &read_all_checked(store.open_asset(&path)?.as_ref(), 1 << 20, &|| {
                    cancel.check()
                })?,
                legacy,
            )?;
            let curve = if let Some((index, path)) = motion {
                let bytes = read_all_checked(store.open_asset(&path)?.as_ref(), 2 << 20, &|| {
                    cancel.check()
                })?;
                Some(curve::Curve::parse(&bytes, index)?)
            } else {
                None
            };
            let animation = if legacy && let Some(sprite) = def.sprite(frame) {
                Some(profile2005::animation(
                    store.as_ref(),
                    &root,
                    &picture_ids,
                    &sprites,
                    sprite,
                    &|| cancel.check(),
                )?)
            } else {
                None
            };
            let movie = match def.movie(frame) {
                Some(n) => Some(
                    usize::try_from(n)
                        .ok()
                        .and_then(|n| movies.get(n))
                        .with_context(|| format!("missing layer movie {n}"))?
                        .clone(),
                ),
                None => None,
            };
            let (path, size) = if movie.is_some() {
                (String::new(), [0; 2])
            } else if let Some(a) = &animation {
                a.first()
            } else {
                let source = picture_id(&picture_ids, def.resolve(frame)?)?;
                picture(store.as_ref(), &root, source)?
            };
            cancel.check()?;
            Ok(Image {
                movie,
                reel: 0,
                animation,
                slot,
                frame: frame.max(1),
                path,
                size,
                from: def.point(from, &saved)?,
                to: def.point(to, &saved)?,
                duration,
                selector,
                transition,
                zoom,
                curve,
                hide: selector == 10,
            })
        })?);
        Ok(())
    }
}

// 470370 starts a per-layer periodic displacement. 43B5C0 advances at
// most one step per native update even after a long frame.
#[derive(Clone, serde::Serialize, serde::Deserialize)]
struct Tremor {
    axis: i32,
    amount: i32,
    ms: u64,
    next: u64,
    step: usize,
}
impl Tremor {
    fn advance(&mut self, now: u64) -> [i32; 2] {
        const X: &[[i32; 2]] = &[[1, 0], [0, 0]];
        const Y: &[[i32; 2]] = &[[0, 1], [0, 0]];
        const BOTH: &[[i32; 2]] = &[[0, 1], [1, 0], [0, -1], [-1, 0], [0, 0]];
        let sequence = match self.axis {
            1 => X,
            2 => Y,
            _ => BOTH,
        };
        let p = sequence[self.step];
        self.step = (self.step + 1) % sequence.len();
        self.next = now.saturating_add(self.ms);
        p.map(|v| v.saturating_mul(self.amount))
    }
}
fn offset(slot: i32, [x, y]: [i32; 2]) -> serde_json::Value {
    json!({"op":"set_transform","id":slot+1,"transform":{
        "local_matrix":[1,0,0,0, 0,1,0,0, 0,0,1,0, x,y,0,1]
    }})
}
impl Stage {
    pub fn split_order(&mut self, limit: i32) {
        self.threshold = (limit != -1).then_some(limit);
    }
    fn lower_pass(&self, z: i32) -> bool {
        self.threshold.is_some_and(|limit| z <= limit)
    }
    // 45CA00 / 45CA20 suspend the running animation clock independently
    // of the tremor latch. Preserve remaining time for M#156.
    fn clocks(&mut self, now: u64, pause: bool) -> Vec<serde_json::Value> {
        let mut ops = Vec::new();
        if pause {
            for (slot, end) in std::mem::take(&mut self.parallel) {
                if end > now {
                    self.frozen.insert(slot, end - now);
                    ops.push(json!({"op":"set_clock_paused","id":slot+1,"paused":true}));
                }
            }
        } else {
            for (slot, left) in std::mem::take(&mut self.frozen) {
                self.parallel.insert(slot, now.saturating_add(left));
                ops.push(json!({"op":"set_clock_paused","id":slot+1,"paused":false}));
            }
        }
        ops
    }
    pub fn pause_animation(
        &mut self,
        h: &mut dyn HostServices,
        id: ClientId,
        pause: bool,
    ) -> Result<()> {
        let ops = self.clocks(h.now_ms(), pause);
        submit(h, id, ops)
    }
    // 45B820 sets the join latch for the outstanding list populated by
    // 46F3F0. 463F00 releases it once the last moving slot finishes.
    pub fn join(&mut self, now: u64) -> Option<u64> {
        self.parallel.retain(|_, end| *end > now);
        self.parallel.values().copied().max()
    }
    pub fn animate(&mut self, h: &mut dyn HostServices, id: ClientId) -> Result<()> {
        self.sweep(h, id)?;
        if !self.paused {
            self.legacy
                .advance(h, id, &self.masked, &mut self.sources)?;
        }
        if self.paused || self.tremors.is_empty() {
            return Ok(());
        }
        let now = h.now_ms();
        let ops = self
            .tremors
            .iter_mut()
            .filter(|(slot, t)| self.visible.contains_key(slot) && now >= t.next)
            .map(|(&slot, t)| offset(slot, t.advance(now)))
            .collect();
        submit(h, id, ops)
    }
    pub fn wake(&self, until: VmYield) -> VmYield {
        if self.paused {
            return until;
        }
        let until = self.legacy.wake(until, &self.masked);
        let Some(t) = self
            .tremors
            .iter()
            .filter(|(slot, _)| self.visible.contains_key(slot))
            .map(|(_, t)| t.next)
            .min()
        else {
            return until;
        };
        match until {
            VmYield::WaitForInput => VmYield::WaitUntil(t),
            VmYield::WaitUntil(u) => VmYield::WaitUntil(t.min(u)),
            _ => until,
        }
    }
    pub fn pause(&mut self, now: u64, paused: bool) {
        if self.paused == paused {
            return;
        }
        if !paused {
            self.legacy.resume(now.saturating_sub(self.paused_at));
            for t in self.tremors.values_mut() {
                t.next = t.next.saturating_add(now.saturating_sub(self.paused_at));
            }
        }
        self.paused = paused;
        self.paused_at = now;
    }
}

pub(super) fn picture_id(ids: &[u32], value: i32) -> Result<i32> {
    ensure!(value >= 0, "negative picture index");
    if ids.is_empty() {
        return Ok(value);
    }
    Ok(i32::try_from(
        *ids.get(value as usize)
            .context("picture index outside b bank")?,
    )?)
}

pub(super) fn picture(
    store: &dyn crysirror_core::service::ClientStorage,
    root: &str,
    source: i32,
) -> Result<(String, [u32; 2])> {
    ensure!(source >= 0, "invalid f0 resource");
    let path = VfsPath::new(Mount::Asset, &format!("{root}/{source}.png"))?;
    let mut header = [0; 24];
    let file = store
        .open_asset(&path)
        .with_context(|| format!("opening picture member {source}"))?;
    read_exact_at(file.as_ref(), 0, &mut header)?;
    ensure!(
        &header[..8] == b"\x89PNG\r\n\x1a\n" && &header[12..16] == b"IHDR",
        "invalid image header"
    );
    let size = [16, 20].map(|i| u32::from_be_bytes(header[i..i + 4].try_into().unwrap()));
    ensure!(
        size.iter().all(|x| (1..=16384).contains(x)),
        "invalid image bounds"
    );

    Ok((path.relative().into(), size))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sprite_table_indices_follow_the_static_frames() -> Result<()> {
        let bytes: Vec<_> = [1i32, 9, 1, 3, 1, 10, 20, 1, 0]
            .into_iter()
            .flat_map(i32::to_le_bytes)
            .collect();
        let d = Definition::for_profile(&bytes, true)?;
        assert_eq!(d.resolve(1)?, 9);
        assert_eq!(d.sprite(1), None);
        assert_eq!(d.sprite(2), Some(3));
        assert!(d.resolve(2).is_err());
        assert_eq!(d.sprite(3), None);
        Ok(())
    }

    #[test]
    fn mixed_image_bank_skips_other_media_types() -> Result<()> {
        assert_eq!(picture_id(&[384, 391], 1)?, 391);
        assert_eq!(picture_id(&[], 391)?, 391);
        assert!(picture_id(&[384, 391], 391).is_err());
        assert!(picture_id(&[], -1).is_err());
        Ok(())
    }

    #[test]
    fn legacy_points_start_immediately_after_two_banks() -> Result<()> {
        let data = [2i32, 15, 16, 0, 2, -120, 17, 3, 0, 40, 50, 8, 0];
        let bytes: Vec<_> = data.into_iter().flat_map(i32::to_le_bytes).collect();
        let def = Definition::for_profile(&bytes, true)?;
        assert_eq!(def.resolve(2)?, 16);
        assert_eq!(def.point(0, &[None; 10])?, [-120, 17, 3]);
        assert_eq!(def.point(1, &[None; 10])?, [40, 50, 8]);
        assert!(Definition::parse(&bytes).is_err());
        assert!(Definition::for_profile(&bytes[..bytes.len() - 4], true).is_err());
        Ok(())
    }
    #[test]
    fn table_boundaries_and_saved_positions() -> Result<()> {
        let fields = [2i32, 5, 6, 0, 0, 1, 10, 20, 7, 0, 0, 0, 0, 0];
        let bytes: Vec<_> = fields.iter().flat_map(|v| v.to_le_bytes()).collect();
        let d = Definition::parse(&bytes)?;
        assert_eq!(d.resolve(0)?, 5);
        assert_eq!(d.resolve(1)?, 5);
        assert_eq!(d.resolve(2)?, 6);
        assert!(d.resolve(3).is_err());
        let banks = [1i32, 5, 1, 8, 2, 0, 3, 0, 0, 0, 0, 0];
        let banks: Vec<_> = banks.iter().flat_map(|v| v.to_le_bytes()).collect();
        let movies = Definition::parse(&banks)?;
        assert_eq!([2, 3, 4, 5].map(|i| movies.movie(i)), [None, Some(0), Some(3), None]);
        assert_eq!(movies.sprite(2), Some(8));
        let mut saved = [None; 10];
        saved[0] = Some([3, 4, 5]);
        assert_eq!(d.point(0, &saved)?, [10, 20, 7]);
        assert_eq!(d.point(-1000, &saved)?, [3, 4, 5]);
        for i in 0..bytes.len() {
            assert!(Definition::parse(&bytes[..i]).is_err());
        }
        Ok(())
    }

    #[test]
    fn periodic_displacement_and_pause() {
        let mut stage = Stage::default();
        for (axis, sequence) in [
            (1, &[[3, 0], [0, 0]][..]),
            (2, &[[0, 3], [0, 0]][..]),
            (3, &[[0, 3], [3, 0], [0, -3], [-3, 0], [0, 0]][..]),
        ] {
            let mut t = Tremor {
                axis,
                amount: 3,
                step: 0,
                ms: 17,
                next: 0,
            };
            for (i, &want) in sequence.iter().enumerate() {
                assert_eq!(t.advance(17 * i as u64), want);
            }
            assert_eq!(t.advance(100), sequence[0]);
            stage.tremors.insert(3, t);
        }
        stage.visible.insert(3, (1, [1, 2, 3]));
        assert_eq!(stage.wake(VmYield::WaitForInput), VmYield::WaitUntil(117));
        stage.pause(110, true);
        assert_eq!(stage.wake(VmYield::WaitForInput), VmYield::WaitForInput);
        stage.pause(440, false);
        assert_eq!(stage.wake(VmYield::WaitForInput), VmYield::WaitUntil(447));
    }
}

#[test]
fn join_follows_last_live_motion_and_releases_replaced_slots() {
    let mut stage = Stage::default();
    stage.parallel.extend([(7, 140), (9, 180), (1, 110)]);
    assert_eq!(stage.join(110), Some(180));
    stage.forget(9);
    assert_eq!(stage.join(139), Some(140));
    assert_eq!(stage.join(140), None);
}

impl Stage {
    pub(super) fn save_snapshot(&self, now: u64) -> Self {
        let mut snapshot = self.clone();
        snapshot
            .legacy
            .freeze_deadlines(if self.paused { self.paused_at } else { now });
        snapshot
    }

    pub(super) fn prepare_restore(&mut self, config: &Config, now: u64) -> Result<()> {
        let verify = |slot: i32, path: &str, size: [u32; 2]| -> Result<()> {
            ensure!(
                (slot as usize) < config.layers.len()
                    && size.iter().all(|v| (1..=16384).contains(v)),
                "invalid saved layer"
            );
            if self.reels.contains_key(path) {
                return Ok(());
            }
            let root = config.picture_root()?;
            let source = path
                .strip_prefix(root)
                .and_then(|s| s.strip_prefix('/'))
                .and_then(|s| s.strip_suffix(".png"))
                .context("invalid saved image path")?
                .parse::<u32>()?;
            ensure!(
                path == format!("{root}/{source}.png"),
                "invalid saved image member"
            );
            Ok(())
        };
        ensure!(
            self.sources.len() == self.visible.len(),
            "saved layer count mismatch"
        );
        for (&slot, (path, size)) in &self.sources {
            verify(slot, path, *size)?;
            ensure!(self.visible.contains_key(&slot), "missing saved placement");
        }
        for (&slot, p) in &self.parked {
            verify(slot, &p.path, p.size)?;
        }
        for (&slot, t) in &mut self.tremors {
            ensure!(
                (slot as usize) < config.layers.len()
                    && (1..=3).contains(&t.axis)
                    && t.ms > 0
                    && t.step < if matches!(t.axis, 1 | 2) { 2 } else { 5 },
                "invalid saved vibration"
            );
            t.next = now.saturating_add(t.ms);
        }
        self.legacy.validate(config, now, &self.visible)?;
        self.paused_at = now;
        Ok(())
    }
    pub(super) fn republish(&mut self, h: &mut dyn HostServices, id: ClientId) -> Result<()> {
        let parked = std::mem::take(&mut self.parked);
        for (&slot, &(frame, point)) in &self.visible {
            let (path, size) = self.sources.get(&slot).context("missing saved image")?;
            self.parked.insert(
                slot,
                Parked {
                    frame,
                    point,
                    path: path.clone(),
                    size: *size,
                },
            );
        }
        self.restore(h, id)?;
        self.parked = parked;
        let mut ops = vec![];
        self.legacy.republish(&mut ops, &self.masked);
        for (&slot, &scale) in &self.zoom {
            if self.visible.contains_key(&slot) {
                for property in ["scale_x", "scale_y"] {
                    ops.push(json!({"op":"begin_motion","id":slot+1,"track":{"property":property,"from":scale,"to":scale,"duration":0}}));
                }
            }
        }
        submit(h, id, ops)
    }
}

#[cfg(test)]
#[test]
fn order_boundary_and_animation_clock_are_independent() {
    let mut s = Stage::default();
    s.split_order(2);
    assert!(s.lower_pass(2) && !s.lower_pass(3));
    s.split_order(-1);
    assert!(!s.lower_pass(-1));
    s.parallel.extend([(1, 50), (2, 70), (3, 100)]);
    assert_eq!(s.clocks(60, true).len(), 2);
    assert_eq!(s.join(100), None);
    s.forget(3);
    assert_eq!(s.clocks(200, false).len(), 1);
    assert_eq!(s.join(200), Some(210));
}
