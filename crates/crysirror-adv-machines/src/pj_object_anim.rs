// SPDX-License-Identifier: MPL-2.0
//! ANM1 programs on ordinary graphic definitions. Child graphics each own
//! an independent cursor and image, unlike ANM1 10/29 on the same sprite.
#[path = "pj_menu_tracks.rs"]
pub(super) mod menu_tracks;
use super::*;
use crate::agf::Bitmap;
const MAX_SOURCE_BYTES: usize = 32 << 20;
use crate::pj_mark::audio::{self, Cue};
use crate::pj_mark::{
    Motion, Step,
    tween::{self, Tween},
};
const MAX_TRACKS: usize = 512;
use crate::scene::{Layers, Scene};
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet, VecDeque};

const FIRST: i32 = 63000;
const LIMIT: usize = 1024;
const DEPTH: usize = 64;

#[derive(Default, Clone, Serialize, Deserialize)]
pub(super) struct Objects {
    #[serde(default)]
    visual: BTreeMap<i32, Visual>,
    #[serde(default)]
    fresh: Option<i32>,
    #[serde(default)]
    patches: BTreeMap<i32, Patch>,
    #[serde(skip)]
    loading: Option<(i32, i32)>,
    #[serde(default)]
    sounds: Vec<(String, Cue)>,
    #[serde(default)]
    rasters: BTreeMap<i32, BTreeMap<String, Option<Bitmap>>>,
    playing: BTreeMap<i32, Cursor>,
    children: BTreeMap<i32, Vec<Link>>,
    pending: VecDeque<Request>,
    detached: BTreeMap<i32, i32>,
    #[serde(skip)]
    warnings: BTreeSet<String>,
}

#[derive(Clone, Serialize, Deserialize)]
struct Link {
    slot: i32,
    flags: i32,
    parent_xy: [i32; 2],
    // An omitted coordinate is placed using intrinsic dimensions, which
    // only become available after the host has sized the graphic.
    automatic: [bool; 2],
    canvas: [u32; 2],
}

#[derive(Clone, Serialize, Deserialize)]
struct Request {
    parent: i32,
    name: String,
    flags: i32,
    group: i32,
    xy: [i32; 2],
    #[serde(default)]
    delta: Visual,
    #[serde(default)]
    alpha: i32,
}
#[derive(Clone, Serialize, Deserialize)]
struct Cursor {
    ops: Vec<Op>,
    modern: bool,
    // Keep next/elapsed/applied at their old save keys.
    #[serde(flatten)]
    root: Track,
    #[serde(default)]
    branches: VecDeque<Track>,
}

#[derive(Default, Clone, Serialize, Deserialize)]
#[serde(default)]
struct Track {
    entry: usize,
    next: usize,
    elapsed: Option<u32>,
    applied: i32,
    tween: Option<Box<Motion>>,
    stopped: bool,
}

// Deltas survive cursor unlinking at 420374. Keep fractional movement and
// rotation until submission, independent of script-side integer properties.
#[derive(Default, Clone, Serialize, Deserialize)]
struct Visual {
    xy: [f32; 2],
    angle: [f32; 3],
    scale: [f32; 2],
    tint: [i32; 3],
    ripple: [f32; 3],
    pivot: [f32; 2],
    #[serde(default)]
    clip: [i32; 4],
}

// 41F257 and 41F64F both call 4345B0 -> 443D70. Its inner loop
// copies complete RGBA rows, including alpha zero. For repeated writes
// to one fixed rectangle, retain the source UV instead of a CPU bitmap.
// The base mesh has a hole so transparent source texels erase old ones.
#[derive(Clone, Serialize, Deserialize)]
struct Patch {
    name: String,
    source: Option<(String, [i32; 2])>,
    current: Option<([i32; 6], [i32; 2])>,
}
fn contains([w, h]: [i32; 2], [x, y, r, b]: [i32; 4]) -> bool {
    (1..=16384).contains(&w)
        && (1..=16384).contains(&h)
        && x >= 0
        && y >= 0
        && r > 0
        && b > 0
        && x <= w - r
        && y <= h - b
}

impl Patch {
    fn valid(&self) -> bool {
        safe_name(&self.name)
            && self.source.as_ref().is_none_or(|(name, size)| {
                VfsPath::new(Mount::Asset, name).is_ok()
                    && size.iter().all(|x| (1..=16384).contains(x))
            })
            && self.current.is_none_or(|([x, y, w, h, u, v], dims)| {
                contains(dims, [x, y, w, h])
                    && self
                        .source
                        .as_ref()
                        .is_some_and(|(_, size)| contains(*size, [u, v, w, h]))
            })
    }
    fn draw(&self, l: &mut serde_json::Value) {
        let (Some(([x, y, w, h, u, v], [dw, dh])), Some((source, [sw, sh]))) =
            (self.current, &self.source)
        else {
            return;
        };
        let Some(base) = l["paint"]["asset"].as_str() else {
            return;
        };
        let color: [f32; 4] = std::array::from_fn(|i| {
            let c = l["paint"]["tint"][i].as_u64().unwrap_or(255) as u8;
            if i == 3 {
                c as f32 / 255.
            } else {
                crysirror_image::color::srgb8_to_linear(c)
            }
        });
        let uv: [f64; 4] =
            std::array::from_fn(|i| l["uv"][i].as_f64().unwrap_or(if i < 2 { 0. } else { 1. }));
        let mut parts = Vec::new();
        let mut quad =
            |texture: &str, [left, top, right, bottom]: [i32; 4], [u0, v0, u1, v1]: [f64; 4]| {
                let vertices = [
                    (left, top, u0, v0),
                    (right, top, u1, v0),
                    (left, bottom, u0, v1),
                    (right, bottom, u1, v1),
                ]
                .map(|(px, py, a, b)| json!({"position":[px,py,0.5,1.],"uv":[a,b],"color":color}));
                parts.push(json!({"texture":texture,"vertices":vertices,"indices":[0,1,2,2,1,3]}));
            };
        let sx = |i: i32| uv[0] + (uv[2] - uv[0]) * i as f64 / dw as f64;
        let sy = |i: i32| uv[1] + (uv[3] - uv[1]) * i as f64 / dh as f64;
        for rect in [
            [0, 0, dw, y],
            [0, y + h, dw, dh],
            [0, y, x, y + h],
            [x + w, y, dw, y + h],
        ] {
            let [a, b, r, d] = rect;
            if r > a && d > b {
                quad(base, rect, [sx(a), sy(b), sx(r), sy(d)]);
            }
        }
        quad(
            source,
            [x, y, x + w, y + h],
            [
                u as f64 / *sw as f64,
                v as f64 / *sh as f64,
                (u + w) as f64 / *sw as f64,
                (v + h) as f64 / *sh as f64,
            ],
        );
        l.as_object_mut().unwrap().remove("uv");
        l["paint"] = json!({"kind":"projected_mesh","frame":{"size":[dw,dh],"parts":parts}});
    }
}

impl Visual {
    fn finite(&self) -> bool {
        self.xy
            .iter()
            .chain(&self.angle)
            .chain(&self.scale)
            .chain(&self.ripple)
            .chain(&self.pivot)
            .all(|x| x.is_finite() && x.abs() <= 16777216.)
    }
    fn add(&mut self, delta: &Self, flags: i32) {
        if flags & 2 != 0 {
            for i in 0..2 {
                self.xy[i] += delta.xy[i];
            }
        }
        if flags & 4 != 0 {
            for i in 0..2 {
                self.scale[i] += delta.scale[i];
            }
        }
        if flags & 8 != 0 {
            for i in 0..3 {
                self.angle[i] = (self.angle[i] + delta.angle[i]) % 360.;
            }
        }
        if flags & 128 != 0 {
            for i in 0..3 {
                self.tint[i] = self.tint[i].wrapping_add(delta.tint[i]);
            }
        }
    }
    fn draw(&self, l: &mut serde_json::Value) {
        for i in 0..2 {
            if self.xy[i] != 0. {
                l["rect"][i] = json!(l["rect"][i].as_f64().unwrap_or_default() + self.xy[i] as f64);
            }
        }
        if self.angle != [0.; 3] || self.scale != [0.; 2] {
            let t = &mut l["transform"];
            for (i, key) in ["pivot_x", "pivot_y"].iter().copied().enumerate() {
                if t[key].is_null() {
                    t[key] = json!(self.pivot[i]);
                }
            }
            for (i, key) in ["rotate_x", "rotate_y", "rotate"]
                .iter()
                .copied()
                .enumerate()
            {
                if self.angle[i] != 0. {
                    t[key] =
                        json!(t[key].as_f64().unwrap_or(0.) + self.angle[i].to_radians() as f64);
                }
            }
            for (i, key) in ["scale_x", "scale_y"].iter().copied().enumerate() {
                if self.scale[i] != 0. {
                    t[key] = json!(t[key].as_f64().unwrap_or(1.) + self.scale[i] as f64 / 100.);
                }
            }
        }
        if self.clip != [0; 4] {
            let uv: [f64; 4] =
                std::array::from_fn(|i| l["uv"][i].as_f64().unwrap_or(if i < 2 { 0. } else { 1. }));
            let mut next = uv;
            for i in 0..2 {
                let width = l["rect"][2 + i].as_f64().unwrap_or(0.);
                let a = f64::from(self.clip[i]).max(0.);
                let b = (width + f64::from(self.clip[2 + i])).min(width);
                if a >= b {
                    l["visible"] = json!(false);
                    return;
                }
                let step = (uv[i + 2] - uv[i]) / width;
                next[i] = uv[i] + a * step;
                next[i + 2] = uv[i] + b * step;
                l["rect"][i] = json!(l["rect"][i].as_f64().unwrap_or(0.) + a);
                l["rect"][2 + i] = json!(b - a);
                let key = ["pivot_x", "pivot_y"][i];
                if let Some(x) = l["transform"][key].as_f64() {
                    l["transform"][key] = json!(x - a);
                }
            }
            l["uv"] = json!(next);
        }
        for (i, delta) in self.tint.iter().copied().enumerate() {
            if delta != 0 {
                let c = l["paint"]["tint"][i].as_i64().unwrap_or(255);
                l["paint"]["tint"][i] = json!((c + i64::from(delta)).clamp(0, 255));
            }
        }
    }
}

#[derive(Clone, Serialize, Deserialize)]
enum Op {
    Stop,
    Delay(u32),
    Fade(i32, u32),
    Attach(String, i32, bool),
    Release,
    Clear,
    Jump(usize),
    Restart,
    Chance(i32, usize),
    Fork(usize, bool),
    Frame,
    Advance,
    WaitVisible,
    WaitClock,
    Clip([i32; 4], u32),
    Visible(bool),
    Origin(i32, i32),
    Sound(String, Cue),
    Copy(String, [i32; 6], bool),
    Composite(String, [i32; 6], u8, bool),
    Move([f32; 2], u32),
    Rotate([i32; 3], u32),
    Tween(Tween, u32),
}

fn safe_flags(flags: i32, modern: bool) -> bool {
    flags == -1 || flags & !(if modern { 0x1bf } else { 0x133 }) == 0
}

fn safe_name(name: &str) -> bool {
    !name.is_empty() && name.len() <= 256 && VfsPath::new(Mount::Asset, name).is_ok()
}

impl Cursor {
    fn decode(data: &[u8], early: bool, modern: bool) -> Result<Self> {
        ensure!(data.starts_with(b"ANM1"), "not an ANM1 object");
        let count = word(data, 4)? as usize;
        let mut pc = word(data, 8)? as usize;
        let end = word(data, 12)? as usize;
        ensure!(
            count <= 16
                && pc >= 16 + 32 * count
                && pc < end
                && end <= data.len()
                && end - pc <= 65536,
            "invalid ANM1 object directory"
        );
        let mut names = BTreeMap::new();
        let mut images = BTreeMap::new();
        for r in data[16..16 + count * 32].chunks_exact(32) {
            // 41d5a1 saves every name by its low nibble. Older tables
            // (4100d5/4199c1) store image handles separately.
            if r[0] < 16 {
                images.insert(u32::from(r[0]), sjis(&r[1..])?);
            }
            if modern || matches!(r[0] & 0xf0, 0x10 | 0x20) {
                names.insert(u32::from(r[0] & 15), sjis(&r[1..])?);
            }
        }
        let mut ops = Vec::new();
        let start = pc;
        let mut offsets = BTreeMap::new();
        let mut patch = None;
        let mut retained = false;
        let mut furthest = 0;
        macro_rules! read {
            () => {{
                let n = word(&data[..end], pc)?;
                pc += 4;
                n
            }};
        }
        macro_rules! target {
            () => {{
                let dest = read!() as usize;
                furthest = furthest.max(dest);
                dest
            }};
        }
        loop {
            offsets.insert(pc - start, ops.len());
            let op = read!();
            let item = match op {
                0 => Op::Stop,
                1 | 49 if modern => Op::Stop, // 420020: same 41F1BA as opcode zero
                2 => Op::Jump(target!()),
                3 => Op::Restart,
                4 => {
                    let n = read!();
                    ensure!(
                        modern || n <= i32::MAX as u32,
                        "ambiguous legacy ANM1 threshold"
                    );
                    Op::Chance(n as i32, target!())
                }
                5 => Op::Delay(read!()),
                6 | 24 | 41 | 42 if modern => {
                    let id = read!();
                    let name = images.get(&id).context("missing ANM1 image handle")?;
                    let mut rect = [0; 6];
                    for v in &mut rect {
                        *v = read!() as i32;
                    }
                    let [x, y, w, h, u, v] = rect;
                    ensure!(
                        safe_name(name)
                            && contains([16384; 2], [x, y, w, h])
                            && contains([16384; 2], [u, v, w, h]),
                        "invalid ANM1 patch source or extent"
                    );
                    retained |= *patch.get_or_insert((id, [x, y, w, h])) != (id, [x, y, w, h]);
                    if matches!(op, 41 | 42) {
                        retained = true;
                        let mode = read!();
                        ensure!(mode <= 12, "unsupported ANM1 blend selector");
                        Op::Composite(name.clone(), rect, mode as u8, op == 42)
                    } else {
                        Op::Copy(name.clone(), rect, op == 24)
                    }
                }
                7 | 48 if modern => {
                    let xy = [read!() as i32, read!() as i32];
                    let d = if op == 48 { read!() as i32 } else { 1 };
                    Op::Move(
                        xy.map(|v| v as f32 / if d == 0 { 1. } else { d as f32 }),
                        frames(read!()),
                    )
                }
                44 if modern => Op::WaitClock,
                45 if modern => {
                    let mut d = [0; 4];
                    for v in &mut d {
                        *v = read!() as i32;
                    }
                    Op::Clip(d, frames(read!()))
                }
                8 | 13 | 14 | 30..=39 | 43 if modern => {
                    let Step::Tween(t, n) = tween::decode(op, &data[..end], &mut pc)? else {
                        bail!("invalid ANM1 tween");
                    };
                    Op::Tween(t, n)
                }
                9 | 25 if modern => {
                    let mut xyz = [0; 3];
                    for axis in &mut xyz[if op == 9 { 2 } else { 0 }..] {
                        *axis = read!() as i32;
                    }
                    Op::Rotate(xyz, frames(read!()))
                }
                10 | 29 if modern => Op::Fork(target!(), op == 29),
                // 41F378 advances one word, 41F5F6 advances two. Both
                // yield status 10001; 41F60F advances without yielding.
                11 | 20 | 21 => Op::Frame,
                18 => {
                    let _ = read!();
                    Op::Frame
                }
                47 if modern => Op::Advance,
                12 => Op::Fade(read!() as i32, read!()),
                15 | 28 if op == 15 || !early => {
                    let name = names.get(&read!()).context("missing ANM1 object name")?;
                    ensure!(safe_name(name), "invalid ANM1 object name");
                    let flags = read!() as i32;
                    ensure!(
                        safe_flags(flags, modern),
                        "unsupported object link flags {flags:#x}"
                    );
                    Op::Attach(name.clone(), flags, op == 28)
                }
                // 40F3C7/40F405, 41733D/417374/417BFB/417E09,
                // 41F531/41F568/41FBAA/41FCFC/41FD98. 50 appears
                // only in the modern dispatch, 40 and 46 after 2004.
                16 | 17 | 40 | 46 | 50
                    if op <= 17 || (op == 50 && modern) || (op != 50 && !early) =>
                {
                    let Step::Sound(name, cue) = audio::decode(op, &data[..end], &mut pc, &names)?
                    else {
                        bail!("invalid ANM1 audio opcode");
                    };
                    ensure!(safe_name(&name), "invalid ANM1 sound name");
                    Op::Sound(name, cue)
                }
                19 => Op::Release,
                22 => Op::Clear,
                23 if modern => Op::Visible(read!() != 0),
                26 if modern => Op::Origin(read!() as i32, read!() as i32),
                27 if modern => Op::WaitVisible,
                _ => bail!("unsupported ordinary ANM1 instruction {op:#x}"),
            };
            let stop = matches!(item, Op::Stop | Op::Release | Op::Jump(_) | Op::Restart);
            ops.push(item);
            if stop && pc - start > furthest {
                break;
            }
        }
        if ops.iter().any(|op| matches!(op, Op::Clip(..))) {
            ensure!(
                !ops.iter()
                    .any(|op| matches!(op, Op::Tween(Tween::Ripple(..), _))),
                "unsupported clipping of rippled ANM1 image"
            );
        }
        if retained {
            // A later blend must read all earlier writes, including 6/24.
            for op in &mut ops {
                if let Op::Copy(name, rect, instant) = op {
                    *op = Op::Composite(std::mem::take(name), *rect, 9, *instant);
                }
            }
        } else if patch.is_some() {
            ensure!(
                !ops.iter().any(|op| matches!(
                    op,
                    Op::Origin(..) | Op::Clip(..) | Op::Tween(Tween::Ripple(..), _)
                )),
                "ANM1 patch on a moving source rectangle"
            );
        }
        // 41F1C7 branches from the original program start, even for a
        // secondary cursor whose own restart entry is elsewhere (41F1DC).
        for op in &mut ops {
            if let Op::Jump(to) | Op::Fork(to, _) | Op::Chance(_, to) = op {
                *to = *offsets
                    .get(to)
                    .context("ANM1 branch outside instruction starts")?;
            }
        }
        Ok(Self {
            ops,
            modern,
            root: Track::default(),
            branches: VecDeque::new(),
        })
    }
}

fn frames(ms: u32) -> u32 {
    ((ms as i32) / 17).max(1) as u32
}

impl Track {
    fn valid(&self, size: usize) -> bool {
        self.entry < size
            && self.next < size
            && self.tween.as_ref().is_none_or(|m| {
                m.offset
                    .iter()
                    .chain(&m.scale)
                    .chain(&m.ripple)
                    .all(|x| x.is_finite())
            })
    }
    // 40f5a7 / 40f8bf, 417eb0 / 41831e: programming the timer takes
    // a dispatch. The millisecond comparison is strict, including equality.
    // 41ded0 instead consumes the first 17ms tick on that same dispatch.
    fn interval(&mut self, modern: bool, dt: u32, ms: u32, delta: i32) -> (i32, bool) {
        let (elapsed, span, done) = if modern {
            let span = ((ms as i32) / 17).max(1) as u32;
            let n = self.elapsed.unwrap_or(0).saturating_add(1);
            (n, span, n >= span)
        } else {
            let n = self.elapsed.map_or(0, |v| v.saturating_add(dt));
            (n, ms, n > ms)
        };
        let target = if done {
            delta
        } else if modern {
            ((elapsed as f32 / span as f32) * delta as f32) as i32
        } else if span == 0 {
            0
        } else {
            // Win32 MulDiv rounds to nearest, ties away from zero.
            let v = i64::from(delta) * i64::from(elapsed);
            ((v + v.signum() * i64::from(span / 2)) / i64::from(span)) as i32
        };
        let change = target.saturating_sub(self.applied);
        self.applied = if done { 0 } else { target };
        self.elapsed = (!done).then_some(elapsed);
        (change, done)
    }
}

impl Objects {
    fn source_bytes(&self) -> usize {
        self.rasters
            .values()
            .flat_map(|v| v.values().flatten())
            .fold(0usize, |n, b| n.saturating_add(b.rgba.len()))
    }

    pub(super) fn playing(&self, slot: i32) -> bool {
        self.playing.contains_key(&slot)
    }
    pub(super) fn valid(&self) -> bool {
        self.rasters.len() <= 511
            && self.source_bytes() <= MAX_SOURCE_BYTES
            && self.rasters.iter().all(|(&k, r)| {
                (1..=65535).contains(&k)
                    && r.len() <= 16
                    && r.iter().all(|(name, image)| {
                        safe_name(name) && image.as_ref().is_none_or(Bitmap::valid)
                    })
            })
            && self.playing.len() <= LIMIT
            && self.pending.len() <= LIMIT
            && self.sounds.len() <= 4096
            && self.sounds.iter().all(|(n, _)| safe_name(n))
            && self
                .detached
                .keys()
                .all(|k| (FIRST..FIRST + LIMIT as i32).contains(k))
            && self.playing.iter().all(|(&k, c)| {
                (0..=65535).contains(&k)
                    && c.root.valid(c.ops.len())
                    && c.ops.len() <= 16384
                    && c.branches.len() <= MAX_TRACKS
                    && c.branches.iter().all(|t| t.valid(c.ops.len()))
                    && c.ops.iter().all(|op| match op {
                        Op::Composite(_, _, mode, _) if *mode > 12 => false,
                        Op::Composite(name, [x, y, w, h, u, v], _, _)
                        | Op::Copy(name, [x, y, w, h, u, v], _) => {
                            safe_name(name)
                                && contains([16384; 2], [*x, *y, *w, *h])
                                && contains([16384; 2], [*u, *v, *w, *h])
                        }
                        Op::Sound(name, _) => safe_name(name),
                        Op::Attach(name, f, _) => safe_name(name) && safe_flags(*f, c.modern),
                        Op::Fork(t, _) | Op::Jump(t) | Op::Chance(_, t) => *t < c.ops.len(),
                        Op::Tween(t, n) => *n > 0 && t.valid() && !matches!(t, Tween::Clip(_)),
                        Op::Move(d, n) => *n > 0 && d.iter().all(|x| x.is_finite()),
                        Op::Rotate(_, n) | Op::Clip(_, n) => *n > 0,
                        _ => true,
                    })
            })
            && self
                .visual
                .iter()
                .all(|(&k, v)| (0..=65535).contains(&k) && v.finite())
            && self
                .fresh
                .is_none_or(|k| (FIRST..FIRST + LIMIT as i32).contains(&k))
            && self
                .pending
                .iter()
                .all(|r| safe_name(&r.name) && safe_flags(r.flags, true) && r.delta.finite())
            && self.patches.len() <= LIMIT
            && self
                .patches
                .iter()
                .all(|(&k, p)| (0..=65535).contains(&k) && p.valid())
            && self.tree_valid()
    }

    fn tree_valid(&self) -> bool {
        let mut parents = BTreeMap::new();
        for (&owner, list) in &self.children {
            if !(0..=65535).contains(&owner) || list.is_empty() {
                return false;
            }
            for l in list {
                if !(FIRST..FIRST + LIMIT as i32).contains(&l.slot)
                    || parents.insert(l.slot, owner).is_some()
                {
                    return false;
                }
            }
        }
        parents.keys().all(|&k| {
            let mut at = k;
            for _ in 0..DEPTH {
                let Some(&parent) = parents.get(&at) else {
                    return true;
                };
                at = parent;
            }
            false
        })
    }

    // 4324c0 partitions siblings by 0x20. 449349 draws that partition
    // before its owner and 449d59 draws the remaining children afterwards.
    pub(super) fn decorate(&self, layers: &mut Layers) {
        fn order(
            obj: &Objects,
            layers: &mut Layers,
            owner: i32,
            z: i64,
            index: &mut i64,
            depth: usize,
        ) {
            if depth >= DEPTH {
                return;
            }
            let key = 100002 + owner as u32;
            let Some(parent) = layers.get(&key) else {
                return;
            };
            let visible = parent["visible"].as_bool().unwrap_or(true);
            let rect: [i64; 4] =
                std::array::from_fn(|k| parent["rect"][k].as_i64().unwrap_or_default());
            let children = obj.children.get(&owner).map_or(&[][..], Vec::as_slice);
            for before in [true, false] {
                for link in children.iter().filter(|l| (l.flags & 32 != 0) == before) {
                    if let Some(child) = layers.get_mut(&(100002 + link.slot as u32)) {
                        if !visible {
                            child["visible"] = json!(false);
                        }
                        for k in 0..2 {
                            let p = i64::from(link.parent_xy[k]);
                            let offset = if link.flags & 2 != 0 { rect[k] - p } else { 0 };
                            let base = if link.automatic[k] {
                                let extent = child["rect"][2 + k].as_i64().unwrap_or_default();
                                let center = if link.flags & 1 != 0 {
                                    p + rect[2 + k] / 2
                                } else {
                                    i64::from(link.canvas[k]) / 2
                                };
                                center - extent / 2
                            } else {
                                child["rect"][k].as_i64().unwrap_or_default()
                            };
                            child["rect"][k] = json!(base + offset);
                        }
                    }
                    order(obj, layers, link.slot, z, index, depth + 1);
                }
                if before {
                    if let Some(layer) = layers.get_mut(&key) {
                        layer["order"] = json!([z, *index]);
                    }
                    *index += 1;
                }
            }
        }
        for (&slot, &group) in &self.detached {
            if let Some(layer) = layers.get_mut(&(100002 + slot as u32)) {
                let z = layer["order"][0].as_i64().unwrap_or_default();
                layer["order"] = json!([z.div_euclid(65536) * 65536 + i64::from(group), slot]);
            }
        }
        for &root in self.children.keys() {
            if self
                .children
                .values()
                .any(|list| list.iter().any(|l| l.slot == root))
            {
                continue;
            }
            let Some(layer) = layers.get(&(100002 + root as u32)) else {
                continue;
            };
            let z = layer["order"][0].as_i64().unwrap_or_default();
            let mut index = layer["order"][1].as_i64().unwrap_or_default();
            order(self, layers, root, z, &mut index, 0);
        }
        for (&slot, visual) in &self.visual {
            if let Some(layer) = layers.get_mut(&(100002 + slot as u32)) {
                visual.draw(layer);
            }
        }
        if let Some((_, slot)) = self.loading {
            layers.remove(&(100002 + slot as u32));
        }
        for (&slot, p) in &self.patches {
            if let Some(l) = layers.get_mut(&(100002 + slot as u32)) {
                p.draw(l);
            }
        }
    }
}

impl Settings {
    // 41FBBB/41FC02 target the current graphic's initialized pixels.
    // The host serializes image jobs; request the owner exactly once,
    // then resolve source names via the same folders as load_picture.
    pub(crate) fn object_image(&self) -> Option<(i32, Option<String>)> {
        for (&slot, sources) in &self.object_anim.rasters {
            if !self.thumbnails.0.contains_key(&slot) {
                return Some((slot, None));
            }
            if let Some((name, _)) = sources.iter().find(|(_, image)| image.is_none()) {
                return Some((slot, Some(name.clone())));
            }
        }
        None
    }

    pub(crate) fn accept_object_image(
        &mut self,
        slot: i32,
        name: Option<String>,
        image: Bitmap,
    ) -> Result<()> {
        ensure!(image.valid(), "invalid decoded ANM1 bitmap");
        ensure!(
            self.object_image() == Some((slot, name.clone())),
            "ANM1 image job out of order"
        );
        if let Some(name) = name {
            ensure!(
                self.object_anim
                    .source_bytes()
                    .saturating_add(image.rgba.len())
                    <= MAX_SOURCE_BYTES,
                "ANM1 source budget"
            );
            let source = self
                .object_anim
                .rasters
                .get_mut(&slot)
                .and_then(|s| s.get_mut(&name))
                .context("lost ANM1 source")?;
            *source = Some(image);
        } else {
            self.thumbnails.set(slot, image)?;
        }
        Ok(())
    }

    fn object_stamp(
        &mut self,
        scene: &mut Scene,
        slot: i32,
        name: &str,
        [x, y, w, h, u, v]: [i32; 6],
        mode: u8,
    ) -> Result<()> {
        let sp = &scene.sprites[&slot];
        let src = self
            .object_anim
            .rasters
            .get(&slot)
            .and_then(|s| s.get(name))
            .and_then(Option::as_ref)
            .context("missing ANM1 source pixels")?;
        let dst = self
            .thumbnails
            .0
            .get_mut(&slot)
            .context("missing ANM1 destination pixels")?;
        // 434610 adds the current source rectangle's upper left to the
        // destination only. The final word selects 440F80's blend table.
        let [left, top] = sp.crop.map(|[x, y, _, _]| [x, y]).unwrap_or_default();
        let dx = left.checked_add(x).context("ANM1 destination x overflow")?;
        let dy = top.checked_add(y).context("ANM1 destination y overflow")?;
        let [sw, sh] = src.size.map(|n| n as i32);
        let [dw, dh] = dst.size.map(|n| n as i32);
        ensure!(
            mode <= 12 && contains([sw, sh], [u, v, w, h]) && contains([dw, dh], [dx, dy, w, h]),
            "ANM1 blend outside image"
        );
        let pixels = Arc::make_mut(&mut dst.rgba);
        let bytes = w as usize * 4;
        for row in 0..h {
            let from = ((v + row) * sw + u) as usize * 4;
            let to = ((dy + row) * dw + dx) as usize * 4;
            let source = &src.rgba[from..from + bytes];
            let target = &mut pixels[to..to + bytes];
            if mode == 9 {
                target.copy_from_slice(source);
            } else {
                for (d, s) in target.chunks_exact_mut(4).zip(source.chunks_exact(4)) {
                    super::graphic::blend::pixel(d, s, mode);
                }
            }
        }
        scene.dirty = true;
        Ok(())
    }

    // Drain only after the host has resolved freshly attached pictures.
    // Cues already issued remain audible even if a sibling releases the
    // graphic on the same tick.
    pub(crate) fn object_sounds(&mut self) -> Result<Vec<Output>> {
        let mut out = Vec::with_capacity(self.object_anim.sounds.len());
        for (name, cue) in self.object_anim.sounds.drain(..) {
            out.push(cue.output(&name, &mut self.next_sound, &mut self.effect_routes)?);
        }
        Ok(out)
    }

    pub(super) fn clear_object_children(&mut self, scene: &mut Scene, slot: i32) -> bool {
        self.object_anim
            .pending
            .retain(|r| r.parent != slot || r.flags == -1);
        let Some(children) = self.object_anim.children.remove(&slot) else {
            return false;
        };
        for child in children {
            self.release_picture(scene, child.slot);
        }
        true
    }
    pub(super) fn drop_object_anim(&mut self, scene: &mut Scene, slot: i32) {
        if self.object_anim.rasters.remove(&slot).is_some() {
            self.thumbnails.0.remove(&slot);
        }
        self.object_anim.visual.remove(&slot);
        self.object_anim.patches.remove(&slot);
        if self.object_anim.fresh == Some(slot) {
            self.object_anim.fresh = None;
        }
        self.object_anim.playing.remove(&slot);
        self.object_anim.detached.remove(&slot);
        self.object_anim.children.retain(|_, list| {
            list.retain(|l| l.slot != slot);
            !list.is_empty()
        });
        self.clear_object_children(scene, slot);
    }

    fn object_alpha(&mut self, scene: &mut Scene, slot: i32, delta: i32) {
        if delta == 0 {
            return;
        }
        let mut todo = vec![slot];
        while let Some(k) = todo.pop() {
            if let Some(sprite) = scene.sprites.get_mut(&k) {
                let v = self.alpha.entry(k).or_insert(sprite.pose[4]);
                *v = v.saturating_add(delta);
                sprite.pose[4] = (*v).clamp(0, 255);
                scene.dirty = true;
            }
            for req in self
                .object_anim
                .pending
                .iter_mut()
                .filter(|r| r.parent == k && r.flags != -1 && r.flags & 16 != 0)
            {
                req.alpha = req.alpha.saturating_add(delta);
            }
            if let Some(list) = self.object_anim.children.get(&k) {
                todo.extend(list.iter().filter(|l| l.flags & 16 != 0).map(|l| l.slot));
            }
        }
    }

    // 432D90/4330D0/4339D0/4349A0 propagate relative values through
    // child links selected by 02/04/08/80, respectively. A child added
    // by 28 is already linked when the next instruction executes.
    fn apply_object_delta(&mut self, scene: &mut Scene, slot: i32, d: Visual) -> Result<()> {
        let mut todo = vec![(slot, 0xbf)];
        while let Some((id, flags)) = todo.pop() {
            let v = self.object_anim.visual.entry(id).or_default();
            v.add(&d, flags);
            if id == slot && d.ripple != [0.; 3] {
                for i in 0..3 {
                    v.ripple[i] += d.ripple[i];
                }
                self.channels.ripple(slot, v.ripple.map(f64::from));
            }
            ensure!(v.finite(), "ANM1 transform outside supported range");
            if let Some(list) = self.object_anim.children.get(&id) {
                todo.extend(list.iter().filter_map(|l| {
                    let common = flags & l.flags;
                    (common != 0).then_some((l.slot, common))
                }));
            }
            for r in self
                .object_anim
                .pending
                .iter_mut()
                .filter(|r| r.parent == id && r.flags != -1)
            {
                r.delta.add(&d, flags & r.flags);
            }
        }
        scene.dirty = true;
        Ok(())
    }

    fn tick_track(
        &mut self,
        scene: &mut Scene,
        slot: i32,
        dt: u32,
        modern: bool,
        ops: &[Op],
        t: &mut Track,
        queue: &mut VecDeque<Track>,
    ) -> Result<()> {
        let sp = scene.sprites.get(&slot).context("missing ANM1 owner")?;
        let xy = [sp.pose[0], sp.pose[1]];
        loop {
            let (done, instant) = match ops
                .get(t.next)
                .context("ANM1 object cursor out of range")?
                .clone()
            {
                Op::Stop => {
                    t.stopped = true;
                    return Ok(());
                }
                Op::Release => {
                    self.release_picture(scene, slot);
                    return Ok(());
                }
                Op::Clear => {
                    self.release_children(scene, slot);
                    (true, false)
                }
                Op::Delay(ms) => (t.interval(modern, dt, ms, 0).1, false),
                Op::Fade(delta, ms) => {
                    let (change, done) = t.interval(modern, dt, ms, delta);
                    self.object_alpha(scene, slot, change);
                    (done, false)
                }
                Op::Jump(to) => {
                    t.next = to;
                    return Ok(());
                }
                Op::Restart => {
                    t.next = t.entry;
                    return Ok(());
                }
                Op::Chance(n, to) => {
                    t.next = if self.random(100)? < n {
                        to
                    } else {
                        t.next + 1
                    };
                    return Ok(());
                }
                Op::Fork(entry, instant) => {
                    ensure!(queue.len() < MAX_TRACKS, "ANM1 parallel cursor limit");
                    queue.push_back(Track {
                        entry,
                        next: entry,
                        ..Default::default()
                    });
                    (true, instant)
                }
                Op::Sound(name, cue) => {
                    ensure!(
                        self.object_anim.sounds.len() < 4096,
                        "ANM1 sound cue budget"
                    );
                    self.object_anim.sounds.push((name, cue));
                    (true, false)
                }
                Op::Frame => (true, false),
                Op::Advance => (true, true),
                Op::WaitClock => {
                    // 41FC9B records 472AB0. State 20 (41EBA1) clears
                    // on inequality and the next opcode still has to wait.
                    if *t.elapsed.get_or_insert(self.clock) == self.clock {
                        return Ok(());
                    }
                    t.elapsed = None;
                    (true, false)
                }
                Op::WaitVisible => {
                    // 41F6FC falls through if already visible. 41ED1E
                    // releases an existing wait without redispatching.
                    if self.picture_ops.is_hidden(slot) {
                        t.elapsed = Some(0);
                        return Ok(());
                    }
                    (true, t.elapsed.take().is_none())
                }
                Op::Visible(on) => {
                    self.picture_ops.visibility(slot, on);
                    scene.dirty = true;
                    (true, false)
                }
                Op::Composite(name, rect, mode, instant) => {
                    self.object_stamp(scene, slot, &name, rect, mode)?;
                    (true, instant)
                }
                Op::Copy(name, rect, instant) => {
                    let sp = &scene.sprites[&slot];
                    let size = sp
                        .crop
                        .map(|[_, _, w, h]| [w, h])
                        .or(sp.size)
                        .context("unsized ANM1 patch destination")?;
                    let patch = self
                        .object_anim
                        .patches
                        .get_mut(&slot)
                        .context("ANM1 patch missing")?;
                    let [x, y, w, h, u, v] = rect;
                    ensure!(
                        patch.name == name
                            && contains(size, [x, y, w, h])
                            && patch
                                .source
                                .as_ref()
                                .is_some_and(|(_, size)| contains(*size, [u, v, w, h])),
                        "ANM1 patch outside image"
                    );
                    patch.current = Some((rect, size));
                    scene.dirty = true;
                    (true, instant)
                }
                Op::Origin(x, y) => {
                    // 43489A adds the origin delta to both far edges.
                    let sp = scene.sprites.get_mut(&slot).unwrap();
                    let [tw, th] = sp.size.context("ANM1 atlas size unavailable")?;
                    let [w, h] = sp.crop.map(|[_, _, w, h]| [w, h]).unwrap_or([tw, th]);
                    ensure!(
                        x >= 0 && y >= 0 && w > 0 && h > 0 && x <= tw - w && y <= th - h,
                        "ANM1 sheet origin outside texture"
                    );
                    sp.crop = Some([x, y, w, h]);
                    scene.dirty = true;
                    (true, false)
                }
                Op::Move(_, n) | Op::Rotate(_, n) => {
                    let old = t.elapsed.unwrap_or(0);
                    let tick = old.saturating_add(1);
                    let done = tick >= n;
                    let sample =
                        |x: f32| x * (tick as f32 / n as f32) - x * (old as f32 / n as f32);
                    let mut d = Visual::default();
                    match &ops[t.next] {
                        Op::Move(xy, _) => d.xy = xy.map(sample),
                        Op::Rotate(xyz, _) => d.angle = xyz.map(|v| sample(v as f32)),
                        _ => unreachable!(),
                    }
                    self.apply_object_delta(scene, slot, d)?;
                    t.elapsed = (!done).then_some(tick);
                    (done, false)
                }
                Op::Clip(edges, n) => {
                    // 41EBC2 sends differences of truncated edge samples
                    // to 434740. No rectangle clamping until drawing.
                    let old = t.elapsed.unwrap_or(0);
                    let tick = old.saturating_add(1);
                    let clip = &mut self.object_anim.visual.entry(slot).or_default().clip;
                    for (edge, d) in clip.iter_mut().zip(edges) {
                        let sample = |k: u32| (d as f32 * (k as f32 / n as f32)) as i32;
                        *edge = edge.wrapping_add(sample(tick).wrapping_sub(sample(old)));
                    }
                    scene.dirty = true;
                    t.elapsed = (tick < n).then_some(tick);
                    (tick >= n, false)
                }
                Op::Tween(tween, n) => {
                    let m = t.tween.get_or_insert_with(Default::default);
                    if matches!(tween, Tween::Area(_)) && m.elapsed == 0 {
                        // 41F92F -> 434060 reads the actual X percentage
                        // once, before starting the area interpolation.
                        let x = self.transforms.get(&slot).map_or(100., |v| v[3] as f32)
                            + self
                                .object_anim
                                .visual
                                .get(&slot)
                                .map_or(0., |v| v.scale[0]);
                        m.scale = [x; 2];
                    }
                    let old = (**m).clone();
                    let done = tween.apply(m, n, self.random_state.get_or_insert((1, 1)));
                    let d = Visual {
                        xy: std::array::from_fn(|i| m.offset[i] - old.offset[i]),
                        scale: std::array::from_fn(|i| m.scale[i] - old.scale[i]),
                        tint: std::array::from_fn(|i| m.tint[i].wrapping_sub(old.tint[i])),
                        ripple: std::array::from_fn(|i| m.ripple[i] - old.ripple[i]),
                        ..Default::default()
                    };
                    if done {
                        t.tween = None;
                    }
                    self.apply_object_delta(scene, slot, d)?;
                    (done, false)
                }
                Op::Attach(name, flags, instant) => {
                    ensure!(
                        self.object_anim.pending.len() < LIMIT,
                        "ANM1 child spawn limit"
                    );
                    let group = self.picture_ops.group(slot).unwrap_or(5);
                    self.object_anim.pending.push_back(Request {
                        parent: slot,
                        name,
                        flags,
                        group,
                        xy,
                        delta: Visual::default(),
                        alpha: 0,
                    });
                    (true, instant)
                }
            };
            if done {
                t.next += 1;
            }
            if !instant {
                break;
            }
        }
        Ok(())
    }

    fn tick_object(&mut self, scene: &mut Scene, slot: i32, dt: u32) -> Result<()> {
        let Some(mut c) = self.object_anim.playing.remove(&slot) else {
            return Ok(());
        };
        if !scene.sprites.contains_key(&slot) {
            self.drop_object_anim(scene, slot);
            return Ok(());
        }
        if !c.root.stopped {
            self.tick_track(
                scene,
                slot,
                dt,
                c.modern,
                &c.ops,
                &mut c.root,
                &mut c.branches,
            )?;
        }
        // 41DE10/41DDD0 append an unvisited node to the tail of the
        // current 420320 traversal. Existing cursors run only once.
        let mut live = VecDeque::new();
        let mut count = 0;
        while let Some(mut track) = c.branches.pop_front() {
            if !scene.sprites.contains_key(&slot) {
                return Ok(());
            }
            count += 1;
            ensure!(count <= MAX_TRACKS, "recursive ANM1 parallel dispatch");
            self.tick_track(
                scene,
                slot,
                dt,
                c.modern,
                &c.ops,
                &mut track,
                &mut c.branches,
            )?;
            if !track.stopped {
                live.push_back(track);
            }
        }
        c.branches = live;
        if scene.sprites.contains_key(&slot) && (!c.root.stopped || !c.branches.is_empty()) {
            self.object_anim.playing.insert(slot, c);
        }
        Ok(())
    }
    pub(super) fn tick_objects(&mut self, scene: &mut Scene, dt: u32) -> Result<()> {
        self.object_anim.fresh = None;
        let keys: Vec<_> = self.object_anim.playing.keys().copied().collect();
        for slot in keys {
            self.tick_object(scene, slot, dt)?;
        }
        Ok(())
    }
}

fn object_slot(s: &State) -> Result<i32> {
    (FIRST..FIRST + LIMIT as i32)
        .find(|k| {
            !s.scene.sprites.contains_key(k)
                && !s.scene.pictures.contains_key(k)
                && !s.pj.planes.has(*k)
        })
        .context("ANM1 graphic slot limit")
}

impl Script {
    pub(super) fn bind_object_anim(
        &self,
        s: &mut State,
        slot: i32,
        name: &str,
        body: &str,
    ) -> Result<()> {
        if !name.to_ascii_lowercase().ends_with(".anm") {
            return Ok(());
        }
        let result = self
            .anim_sheets
            .0
            .get(&name.to_ascii_lowercase())
            .context("missing ordinary graphic ANM1")
            .and_then(|data| Cursor::decode(data, self.early_timeline, self.elapsed_api));
        match result {
            Ok(cursor) => {
                ensure!(s.pj.object_anim.playing.len() < LIMIT, "ANM1 object budget");
                if cursor.modern {
                    let field = |key: &str| {
                        body.lines()
                            .filter_map(|l| l.split_once('='))
                            .find(|(k, _)| k.trim().eq_ignore_ascii_case(key))
                            .map(|(_, v)| v.split(';').next().unwrap_or("").trim())
                    };
                    let pivot = if let Some((x, y)) = field("pivot").and_then(|p| p.split_once(','))
                    {
                        [x.parse::<f32>()?, y.parse::<f32>()?]
                    } else {
                        [
                            field("xcenter").unwrap_or("0").parse()?,
                            field("ycenter").unwrap_or("0").parse()?,
                        ]
                    };
                    ensure!(
                        pivot.iter().all(|v| v.abs() <= 65536.),
                        "invalid ANM1 pivot"
                    );
                    s.pj.object_anim.visual.entry(slot).or_default().pivot = pivot;
                }
                if let Some(name) = cursor.ops.iter().find_map(|op| match op {
                    Op::Copy(name, ..) => Some(name),
                    _ => None,
                }) {
                    ensure!(s.pj.object_anim.patches.len() < LIMIT, "ANM1 patch budget");
                    s.pj.object_anim.patches.insert(
                        slot,
                        Patch {
                            name: name.clone(),
                            source: None,
                            current: None,
                        },
                    );
                }
                let sources = cursor
                    .ops
                    .iter()
                    .filter_map(|op| match op {
                        Op::Composite(name, ..) => Some((name.clone(), None)),
                        _ => None,
                    })
                    .collect::<BTreeMap<_, _>>();
                if !sources.is_empty() {
                    ensure!(
                        (1..=65535).contains(&slot) && s.pj.object_anim.rasters.len() < 511,
                        "ANM1 retained surface slot limit"
                    );
                    s.pj.object_anim.rasters.insert(slot, sources);
                }
                s.pj.object_anim.playing.insert(slot, cursor);
            }
            Err(reason) => {
                // Retain the existing static picture for unsupported programs.
                // Never execute a prefix or report this as an animated layer.
                let log = &mut s.pj.object_anim.warnings;
                if log.len() < 256 && log.insert(name.to_owned()) {
                    eprintln!("PJADV: static graphic only, {name}: {reason}");
                }
            }
        }
        Ok(())
    }

    pub(crate) fn pending_object(&self, s: &mut State) -> Result<Option<Output>> {
        // Resolve the patch texture through the normal resource lookup
        // and asynchronous size job. The temporary sprite exists only
        // during that job and can never appear in the published scene.
        if let Some((owner, slot)) = s.pj.object_anim.loading.take() {
            let path = s
                .scene
                .pictures
                .remove(&slot)
                .context("ANM1 patch path unavailable")?;
            let size = s
                .scene
                .sprites
                .remove(&slot)
                .and_then(|sp| sp.size)
                .context("ANM1 patch size unavailable")?;
            if let Some(p) = s.pj.object_anim.patches.get_mut(&owner) {
                p.source = Some((path, size));
                ensure!(p.valid(), "invalid ANM1 patch source");
            }
        }
        if let Some((&owner, patch)) =
            s.pj.object_anim
                .patches
                .iter()
                .find(|(_, p)| p.source.is_none())
        {
            let slot = object_slot(s)?;
            s.scene.set_sprite(slot, 0, 0);
            s.pj.object_anim.loading = Some((owner, slot));
            return Ok(Some(Output::Picture(slot, patch.name.clone())));
        }
        // Resume the live list only after load_picture has sized this
        // graphic. No old cursor may run twice while the host yields.
        if let Some(slot) = s.pj.object_anim.fresh.take() {
            s.pj.tick_object(&mut s.scene, slot, 0)?;
        }
        while let Some(req) = s.pj.object_anim.pending.pop_front() {
            if req.flags != -1 && !s.scene.sprites.contains_key(&req.parent) {
                continue;
            }
            let slot = object_slot(s)?;
            let def = self.defs.get(&req.name.to_ascii_lowercase());
            let automatic = ["xpos", "ypos"].map(|key| {
                !def.is_some_and(|d| {
                    d.lines()
                        .filter_map(|l| l.split_once('='))
                        .any(|(k, _)| k.trim().eq_ignore_ascii_case(key))
                })
            });
            let out = self.place(s, slot, req.name, false)?;
            ensure!(
                matches!(out, Output::Picture(..)),
                "unsupported ANM1 child graphic"
            );
            if req.flags == -1 {
                // 43cd60 / 430e00 add the parent's draw band and register
                // a separate object. 22 only removes attached children.
                let unit = if self.early_timeline {
                    20
                } else if self.elapsed_api {
                    40
                } else {
                    30
                };
                let band = if self.early_timeline {
                    i32::from(s.pj.contexts.level())
                } else {
                    req.group / unit
                };
                let group =
                    s.pj.picture_ops
                        .group(slot)
                        .unwrap_or(5)
                        .saturating_add(band * unit);
                s.pj.picture_ops.set_group(slot, group);
                s.pj.object_anim.detached.insert(slot, group);
            } else {
                let list = s.pj.object_anim.children.entry(req.parent).or_default();
                let link = Link {
                    slot,
                    flags: req.flags,
                    parent_xy: req.xy,
                    automatic,
                    canvas: self.screen_size,
                };
                if req.flags & 0x100 != 0 {
                    list.insert(0, link)
                } else {
                    list.push(link)
                }
                ensure!(s.pj.object_anim.tree_valid(), "invalid ANM1 child tree");
            }
            if self.elapsed_api {
                s.pj.object_anim
                    .visual
                    .entry(slot)
                    .or_default()
                    .add(&req.delta, 0xbf);
                s.pj.object_alpha(&mut s.scene, slot, req.alpha);
                if s.pj.object_anim.playing.contains_key(&slot) {
                    s.pj.object_anim.fresh = Some(slot);
                }
            }
            return Ok(Some(out));
        }
        Ok(None)
    }
}

#[cfg(test)]
#[path = "pj_object_anim_tests.rs"]
mod tests;
