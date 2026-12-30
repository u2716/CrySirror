// SPDX-License-Identifier: MPL-2.0
//! Optional CPU render-target diagnostics. Counts are color sample stores
//! (including overdraw), not unique pixels or visibility after later passes.
use super::{Draw, Engine, Kind, MaterialData, Shading};
use std::{
    cell::RefCell,
    collections::HashMap,
    hash::{DefaultHasher, Hash, Hasher},
    sync::{Arc, OnceLock},
};

pub(super) fn enabled() -> bool {
    static ENABLED: OnceLock<bool> = OnceLock::new();
    *ENABLED.get_or_init(|| std::env::var("CRYSIRROR_UNITY_OFFSCREEN_TRACE").as_deref() == Ok("1"))
}

#[derive(Clone, Copy, Hash)]
pub(super) enum Origin {
    Camera { id: i32, cubemap: bool },
    Command { pass: i32 },
}

pub(super) struct Inputs {
    pub origin: Origin,
    pub active_camera: Option<i32>,
    pub renderer: Option<i32>,
    pub mesh_id: i32,
    pub mat: i32,
    pub slot: usize,
    pub material: Arc<MaterialData>,
    pub fallback: bool,
}

#[derive(Default, Debug, PartialEq, Eq)]
pub(super) struct Writes {
    stores: u64,
    changes: u64,
}

impl Writes {
    #[inline]
    pub(super) fn record(&mut self, prior: [u8; 4], pixel: &[u8]) {
        self.stores += 1;
        self.changes += u64::from(prior.as_slice() != pixel);
    }

    pub(super) fn add(&mut self, other: Self) {
        self.stores += other.stores;
        self.changes += other.changes;
    }
}

// Keep no scene references, names or per-frame history. Show the first
// occurrence of each write outcome, then sparse checkpoints for persistent
// draws. Bound even a program issuing new temporary ids every frame.
const MAX_KEYS: usize = 512;
#[derive(Default)]
struct History {
    counts: HashMap<u64, u64>,
    truncated: bool,
}

impl History {
    fn observe(&mut self, key: u64) -> Option<u64> {
        if self.counts.len() == MAX_KEYS && !self.counts.contains_key(&key) {
            if !self.truncated {
                self.truncated = true;
                eprintln!("Unity offscreen trace: key limit {MAX_KEYS}, suppressing new groups");
            }
            return None;
        }
        let count = self.counts.entry(key).or_default();
        *count = count.saturating_add(1);
        (*count == 1 || (*count >= 256 && count.is_power_of_two())).then_some(*count)
    }
}

thread_local! {
    static HISTORY: RefCell<History> = RefCell::new(History::default());
}

// Use only already loaded metadata. Never trigger a lazy asset load, or
// nest the graphics/world/files locks for a diagnostic.
fn label(e: &Engine, id: Option<i32>) -> String {
    let Some(id) = id else { return "none".into() };
    let (name, source) = {
        let Ok(world) = e.world.try_lock() else { return format!("{id}:unknown") };
        let Ok(obj) = world.obj(id) else { return format!("{id}:unknown") };
        match &obj.kind {
            Kind::Asset(asset) => (obj.name.clone(), asset.source),
            _ => {
                let path = world.owner(id).map(|go| world.path(go)).unwrap_or_default();
                return format!("{id}:{path:?}");
            }
        }
    };
    let Some(src) = source else { return format!("{id}:{name:?}@no_source") };
    let file = e.files.try_lock().ok()
        .and_then(|files| files.files.get(src.file).map(|f| f.name.clone()));
    format!("{id}:{name:?}@{:?}#{}", file.as_deref().unwrap_or("unknown"), src.path_id)
}

impl Inputs {
    pub(super) fn report(&self, e: &Engine, draw: &Draw, target: i32, size: [u32; 2],
        samples: usize, writes: Writes)
    {
        let shading = match draw.shading {
            Shading::Ui(_) => "ui",
            Shading::SoftMask(_) => "soft_mask",
            Shading::Surface { .. } if self.fallback => "base_only",
            Shading::Surface { .. } => "surface",
            Shading::SunDirection { .. } => "sun_direction",
            Shading::Phase(_) => "phase",
        };
        let mut key = DefaultHasher::new();
        (std::ptr::from_ref(e), self.origin, self.active_camera, target, size, samples,
            self.renderer, self.mesh_id, draw.group, (self.mat, self.slot)).hash(&mut key);
        (self.material.shader, &self.material.keywords, draw.texture, shading,
            writes.stores > 0, writes.changes > 0).hash(&mut key);
        let Some(count) = HISTORY.with(|h| h.borrow_mut().observe(key.finish())) else { return };
        let frame = e.clock.try_lock().ok().map(|c| c.frame);
        let (origin, camera, pass) = match self.origin {
            Origin::Camera { id, cubemap } =>
                (if cubemap { "cubemap" } else { "camera" }, Some(id), "implicit".to_owned()),
            Origin::Command { pass } => ("command", self.active_camera, pass.to_string()),
        };
        eprintln!(
            "Unity offscreen trace frame={frame:?} occurrence={count} origin={origin} camera={} target={} size={}x{} samples={samples} pass={pass} renderer={} mesh={} submesh={} slot={} material={} shader={} keywords={:?} texture={} shading={shading} color_stores={} color_changes={}",
            label(e, camera), label(e, Some(target)), size[0], size[1], label(e, self.renderer),
            label(e, Some(self.mesh_id)), draw.group, self.slot, label(e, Some(self.mat)),
            label(e, self.material.shader), self.material.keywords, label(e, draw.texture),
            writes.stores, writes.changes,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::{Cull, Depth, Mat4, Pixels, Vec2, Vec3, Vec4, mixed_face_mesh, texture};

    #[test]
    fn offscreen_trace_bounds_repeated_and_transient_draws() {
        let mut h = History::default();
        assert_eq!(h.observe(0), Some(1));
        for _ in 2..256 { assert_eq!(h.observe(0), None); }
        assert_eq!(h.observe(0), Some(256));
        for key in 1..MAX_KEYS as u64 { assert_eq!(h.observe(key), Some(1)); }
        assert_eq!(h.observe(MAX_KEYS as u64), None);
        assert!(h.truncated);
        assert_eq!(h.counts.len(), MAX_KEYS);
        assert_eq!(h.observe(0), None);
        assert_eq!(h.counts[&0], 257);
    }

    #[test]
    fn offscreen_trace_distinguishes_stores_changes_depth_and_cutout() -> crate::native::R<()> {
        let e = crate::native::session::empty_engine("2018.2.21f1", [8, 8]);
        let tex = texture(&e, None)?;
        let mut draw = Draw {
            trace: None, viewport: None, scissor: None, mesh: Arc::new(mixed_face_mesh()),
            group: 1, model: Mat4::IDENTITY, cull: Cull::CounterClockwise,
            shading: Shading::Surface { tint: Vec4::ONE, cutoff: 0. },
            brightness: 1., scale: Vec2::ONE, offset: Vec2::ZERO, texture: None,
        };
        let mut dst = Pixels { width: 8, height: 8, revision: 0, rgba: vec![0; 256].into() };
        let mut depth = vec![1.; 64];
        let render = |d: &Draw, dst: &mut Pixels, depth: &mut [f32]| {
            d.raster::<true>(Mat4::IDENTITY, Mat4::IDENTITY, Vec3::ZERO, dst, depth,
                &mut [], &tex, false, [0.; 2], Depth::D32)
        };
        let mut writes = render(&draw, &mut dst, &mut depth)?;
        assert_eq!(writes, Writes { stores: 32, changes: 32 });
        let white = dst.rgba.clone();
        writes.add(render(&draw, &mut dst, &mut depth)?);
        assert_eq!(writes, Writes { stores: 64, changes: 32 });
        depth.fill(0.);
        assert_eq!(render(&draw, &mut dst, &mut depth)?, Writes::default());
        depth.fill(1.);
        draw.shading = Shading::Surface { tint: Vec4::ZERO, cutoff: 0.5 };
        assert_eq!(render(&draw, &mut dst, &mut depth)?, Writes::default());
        assert_eq!(dst.rgba, white);
        assert_eq!(depth, vec![1.; 64]);
        Ok(())
    }
}
