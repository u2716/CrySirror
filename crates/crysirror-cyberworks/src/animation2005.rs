// SPDX-License-Identifier: MPL-2.0
//! Direct image and c0 animation instructions in the 2005 M interpreter.
//! All file I/O happens on the asset worker. Only handles/rectangles and
//! per-sprite clocks are retained. The shared engine owns texture playback.
use super::*;
use crysirror_core::service::ClientStorage;
use crysirror_resource::io::read_all_checked;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
type Mask = BTreeSet<i32>;
type Picture = (String, [u32; 2]);
const STATIC: i32 = 0x100000;
const LOOP: i32 = 0x200000;
const LIMIT: usize = 4096;

#[derive(Clone, Serialize, Deserialize)]
struct Frame {
    picture: Picture,
    ms: u64,
}
#[derive(Clone, Serialize, Deserialize)]
pub(super) struct Animation(Vec<Frame>);
impl Animation {
    pub(super) fn first(&self) -> Picture {
        self.0[0].picture.clone()
    }
}

// 44F6E0 reads two base-254 fields at offsets +0 and +3 of each six-byte
// row. The first is copied to frame+8 (image), the second to frame+4 (ms).
fn rows(bytes: &[u8]) -> Result<Vec<(i32, u64)>> {
    let ([count, ..], data) = bytes.split_first_chunk::<4>().context("short c0 header")?;
    ensure!(
        *count != 0 && data.len() == usize::from(*count) * 6,
        "invalid c0 frame count"
    );
    let pair = |hi: u8, lo: u8| i32::from(if hi == 255 { 0 } else { hi }) * 254 + i32::from(lo);
    Ok(data
        .as_chunks::<6>()
        .0
        .iter()
        .map(|r| (pair(r[0], r[1]), pair(r[3], r[4]) as u64))
        .collect())
}
pub(super) fn animation(
    store: &dyn ClientStorage,
    root: &str,
    ids: &[u32],
    sprites: &[u32],
    index: i32,
    cancel: &dyn Fn() -> Result<()>,
) -> Result<Animation> {
    let id = sprites
        .get(usize::try_from(index)?)
        .context("missing c0 animation")?;
    let path = VfsPath::new(Mount::Asset, &format!("{root}/{id}.dat"))?;
    let data = read_all_checked(store.open_asset(&path)?.as_ref(), 4 + 255 * 6, cancel)?;
    let mut frames = Vec::new();
    for (image, ms) in rows(&data)? {
        cancel()?;
        let source =
            stage::picture_id(ids, image).with_context(|| format!("invalid c0 image {image}"))?;
        frames.push(Frame {
            picture: stage::picture(store, root, source)?,
            ms,
        });
    }
    Ok(Animation(frames))
}

pub(super) enum Prepared {
    Backdrop(Picture),
    Direct(i32, [i32; 3], Picture),
    Loop(i32, [i32; 3], Animation),
    Tiles(Picture, i32),
}
impl Player {
    pub(super) fn legacy_picture(
        &mut self,
        h: &mut dyn HostServices,
        op: i32,
        r: &Record,
    ) -> Result<()> {
        let [index, x, y, z] = if op == 39 {
            [
                r.numbers::<1>()?[0]
                    .checked_neg()
                    .context("invalid background")?,
                0,
                0,
                0,
            ]
        } else if op == 113 {
            let [image, overlap] = r.numbers()?;
            [image, overlap, 0, 0]
        } else {
            r.numbers()?
        };
        ensure!((0..STATIC).contains(&index), "invalid picture index");
        let store = h.storage(self.id)?;
        let root = self.config.picture_root()?.to_owned();
        let ids = self.picture_ids.clone();
        let sprites = self.config.sprites.clone();
        self.state = State::LegacyPicture(self.pool.spawn(move |cancel| {
            if op == 20 {
                let anim = animation(store.as_ref(), &root, &ids, &sprites, index, &|| {
                    cancel.check()
                })?;
                return Ok(Prepared::Loop(index, [x, y, z], anim));
            }
            let picture = stage::picture(store.as_ref(), &root, stage::picture_id(&ids, index)?)?;
            cancel.check()?;
            Ok(if op == 39 {
                Prepared::Backdrop(picture)
            } else if op == 113 {
                Prepared::Tiles(picture, x)
            } else {
                Prepared::Direct(index, [x, y, z], picture)
            })
        })?);
        Ok(())
    }
}

#[derive(Clone, Serialize, Deserialize)]
struct Sprite {
    point: [i32; 3],
    animation: Animation,
    frame: usize,
    #[serde(skip)]
    next: u64,
    // Absolute deadlines belong to one host session. Store only the
    // unconsumed fraction of the current frame in a portable slot.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    remaining: Option<u64>,
    shown: bool,
    parked: bool,
}
impl Sprite {
    fn new(point: [i32; 3], animation: Animation, now: u64, shown: bool) -> Self {
        let next = now.saturating_add(animation.0[0].ms.max(1));
        Self {
            point,
            animation,
            frame: 0,
            next,
            remaining: None,
            shown,
            parked: false,
        }
    }
    fn picture(&self) -> &Picture {
        &self.animation.0[self.frame].picture
    }
    fn draw(&self, key: i32, mask: &Mask) -> Value {
        let (asset, [w, h]) = self.picture();
        let [x, y, z] = self.point;
        json!({"op":"put","layer":{"id":key,"parent":0,"order":[1,z],"rect":[x,y,w,h],
            "visible":!mask.contains(&z),"paint":{"kind":"image","asset":asset}}})
    }
    // 44F9C0 discards overshoot and advances once per update, including wrap.
    fn advance(&mut self, now: u64) -> bool {
        if !self.shown || self.animation.0.len() == 1 || now < self.next {
            return false;
        }
        self.frame = (self.frame + 1) % self.animation.0.len();
        self.next = now.saturating_add(self.animation.0[self.frame].ms.max(1));
        true
    }
}

#[derive(Default, Clone, Serialize, Deserialize)]
pub(super) struct Sprites(BTreeMap<i32, Sprite>, Option<Picture>);
impl Sprites {
    pub(super) fn empty(&self) -> bool {
        self.0.is_empty() && self.1.is_none()
    }
    pub(super) fn freeze_deadlines(&mut self, now: u64) {
        for s in self.0.values_mut() {
            let duration = s.animation.0[s.frame].ms.max(1);
            s.remaining = Some(s.next.saturating_sub(now).min(duration));
        }
    }
    pub(super) fn resume(&mut self, elapsed: u64) {
        for sprite in self.0.values_mut() {
            sprite.next = sprite.next.saturating_add(elapsed);
        }
    }
    pub(super) fn reset_backdrop(&mut self) {
        self.1 = None;
    }
    fn backdrop((asset, _): &Picture) -> Value {
        json!({"op":"set_paint","id":0,"paint":{"kind":"image","asset":asset}})
    }
    fn insert(&mut self, key: i32, s: Sprite) -> Result<()> {
        ensure!(
            self.0.len() < LIMIT || self.0.contains_key(&key),
            "too many sprites"
        );
        self.0.insert(key, s);
        Ok(())
    }
    pub(super) fn install(
        &mut self,
        h: &mut dyn HostServices,
        id: ClientId,
        canvas: [u32; 2],
        asset: Prepared,
    ) -> Result<State> {
        match asset {
            Prepared::Backdrop(picture) => {
                stage::submit(h, id, vec![Self::backdrop(&picture)])?;
                self.1 = Some(picture);
            }
            Prepared::Direct(index, point, picture) => {
                self.insert(
                    STATIC + index,
                    Sprite::new(
                        point,
                        Animation(vec![Frame { picture, ms: 0 }]),
                        h.now_ms(),
                        false,
                    ),
                )?;
            }
            Prepared::Loop(index, point, a) => {
                let key = LOOP + index;
                self.insert(key, Sprite::new(point, a, h.now_ms(), true))?;
                stage::submit(h, id, vec![self.0[&key].draw(key, &Mask::new())])?;
            }
            Prepared::Tiles((path, size), overlap) => {
                return Ok(State::LegacyTransition(transition2005::Transition::tiles(
                    canvas,
                    path,
                    size,
                    overlap,
                    h.now_ms(),
                )?));
            }
        }
        Ok(State::Running)
    }
    pub(super) fn layer(
        &mut self,
        slot: i32,
        point: [i32; 3],
        a: Animation,
        now: u64,
    ) -> Result<()> {
        self.insert(slot + 1, Sprite::new(point, a, now, true))
    }
    // m0 emits a new placement every ten milliseconds. Repeating a frame
    // changes its position without resetting the c0 animation clock.
    pub(super) fn timeline(
        &mut self,
        slot: i32,
        point: [i32; 3],
        anim: Option<&Animation>,
        same_frame: bool,
        now: u64,
    ) -> Result<Option<Picture>> {
        let Some(anim) = anim else {
            self.forget(slot);
            return Ok(None);
        };
        if same_frame && let Some(s) = self.0.get_mut(&(slot + 1)) {
            s.point = point;
            return Ok(Some(s.picture().clone()));
        }
        self.layer(slot, point, anim.clone(), now)?;
        Ok(Some(anim.first()))
    }
    pub(super) fn forget(&mut self, slot: i32) {
        self.0.remove(&(slot + 1));
    }
    pub(super) fn remove(
        &mut self,
        h: &mut dyn HostServices,
        id: ClientId,
        op: i32,
        index: i32,
    ) -> Result<()> {
        ensure!((0..STATIC).contains(&index), "invalid direct sprite index");
        let key = if op == 27 { LOOP } else { STATIC } + index;
        if let Some(mut sprite) = self.0.remove(&key) {
            if sprite.shown {
                stage::submit(h, id, vec![json!({"op":"remove","id":key})])?;
            }
            if op == 25 {
                sprite.parked = true;
                sprite.shown = false;
                self.0.insert(key, sprite);
            }
        }
        Ok(())
    }
    pub(super) fn publish(
        &mut self,
        h: &mut dyn HostServices,
        id: ClientId,
        mask: &Mask,
    ) -> Result<()> {
        let mut ops = vec![];
        for (&key, s) in &mut self.0 {
            if !s.parked && !s.shown {
                s.shown = true;
                ops.push(s.draw(key, mask));
            }
        }
        stage::submit(h, id, ops)
    }
    pub(super) fn restore(
        &mut self,
        h: &mut dyn HostServices,
        id: ClientId,
        mask: &Mask,
    ) -> Result<()> {
        let mut ops = vec![];
        for (&key, s) in &mut self.0 {
            if s.parked {
                s.parked = false;
                s.shown = true;
                ops.push(s.draw(key, mask));
            }
        }
        stage::submit(h, id, ops)
    }
    pub(super) fn republish(&self, ops: &mut Vec<Value>, mask: &Mask) {
        if let Some(pic) = &self.1 {
            ops.push(Self::backdrop(pic));
        }
        for (&key, s) in &self.0 {
            if key >= STATIC && s.shown {
                ops.push(s.draw(key, mask));
            }
        }
    }
    pub(super) fn clear(&mut self, ops: &mut Vec<Value>) {
        for (&key, s) in &self.0 {
            if key >= STATIC && s.shown {
                ops.push(json!({"op":"remove","id":key}));
            }
        }
        self.0.clear();
    }
    pub(super) fn visibility(&self, ops: &mut Vec<Value>, mask: &Mask) {
        for (&key, s) in &self.0 {
            if key >= STATIC && s.shown {
                ops.push(
                    json!({"op":"set_visible","id":key,"visible":!mask.contains(&s.point[2])}),
                );
            }
        }
    }
    pub(super) fn advance(
        &mut self,
        h: &mut dyn HostServices,
        id: ClientId,
        mask: &Mask,
        sources: &mut BTreeMap<i32, Picture>,
    ) -> Result<()> {
        let mut ops = vec![];
        let now = h.now_ms();
        for (&key, s) in &mut self.0 {
            if !mask.contains(&s.point[2]) && s.advance(now) {
                if key < STATIC {
                    let source = sources
                        .get_mut(&(key - 1))
                        .context("missing animated layer")?;
                    *source = s.picture().clone();
                    ops.push(json!({"op":"set_paint","id":key,"paint":{"kind":"image","asset":source.0}}));
                } else {
                    ops.push(s.draw(key, mask));
                }
            }
        }
        stage::submit(h, id, ops)
    }
    pub(super) fn wake(&self, until: VmYield, mask: &Mask) -> VmYield {
        let Some(next) = self
            .0
            .values()
            .filter(|s| s.shown && s.animation.0.len() > 1 && !mask.contains(&s.point[2]))
            .map(|s| s.next)
            .min()
        else {
            return until;
        };
        match until {
            VmYield::WaitForInput => VmYield::WaitUntil(next),
            VmYield::WaitUntil(n) => VmYield::WaitUntil(n.min(next)),
            _ => until,
        }
    }
    pub(super) fn validate(
        &mut self,
        cfg: &Config,
        now: u64,
        visible: &BTreeMap<i32, (i32, [i32; 3])>,
    ) -> Result<()> {
        if self.empty() {
            return Ok(());
        }
        ensure!(
            cfg.profile == "2005" && self.0.len() <= LIMIT,
            "invalid saved 2005 sprites"
        );
        let root = cfg.picture_root()?;
        let validate = |(path, size): &Picture| -> Result<()> {
            let index = path
                .strip_prefix(root)
                .and_then(|p| p.strip_prefix('/'))
                .and_then(|p| p.strip_suffix(".png"))
                .context("invalid sprite path")?
                .parse::<u32>()?;
            ensure!(
                path == &format!("{root}/{index}.png")
                    && size.iter().all(|v| (1..=16384).contains(v)),
                "invalid saved sprite"
            );
            Ok(())
        };
        if let Some(pic) = &self.1 {
            validate(pic)?;
        }
        for (&key, s) in &mut self.0 {
            let n = s.animation.0.len();
            ensure!(
                s.frame < n && n <= 255 && !(s.parked && s.shown),
                "invalid c0 frame"
            );
            ensure!(
                if key < STATIC {
                    key > 0 && visible.contains_key(&(key - 1)) && s.shown
                } else if key < LOOP {
                    n == 1
                } else {
                    ((key - LOOP) as usize) < cfg.sprites.len() && s.shown
                },
                "invalid 2005 sprite key"
            );
            for f in &s.animation.0 {
                validate(&f.picture)?;
                ensure!(f.ms <= 65535, "invalid saved sprite duration");
            }
            let duration = s.animation.0[s.frame].ms.max(1);
            let remaining = s.remaining.take().unwrap_or(duration);
            ensure!(remaining <= duration, "invalid saved c0 time");
            s.next = now.saturating_add(remaining);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn demo() -> Animation {
        Animation(
            [10, 20]
                .map(|n| Frame {
                    picture: (format!("test/{n}.png"), [32, 12]),
                    ms: n,
                })
                .to_vec(),
        )
    }
    #[test]
    fn native_frame_pairs_order_image_then_time() -> Result<()> {
        let data = [2, 0, 0, 0, 25, 177, 0, 255, 150, 0, 25, 178, 0, 1, 10, 0];
        assert_eq!(rows(&data)?, [(6527, 150), (6528, 264)]);
        assert!(rows(&data[..15]).is_err());
        assert!(rows(&[0; 4]).is_err());
        Ok(())
    }
    #[test]
    fn timeline_repositions_without_restarting_and_static_frames_retire_the_clock() -> Result<()> {
        let mut s = Sprites::default();
        let animation = demo();
        assert_eq!(
            s.timeline(2, [0; 3], Some(&animation), false, 100)?
                .unwrap()
                .0,
            "test/10.png"
        );
        assert!(s.0.get_mut(&3).unwrap().advance(110));
        assert_eq!(
            s.timeline(2, [1, 2, 3], Some(&animation), true, 120)?
                .unwrap()
                .0,
            "test/20.png"
        );
        assert_eq!(s.0[&3].point, [1, 2, 3]);
        assert_eq!(
            s.wake(VmYield::WaitForInput, &Mask::new()),
            VmYield::WaitUntil(130)
        );
        assert!(s.timeline(2, [1, 2, 3], None, false, 125)?.is_none());
        assert!(s.empty());
        Ok(())
    }
    #[test]
    fn clocks_wake_waits_and_restore_from_validated_paths() -> Result<()> {
        let mut sprites = Sprites::default();
        sprites.layer(3, [0, 0, 2], demo(), 100)?;
        let mask = Mask::new();
        assert_eq!(
            sprites.wake(VmYield::WaitForInput, &mask),
            VmYield::WaitUntil(110)
        );
        let mut stage = stage::Stage::default();
        stage.legacy = sprites.clone();
        stage.pause(104, true);
        assert_eq!(stage.wake(VmYield::WaitForInput), VmYield::WaitForInput);
        stage.pause(204, false);
        assert_eq!(stage.wake(VmYield::WaitForInput), VmYield::WaitUntil(210));
        let s = sprites.0.get_mut(&4).unwrap();
        assert!(!s.advance(109));
        assert!(s.advance(110));
        assert_eq!(s.picture().0, "test/20.png");
        assert!(s.advance(900));
        assert_eq!(s.picture().0, "test/10.png");
        let cfg: Config = serde_json::from_value(
            json!({"canvas":[800,600],"profile":"2005","scripts":"scripts","pictures":"test"}),
        )?;
        let visible = BTreeMap::from([(3, (1, [0, 0, 2]))]);
        let mut restored: Sprites = serde_json::from_slice(&serde_json::to_vec(&sprites)?)?;
        restored.validate(&cfg, 300, &visible)?;
        assert_eq!(
            restored.wake(VmYield::WaitForInput, &mask),
            VmYield::WaitUntil(310)
        );
        restored.0.get_mut(&4).unwrap().animation.0.clear();
        assert!(restored.validate(&cfg, 300, &visible).is_err());
        let mut snapshot = stage.save_snapshot(206);
        snapshot.legacy.validate(&cfg, 500, &visible)?;
        assert_eq!(
            snapshot.wake(VmYield::WaitForInput),
            VmYield::WaitUntil(504)
        );
        stage.pause(208, true);
        let mut paused = stage.save_snapshot(600);
        paused.legacy.validate(&cfg, 800, &visible)?;
        assert_eq!(
            paused.legacy.wake(VmYield::WaitForInput, &mask),
            VmYield::WaitUntil(802)
        );
        sprites.forget(3);
        assert!(sprites.empty());
        Ok(())
    }
}
