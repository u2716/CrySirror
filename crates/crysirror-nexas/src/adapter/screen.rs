// SPDX-License-Identifier: MPL-2.0
use super::*;
use crate::spm::Sheet;
use crysirror_scene::animation::ScalarTween;
use crysirror_scene::layer::Easing;
use serde_json::Value;

// The visual and stand tables (0x424584 / 0x422f18) dispatch to the
// same raster operations. 0x509680 multiplies RGB, 0x5094d0 multiplies
// the complement, 0x509820 inverts the sampled pixel. The second program adds
// the plain mean (4), RGB products (9) and complement products (10), and a
// softened copy (0x100000) with a radius in the first two parameters.
#[derive(Clone, Default, serde::Serialize, serde::Deserialize)]
pub(super) struct Paint {
    mirror: [bool; 2],
    filter: Option<Value>,
}
impl Paint {
    pub fn parse(mode: i32, r: i32, g: i32, b: i32) -> Result<Self> {
        ensure!(
            mode & !0x13ffff == 0 && (mode & 0x100000 == 0 || [r, g] == [0; 2]),
            "unsupported NeXAS paint flags {mode} with radius {r},{g}"
        );
        let amount = (r.clamp(0, 100) * 256 / 100) as f32 / 256.;
        let rgb = [r, g, b].map(|x| f32::from(x as u8) / 255.);
        let screen = |c: [f32; 3]| Some(json!({"multiply":c.map(|x| 1. - x),"add":c}));
        let multiply = |c: [f32; 3]| Some(json!({"multiply":c}));
        let mean = [1. / 3.; 3];
        let filter = match mode & 0xffff {
            0 => None,
            1 => multiply([amount; 3]),
            2 => screen([amount; 3]),
            3 => multiply([1., 240. / 255., 200. / 255.]),
            4 => Some(json!({"mono":1.0,"luma_weights":mean})),
            5 => multiply([1., 0., 0.]),
            6 => multiply([0., 1., 0.]),
            7 => multiply([0., 0., 1.]),
            8 | 9 => multiply(rgb),
            10 => screen(rgb),
            11 => Some(json!({"invert":1.0})),
            kind => bail!("unsupported NeXAS paint mode {kind}"),
        };
        Ok(Self {
            mirror: [mode & 65536 != 0, mode & 131072 != 0],
            filter,
        })
    }
    pub fn apply(&self, layer: &mut Value, pivot: [i32; 2]) {
        if let Some(filter) = &self.filter {
            let tint = layer["filter"]["multiply"].clone();
            for (key, value) in filter.as_object().unwrap() {
                layer["filter"][key] = value.clone();
            }
            if let (Some(tint), Some(own)) = (tint.as_array(), filter["multiply"].as_array()) {
                let product =
                    |(a, b): (&Value, &Value)| a.as_f64().unwrap_or(1.) * b.as_f64().unwrap_or(1.);
                layer["filter"]["multiply"] = tint.iter().zip(own).map(product).collect();
            }
        }
        if self.mirror == [false; 2] {
            return;
        }
        if layer.get("transform").is_none() {
            layer["transform"] = json!({"pivot_x":pivot[0],"pivot_y":pivot[1]});
        }
        for (flip, key) in self.mirror.into_iter().zip(["scale_x", "scale_y"]) {
            if flip {
                layer["transform"][key] = json!(-layer["transform"][key].as_f64().unwrap_or(1.));
            }
        }
    }
}

pub(super) struct Atlas {
    pub sheet: Sheet,
    /// A sheet names the pages of all its frames. Trials leave out the pages that
    /// they do not show, and the program then draws nothing for them.
    pub textures: Vec<Option<(String, [u32; 2])>>,
}
impl Atlas {
    pub fn load(
        storage: &dyn crysirror_core::service::ClientStorage,
        meta: &dyn crysirror_core::service::ImageMetadata,
        assets: &Assets,
        pack: &str,
        name: &str,
        check: &dyn Fn() -> Result<()>,
    ) -> Result<Self> {
        let sheet = assets.sheet(storage, pack, name, check)?;
        let mut textures = Vec::new();
        let mut missing = None;
        for file in &sheet.files {
            check()?;
            textures.push(match assets.path(pack, &assets::decode(file)?) {
                Ok(path) => {
                    let size = meta.size(&path)?;
                    Some((path, size))
                }
                Err(err) => {
                    missing = Some(err);
                    None
                }
            });
        }
        if let Some(err) = missing
            && textures.iter().all(Option::is_none)
        {
            return Err(err);
        }
        Ok(Self { sheet, textures })
    }
}
#[derive(Default, serde::Serialize, serde::Deserialize)]
pub(super) struct Position {
    pub origin: [i32; 2],
    pub offset: [i32; 2],
    pub current: Option<[ScalarTween; 2]>,
    pub queue: std::collections::VecDeque<([i32; 2], u64, Easing)>,
    pub end: u64,
}
impl Position {
    pub fn target(&self, axis: usize) -> i32 {
        let delta = if let Some((x, _, _)) = self.queue.back() {
            x[axis]
        } else if let Some(t) = &self.current {
            t[axis].sample(self.end).round() as i32
        } else {
            self.offset[axis]
        };
        self.origin[axis].saturating_add(delta)
    }

    pub fn moving(&self) -> bool {
        self.current.is_some()
    }
    pub fn go(&mut self, now: u64, ms: u64, target: [i32; 2], queue: bool) -> Result<()> {
        self.move_to(now, ms, target, queue, Easing::Linear)
    }
    pub fn move_to(
        &mut self,
        now: u64,
        ms: u64,
        target: [i32; 2],
        queue: bool,
        easing: Easing,
    ) -> Result<()> {
        let offset = [
            target[0]
                .checked_sub(self.origin[0])
                .context("sprite x offset")?,
            target[1]
                .checked_sub(self.origin[1])
                .context("sprite y offset")?,
        ];
        if queue && self.moving() {
            ensure!(self.queue.len() < 4096, "NeXAS position queue overflow");
            self.queue.push_back((offset, ms, easing));
            return Ok(());
        }
        self.queue.clear();
        self.start(now, ms, offset, easing)
    }
    fn start(&mut self, now: u64, ms: u64, offset: [i32; 2], easing: Easing) -> Result<()> {
        if ms == 0 {
            self.offset = offset;
            self.current = None;
            return Ok(());
        }
        let tween =
            |i: usize| ScalarTween::new(self.offset[i] as f32, offset[i] as f32, now, ms, easing);
        self.current = Some([tween(0)?, tween(1)?]);
        self.end = now.saturating_add(ms);
        Ok(())
    }
    pub fn sample(&mut self, now: u64) -> Result<()> {
        loop {
            if let Some([x, y]) = &self.current {
                self.offset = [x.sample(now).round() as i32, y.sample(now).round() as i32];
                if !x.complete(now) {
                    break;
                }
                self.current = None;
            }
            let Some((p, ms, easing)) = self.queue.pop_front() else {
                break;
            };
            self.start(self.end, ms, p, easing)?;
        }
        Ok(())
    }
}
#[derive(serde::Serialize, serde::Deserialize)]
pub(super) struct Sprite {
    pub tracks: motion::Motion,
    pub pos: Position,
    pub parts: Vec<([i32; 4], Value)>,
    pub button: bool,
    pub opacity: u8,
    pub motion: Option<ScalarTween>,
    pub remove: bool,
}
impl Sprite {
    // Frame extents use the untransformed destination rectangles, not UVs.
    pub fn geometry(&self, axis: usize) -> (i32, i32) {
        let mut lo = i32::MAX;
        let mut hi = i32::MIN;
        for (r, _) in &self.parts {
            lo = lo.min(r[axis]);
            hi = hi.max(r[axis].saturating_add(r[axis + 2]));
        }
        if self.parts.is_empty() {
            (0, 0)
        } else {
            (
                lo.saturating_sub(self.pos.origin[axis]),
                hi.saturating_sub(lo),
            )
        }
    }
    pub fn query(&self, op: u16) -> i32 {
        let axis = usize::from(op % 2 != 0);
        match op {
            134 | 135 => self.pos.target(axis),
            136 | 137 => self.pos.origin[axis]
                .saturating_add(self.pos.offset[axis])
                .saturating_add(self.tracks.delta(axis)),
            138 | 139 => self.tracks.anchor[axis],
            140 | 141 => self.geometry(axis).1,
            _ => unreachable!(),
        }
    }

    pub fn new(atlas: &Atlas, frame: i32, x: i32, y: i32) -> Result<Self> {
        let mut parts = Vec::new();
        for part in atlas
            .sheet
            .frames
            .get(frame as usize)
            .context("bad NeXAS SPM frame")?
        {
            let Some((file, [w, h])) = &atlas.textures[part.texture] else {
                continue;
            };
            let [a, b, c, d] = part.source;
            ensure!(c <= *w && d <= *h, "SPM source outside texture");
            let [dx, dy, width, height] = part.rect;
            let rect = [
                x.checked_add(dx).context("SPM x")?,
                y.checked_add(dy).context("SPM y")?,
                width,
                height,
            ];
            let uv = [
                a as f32 / *w as f32,
                b as f32 / *h as f32,
                c as f32 / *w as f32,
                d as f32 / *h as f32,
            ];
            parts.push((rect,json!({"rect":rect,"uv":uv,"opacity":(255.*part.alpha).round() as u8,"paint":{"kind":"image","asset":file}})));
        }
        Ok(Self {
            parts,
            pos: Position {
                origin: [x, y],
                ..Default::default()
            },
            button: false,
            opacity: 0,
            motion: None,
            tracks: Default::default(),
            remove: false,
        })
    }
    /// Place in the draw order. The program adds the slot to a base number that
    /// the flags select (0x47fbc0, in later programs 0x4ef8c0). The stands have
    /// their place between the pictures without such a flag and the others.
    pub fn plane(&self) -> u8 {
        match self.tracks.flags {
            f if f & 0x80 != 0 => 4,
            f if f & 2 != 0 => 3,
            f if f & 0x40 != 0 => 2,
            f if f & 1 != 0 => 1,
            _ => 0,
        }
    }
    pub fn fade(&mut self, now: u64, ms: u64, to: i32) -> Result<()> {
        ensure!((0..=100).contains(&to), "unsupported sprite opacity");
        self.motion = Some(ScalarTween::new(
            self.opacity as f32,
            2.55 * to as f32,
            now,
            ms,
            Default::default(),
        )?);
        Ok(())
    }
}

#[derive(Default, serde::Serialize, serde::Deserialize)]
pub(super) struct Screen {
    pub effects: fields::Effects,
    pub sync_time: Option<i32>,
    pub preview: Option<String>,
    pub notice: Option<String>,
    pub event_title: Option<(String, [i32; 2])>,
    pub date: Option<[i32; 2]>,
    pub message_color: Option<[u8; 3]>,
    pub stage: stage::Stage,
    pub quake: Option<quake::Quake>,
    pub shake_offset: [i32; 2],
    pub visual: Option<String>,
    #[serde(skip)]
    pub movie: Option<(String, [u32; 2])>,
    pub paint: Paint,
    pub wave: [motion::Wave; 6],
    pub visual_blur: motion::Blur,
    pub blur: motion::Blur,
    pub brighten: bool,
    pub rotation: Position,
    pub visual_angle: Position,
    pub uniform: Position,
    pub offset: Position,
    pub grain: Position,
    pub rgb: [Position; 2],
    pub rgb_add: bool,
    pub camera: Position,
    pub tilt: Position,
    flip: Position,
    pub mosaic: Position,
    pub pan: Position,
    pub camera_pivot: [i32; 2],
    pub dialogue: Option<Dialogue>,
    pub dim: Option<ScalarTween>,
    pub visual_opacity: Option<u8>,
    pub sprites: BTreeMap<i32, Sprite>,
    pub focus: Option<i32>,
    pub choices: BTreeMap<i32, ([i32; 4], String)>,
    pub fade: Option<ScalarTween>,
    pub cover: u8,
    tint: Option<ScalarTween>,
    tint_white: bool,
    tint_alpha: f32,
    pub white: bool,
    #[serde(skip)]
    pub dissolve: Option<(u64, Value)>,
    pub zoom: Option<[ScalarTween; 2]>,
    scale: Option<[f32; 2]>,
    pivot: [i32; 2],
    rings: Option<(ScalarTween, f32)>,
    pub transition_end: Option<u64>,
    pointer: Option<[i32; 2]>,
    #[serde(skip)]
    pub previous: Vec<Value>,
}
impl Screen {
    pub fn reset(&mut self) {
        // Keep the published layer IDs until the next diff removes them.
        *self = Self {
            previous: std::mem::take(&mut self.previous),
            ..Self::default()
        };
    }
    // Wait subtype 1 checks the global colour track, independently of
    // the fade covering a transition. Mode 1 starts at 256, mode 2 at 0.
    pub fn tint(&mut self, op: u16, time: i32, level: i32, now: u64) -> Result<()> {
        self.rgb = Default::default();
        ensure!((0..=100).contains(&level), "invalid scene tint");
        if self.tint_white != (op == 242) {
            self.tint_alpha = 0.;
        }
        self.tint_white = op == 242;
        let amount = (level * 256 / 100) as f32 / 256.;
        let to = if self.tint_white { amount } else { 1. - amount };
        let easing = match time >> 16 {
            0 => Easing::Linear,
            1 => Easing::EaseIn,
            2 => Easing::EaseOut,
            other => bail!("unsupported tint curve {other}"),
        };
        self.tint = Some(ScalarTween::new(
            self.tint_alpha,
            to,
            now,
            duration(time),
            easing,
        )?);
        self.sample_tint(now);
        Ok(())
    }
    pub fn tint_rgb(&mut self, add: bool, time: i32, [r, g, b]: [i32; 3], now: u64) -> Result<()> {
        self.tint = None;
        self.tint_alpha = 0.;
        if self.rgb_add != add {
            self.rgb = Default::default();
        }
        self.rgb_add = add;
        for (track, target) in self.rgb.iter_mut().zip([[r, g], [b, 0]]) {
            track.go(now, duration(time), target, false)?;
        }
        Ok(())
    }
    fn sample_tint(&mut self, now: u64) {
        if let Some(t) = &self.tint {
            self.tint_alpha = t.sample(now);
            if t.complete(now) {
                self.tint = None;
            }
        }
    }
    pub fn tint_moving(&self) -> bool {
        self.tint.is_some() || self.rgb.iter().any(Position::moving)
    }
    pub fn scene_busy(&self, which: u16) -> bool {
        match which {
            267 => self.tint_moving(),
            268 => self.quake.as_ref().is_some_and(|q| !q.sustained()),
            269..=274 => self.wave[usize::from(which - 269)].moving(),
            275 => self.blur.busy(),
            276 => self.uniform.moving(),
            277 => self.offset.moving(),
            278 => self.camera.moving(),
            279 => self.rotation.moving(),
            280 => self.tilt.moving(),
            281 => self.mosaic.moving() || self.grain.moving(),
            282 => self.pan.moving(),
            283..=287 => self.effects.busy(which),
            _ => false,
        }
    }
    pub fn visual_busy(&self, which: u16) -> bool {
        match which {
            180 => (181..=184).any(|k| self.visual_busy(k)),
            181 => self.zoom.is_some(),
            182 => self.visual_blur.busy(),
            183 | 184 => self.dim.is_some(),
            _ => false,
        }
    }
    pub fn animating(&self) -> bool {
        self.effects.animating()
            || (267..=287).any(|which| self.scene_busy(which))
            || self.visual_angle.moving()
            || self.visual_blur.busy()
            || self.flip.moving()
            || self.wave.iter().any(motion::Wave::animating)
            || self.stage.moving()
            || self.zoom.is_some()
            || self.quake.is_some()
            || self.fade.is_some()
            || self.dim.is_some()
            || self.transition_end.is_some()
            || self.sprites.values().any(|sprite| {
                sprite.motion.is_some() || sprite.pos.moving() || sprite.tracks.animating()
            })
    }

    pub fn reset_zoom(&mut self) {
        self.visual_angle = Default::default();
        self.visual_blur = Default::default();
        self.brighten = false;
        self.scale = None;
        self.zoom = None;
        self.pivot = [0; 2];
    }
    // 0x450340 stores percentages as 8.8 fixed point, with -999999
    // selecting the centre independently on each axis.
    pub fn zoom_to(
        &mut self,
        now: u64,
        ms: u64,
        target: [i32; 2],
        pivot: [i32; 2],
        canvas: [u32; 2],
    ) -> Result<()> {
        ensure!(
            self.visual.is_some() && target.iter().all(|v| (1..=1600).contains(v)),
            "unsupported NeXAS visual scale"
        );
        let from = self.scale.unwrap_or([1.; 2]);
        let to = target.map(|v| ((v * 256) / 100) as f32 / 256.);
        self.pivot = std::array::from_fn(|i| {
            if pivot[i] == -999999 {
                canvas[i] as i32 / 2
            } else {
                pivot[i]
            }
        });
        if ms == 0 {
            self.zoom = None;
            self.scale = Some(to);
        } else {
            let tween = |i: usize| ScalarTween::new(from[i], to[i], now, ms, Default::default());
            self.zoom = Some([tween(0)?, tween(1)?]);
        }
        Ok(())
    }
    fn visual_rect(&self, [w, h]: [u32; 2]) -> [i32; 4] {
        let [x, y] = self.scale.unwrap_or([1.; 2]);
        [
            (self.pivot[0] as f32 * (1. - x)).round() as i32,
            (self.pivot[1] as f32 * (1. - y)).round() as i32,
            (w as f32 * x).round().max(1.) as i32,
            (h as f32 * y).round().max(1.) as i32,
        ]
    }

    pub fn animate(&mut self, now: u64, seed: &mut u32) -> Result<()> {
        if let Some((phase, current)) = &mut self.rings {
            *current = phase.sample(now);
            if phase.complete(now) {
                self.rings = None;
            }
        }
        self.sample_tint(now);
        for wave in &mut self.wave {
            wave.tick(now)?;
        }
        self.effects.tick(now);
        self.blur.tick(now)?;
        self.visual_blur.tick(now)?;
        for p in [
            &mut self.rotation,
            &mut self.uniform,
            &mut self.visual_angle,
            &mut self.offset,
            &mut self.grain,
        ] {
            p.sample(now)?;
        }
        for c in &mut self.rgb {
            c.sample(now)?;
        }
        self.tilt.sample(now)?;
        self.mosaic.sample(now)?;
        self.flip.sample(now)?;
        if !self.flip.moving() {
            self.flip.offset = [0; 2];
        }
        self.camera.sample(now)?;
        self.pan.sample(now)?;
        self.stage.animate(now, seed)?;
        for sp in self.sprites.values_mut() {
            sp.pos.sample(sp.tracks.clock(now))?;
            sp.tracks.position_busy = sp.pos.moving();
            sp.tracks.tick(now, seed)?;
        }
        if let Some([x, y]) = &self.zoom {
            self.scale = Some([x.sample(now), y.sample(now)]);
            if x.complete(now) {
                self.zoom = None;
            }
        }
        if let Some(q) = &mut self.quake {
            if let Some(offset) = q.sample(now, seed) {
                self.shake_offset = offset;
            } else {
                self.shake_offset = [0; 2];
                self.quake = None;
            }
        }
        if self.transition_end.is_some_and(|end| now >= end) {
            self.transition_end = None;
        }
        if let Some(tween) = &self.dim {
            self.visual_opacity = Some(tween.sample(now).round() as u8);
            if tween.complete(now) {
                self.dim = None;
            }
        }
        if let Some(fade) = &self.fade {
            self.cover = fade.sample(now).round() as u8;
            if fade.complete(now) {
                self.fade = None;
            }
        }
        self.sprites.retain(|_, s| {
            if let Some(m) = &s.motion {
                s.opacity = m.sample(now).round() as u8;
                if m.complete(now) {
                    s.motion = None;
                }
            }
            !(s.remove && !moving(s, 110))
        });
        Ok(())
    }
    // 0x4981fc and 0x49820c rotate the incoming or outgoing scene
    // by a quarter-turn while blending against the solid cover.
    pub fn flip(&mut self, now: u64, ms: u64, mode: i32, incoming: bool) -> Result<()> {
        ensure!((0..4).contains(&mode), "invalid scene flip");
        let mut angle = [0, 0];
        angle[mode as usize % 2] = if mode < 2 { -90 } else { 90 };
        self.transition(if incoming { 186 } else { 187 }, now, ms)?;
        self.flip.offset = if incoming { angle } else { [0; 2] };
        self.flip.go(
            now,
            ms,
            if incoming { [0; 2] } else { angle.map(|a| -a) },
            false,
        )
    }
    pub fn transition(&mut self, selector: u16, now: u64, ms: u64) -> Result<()> {
        self.flip = Position::default();
        self.transition_end = None;
        self.dissolve = None;
        self.rings = None;
        self.white = matches!(selector, 188 | 189);
        let (from, to) = if selector % 2 == 0 {
            (255., 0.)
        } else {
            (0., 255.)
        };
        self.cover = from as u8;
        self.fade = Some(ScalarTween::new(from, to, now, ms, Default::default())?);
        Ok(())
    }
    pub fn gallery(&mut self, op: u16, page: usize, assets: &Assets) -> Result<()> {
        let entries = &assets.galleries[usize::from(op - 5)];
        let mut opts = BTreeMap::new();
        let start = page * 10;
        for (i, row) in entries.iter().enumerate().skip(start).take(10) {
            let Some(&id) = row.first().filter(|v| **v >= 0) else {
                continue;
            };
            let title = match op {
                6 => assets.music_titles.get(id as usize),
                8 => assets.titles.get(id as usize),
                _ => None,
            };
            let kind = ["CG", "Music", "Replay", "Event", "Scene"][usize::from(op - 5)];
            opts.insert(
                i as i32,
                title
                    .cloned()
                    .unwrap_or_else(|| format!("{kind} {:03}", i + 1)),
            );
        }
        if start > 0 {
            opts.insert(10000, "Previous".into());
        }
        if start + 10 < entries.len() {
            opts.insert(10001, "Next".into());
        }
        opts.insert(10002, "Back".into());
        self.options(opts, start as i32, assets.canvas)
    }
    pub fn options(
        &mut self,
        options: BTreeMap<i32, String>,
        initial: i32,
        [w, h]: [u32; 2],
    ) -> Result<()> {
        ensure!(
            !options.is_empty() && options.len() <= 16,
            "invalid NeXAS choices"
        );
        let count = options.len() as u32;
        let pitch = (h / (count + 1)).min(48);
        ensure!(pitch >= 8 && w > 48, "choice panel outside canvas");
        let top = (h - pitch * count) / 2;
        self.choices = options
            .into_iter()
            .enumerate()
            .map(|(row, (id, label))| {
                let rect = [
                    (w / 8) as i32,
                    (top + row as u32 * pitch) as i32,
                    (w - w / 4) as i32,
                    pitch as i32 - 3,
                ];
                (id, (rect, label))
            })
            .collect();
        self.focus = Some(initial);
        self.choose(InputFrame::default(), false);
        Ok(())
    }
    pub fn choose(&mut self, input: InputFrame, cancel: bool) -> Option<i32> {
        let list: Vec<_> = if self.choices.is_empty() {
            self.sprites
                .iter()
                .filter(|(_, s)| s.button && !s.remove)
                .map(|(id, _)| *id)
                .collect()
        } else {
            self.choices.keys().copied().collect()
        };
        if list.is_empty() {
            return None;
        }
        let pressed = |mask| input.buttons_pressed & mask != 0;
        if cancel && pressed(buttons::ESCAPE | buttons::MOUSE_RIGHT) {
            return Some(-1);
        }
        let pos = self
            .focus
            .and_then(|f| list.iter().position(|i| *i == f))
            .unwrap_or(0);
        let next = if pressed(buttons::UP | buttons::LEFT) {
            (pos + list.len() - 1) % list.len()
        } else if pressed(buttons::DOWN | buttons::RIGHT) {
            (pos + 1) % list.len()
        } else {
            pos
        };
        self.focus = Some(list[next]);
        let point = [input.pointer_x, input.pointer_y];
        if self.pointer != Some(point) || pressed(buttons::MOUSE_LEFT) {
            self.pointer = Some(point);
            let hit = list.iter().rev().copied().find(|id| {
                if let Some(([x, y, w, h], _)) = self.choices.get(id) {
                    return (0..*w).contains(&point[0].saturating_sub(*x))
                        && (0..*h).contains(&point[1].saturating_sub(*y));
                }
                let [dx, dy] = self.sprites[id].pos.offset;
                self.sprites[id].parts.iter().any(|([x, y, w, h], _)| {
                    (0..*w).contains(&input.pointer_x.saturating_sub(x.saturating_add(dx)))
                        && (0..*h).contains(&input.pointer_y.saturating_sub(y.saturating_add(dy)))
                })
            });
            if let Some(id) = hit {
                self.focus = Some(id);
            }
            if pressed(buttons::MOUSE_LEFT) {
                return hit;
            }
        }
        self.focus
            .filter(|_| pressed(buttons::ENTER | buttons::SPACE))
    }
    fn draw(&mut self, order: &[(u8, i32)], next: &mut Vec<Value>) -> Result<()> {
        for &(_, id) in order {
            let Some(sprite) = self.sprites.get_mut(&id) else {
                continue;
            };
            let start = next.len();
            for (rect, base) in &sprite.parts {
                let [x, y, w, h] = *rect;
                let mut layer = base.clone();
                let [dx, dy] = sprite.pos.offset;
                if [dx, dy] != [0, 0] {
                    layer["rect"] = json!([x.saturating_add(dx), y.saturating_add(dy), w, h]);
                }
                layer["opacity"] = json!(
                    (base["opacity"].as_u64().unwrap_or(255) * u64::from(sprite.opacity) + 127)
                        / 255
                );
                sprite.tracks.apply(
                    &mut layer,
                    [
                        x.saturating_sub(sprite.pos.origin[0]),
                        y.saturating_sub(sprite.pos.origin[1]),
                    ],
                    [w, h],
                );
                if self.choices.is_empty() && sprite.button && self.focus == Some(id) {
                    layer["filter"] = json!({"bright":0.25});
                }
                picture::emit(sprite, layer, self.sync_time, [w as u32, h as u32], next)?;
            }
            sprite.tracks.history(next, start);
        }
        Ok(())
    }
    pub fn publish(
        &mut self,
        host: &mut dyn HostServices,
        client: ClientId,
        [w, h]: [u32; 2],
    ) -> Result<()> {
        let mut next = Vec::new();
        let backdrop = || json!({"rect":[0,0,w,h],"paint":{"kind":"backdrop"}});
        if let Some(path) = &self.visual {
            next.push(
                json!({"rect":self.visual_rect([w,h]),"paint":{"kind":"image","asset":path}}),
            );
        }
        if let Some(layer) = next.last_mut() {
            let [_, _, width, height] = self.visual_rect([w, h]);
            self.paint.apply(layer, [width / 2, height / 2]);
            self.visual_blur.apply(layer, [width, height]);
            if self.visual_angle.offset[0] != 0 {
                layer["transform"]["rotate"] =
                    json!((self.visual_angle.offset[0] as f32).to_radians());
                layer["transform"]["pivot_x"] = json!(self.pivot[0]);
                layer["transform"]["pivot_y"] = json!(self.pivot[1]);
            }
        }
        if let (Some(layer), Some(alpha)) = (next.last_mut(), self.visual_opacity) {
            if self.brighten {
                layer["filter"]["bright"] = json!(alpha as f32 / 255.);
            } else {
                layer["opacity"] = json!(alpha);
            }
        }
        if let Some((_, time)) = &self.rings
            && !next.is_empty()
        {
            let program = crysirror_scene::layer::filters::Displacement::Rings(*time)
                .layer_program([w as f32, h as f32]);
            let mut rings = backdrop();
            rings["filter"]["program"] = json!(program);
            next.push(rings);
        }
        let mut order: Vec<_> = self
            .sprites
            .iter()
            .map(|(&id, sp)| (sp.plane(), id))
            .collect();
        order.sort_unstable();
        let (behind, front) = order.split_at(order.partition_point(|&(plane, _)| plane == 0));
        self.draw(behind, &mut next)?;
        self.stage.publish(&mut next);
        self.effects.emit(&mut next);
        self.draw(front, &mut next)?;
        if [&self.uniform, &self.pan, &self.camera, &self.offset]
            .iter()
            .any(|p| p.offset != [0; 2])
        {
            for layer in &mut next {
                for axis in 0..2 {
                    let scale = (1.0 + f64::from(self.camera.offset[axis]) / 100.)
                        * (1. + f64::from(self.uniform.offset[0]) / 100.);
                    let pivot = f64::from(self.camera_pivot[axis]);
                    let pos = layer["rect"][axis]
                        .as_f64()
                        .context("missing camera position")?;
                    let size = layer["rect"][axis + 2]
                        .as_f64()
                        .context("missing camera size")?;
                    layer["rect"][axis] = json!(
                        (((pos - pivot) * scale + pivot).round() as i32)
                            .saturating_add(self.pan.offset[axis])
                            .saturating_add(self.offset.offset[axis])
                    );
                    layer["rect"][axis + 2] = json!((size * scale).round().max(1.) as i32);
                }
            }
        }
        for layer in &mut next {
            let angle = self.rotation.offset[0].saturating_add(self.grain.offset[0]);
            if angle != 0 {
                for (axis, key) in ["pivot_x", "pivot_y"].into_iter().enumerate() {
                    layer["transform"][key] = json!(
                        [w, h][axis] as f64 / 2. - layer["rect"][axis].as_f64().unwrap_or(0.)
                    );
                }
                layer["transform"]["rotate"] = json!(
                    layer["transform"]["rotate"].as_f64().unwrap_or(0.)
                        + (angle as f64).to_radians()
                );
            }
        }
        let tilt = [0, 1].map(|i| self.tilt.offset[i].saturating_add(self.flip.offset[i]));
        if tilt != [0; 2] {
            for layer in &mut next {
                for (axis, pivot, angle) in [(0, "pivot_x", "rotate_x"), (1, "pivot_y", "rotate_y")]
                {
                    let center = [w, h][axis] as f64 / 2.;
                    let origin = layer["rect"][axis]
                        .as_f64()
                        .context("missing layer origin")?;
                    layer["transform"][pivot] = json!(center - origin);
                    let own = layer["transform"][angle].as_f64().unwrap_or(0.);
                    layer["transform"][angle] = json!(own + (tilt[axis] as f64).to_radians());
                }
            }
        }
        if self.shake_offset != [0; 2] {
            for layer in &mut next {
                for (i, offset) in self.shake_offset.iter().enumerate() {
                    let pos = layer["rect"][i]
                        .as_i64()
                        .context("missing layer position")?;
                    layer["rect"][i] = json!(pos + i64::from(*offset));
                }
            }
        }
        // A scene pass samples the already composed frame. Keep it below
        // dialogue and choices, and separate from object-level filters.
        let size = [w as i32, h as i32];
        for wave in self.wave.iter().filter(|wave| wave.visible()) {
            let mut pass = backdrop();
            wave.apply(&mut pass, size);
            next.push(pass);
        }
        let mut pass = backdrop();
        self.blur.apply(&mut pass, size);
        let [r, g] = self.rgb[0].offset;
        let b = self.rgb[1].offset[0];
        if [r, g, b] != [0; 3] {
            let rgb = [r, g, b].map(|v| (v as f32 / 255.).clamp(-1., 1.));
            if self.rgb_add {
                pass["filter"]["add"] = json!(rgb);
            } else {
                pass["filter"]["multiply"] = json!(rgb.map(|v| (1. - v).clamp(0., 1.)));
            }
        }
        if self.grain.offset[1] != 0 {
            pass["filter"]["mono"] = json!((self.grain.offset[1] as f32 / 100.).clamp(0., 1.));
        }
        if pass.get("filter").is_some() {
            next.push(pass);
        }
        let divisor = 256i32.saturating_sub(self.mosaic.offset[0]);
        for pixel_size in [256. / divisor.max(1) as f32, self.effects.pixel_size()] {
            if pixel_size > 1. {
                let mut pass = backdrop();
                pass["filter"]["distortion"] =
                    json!(crysirror_scene::layer::Distortion::Quantized {
                        steps: [w, h].map(|n| (n as f32 / pixel_size).floor().max(1.)),
                        phase: [0.; 2],
                    });
                next.push(pass);
            }
        }
        if self.tint_alpha > 0. {
            let c = if self.tint_white { 255 } else { 0 };
            next.push(json!({"rect":[0,0,w,h],"paint":{"kind":"solid","color":[c,c,c,255]},"opacity":(self.tint_alpha*255.).round() as u8}));
        }
        if self.cover != 0 {
            let c = if self.white { 255 } else { 0 };
            next.push(json!({"rect":[0,0,w,h],"paint":{"kind":"solid","color":[c,c,c,255]},"opacity":self.cover}));
        }
        self.effects.matte(&mut next, [w, h]);
        if let Some(dialogue) = &self.dialogue {
            dialogue.layers(&mut next, w, h, self.message_color.unwrap_or([255; 3]));
        }
        if let Some((name, [x, y])) = &self.event_title {
            next.push(json!({"rect":[x,y,w,42],"paint":{"kind":"text","text":name,"font":"default","size":26,"color":[255,255,255,255]}}));
        }
        if let Some(path) = &self.preview {
            next.push(json!({"rect":[0,0,w,h],"paint":{"kind":"image","asset":path}}));
        }
        for (i, text) in [
            self.date.map(|[m, d]| format!("{m:02}/{d:02}")),
            self.notice.clone(),
        ]
        .into_iter()
        .enumerate()
        {
            if let Some(text) = text {
                let y = 12 + i as u32 * 40;
                next.push(json!({"rect":[16,y,w.saturating_sub(32),36],"paint":{"kind":"text","font":"default","size":22,"color":[255,255,255,255],"text":text}}));
            }
        }
        for (id, ([x, y, width, height], label)) in &self.choices {
            let color = if self.focus == Some(*id) {
                [54, 92, 149, 245]
            } else {
                [12, 18, 35, 225]
            };
            next.push(json!({"rect":[x,y,width,height],"paint":{"kind":"solid","color":color}}));
            let size = (height - 4).clamp(1, 23);
            next.push(json!({"rect":[x+12,y+(height-size)/2,width-24,size+2],"paint":{"kind":"text","font":"default","size":size,"text":label,"color":[255,255,255,255]}}));
        }
        if let Some((asset, [mw, mh])) = &self.movie {
            ensure!(*mw != 0 && *mh != 0, "invalid NeXAS movie dimensions");
            let scale = (f64::from(w) / f64::from(*mw)).min(f64::from(h) / f64::from(*mh));
            let width = (f64::from(*mw) * scale).round() as u32;
            let height = (f64::from(*mh) * scale).round() as u32;
            next.push(json!({"rect":[0,0,w,h],"paint":{"kind":"solid","color":[0,0,0,255]}}));
            next.push(json!({"rect":[(w-width)/2,(h-height)/2,width,height],"paint":{"kind":"image","asset":asset}}));
        }
        let mut ops = Vec::new();
        for (i, layer) in next.iter_mut().enumerate() {
            layer["id"] = json!(40000 + i);
            layer["order"] = json!([i, 0]);
            if self.previous.get(i) != Some(layer) {
                ops.push(json!({"op":"put","layer":layer}));
            }
        }
        for i in next.len()..self.previous.len() {
            ops.push(json!({"op":"remove","id":40000+i}));
        }
        if let Some((ms, effect)) = self.dissolve.take()
            && ms > 0
        {
            ops.push(json!({"op":"transition","transition":{"effect":effect,"duration_ms":ms}}));
        }
        if !ops.is_empty() {
            host.submit_engine(client, 1, &serde_json::to_vec(&json!({"layers":ops}))?)?;
            self.previous = next;
        }
        Ok(())
    }
}

/// Marks that only pace the letter animation: digits after the letter, and the
/// text behind the letter.
fn pacing(body: &str) -> Option<(usize, &str)> {
    let mut rest = body.strip_prefix('@')?.chars();
    let digits = match rest.next()? {
        't' | 'w' => 4,
        'o' => 3,
        'f' | 'i' | 'm' => 2,
        'a' | 'c' | 'd' | 'e' | 'l' | 'p' | '+' | '-' => 0,
        _ => return None,
    };
    Some((digits, rest.as_str()))
}
#[derive(serde::Serialize, serde::Deserialize)]
pub(super) struct Dialogue {
    speaker: String,
    pub face: Option<String>,
    lines: Vec<(String, u32)>,
}
impl Dialogue {
    pub fn new(speaker: String) -> Self {
        Self {
            speaker,
            face: None,
            lines: vec![(String::new(), 23)],
        }
    }
    pub fn append(
        &mut self,
        mut body: &str,
        resolve: impl Fn(&str) -> Result<String>,
    ) -> Result<()> {
        while !body.is_empty() {
            let (line, size) = self.lines.last_mut().unwrap();
            if let Some(rest) = body.strip_prefix("@h").or_else(|| body.strip_prefix("@H")) {
                let end = rest
                    .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
                    .unwrap_or(rest.len());
                let id = &rest[..end];
                ensure!(!id.is_empty() && id.len() <= 128, "invalid NeXAS portrait");
                self.face = Some(resolve(&format!("F_{id}.png"))?);
                body = &rest[end..];
            } else if let Some(rest) = body.strip_prefix("@s") {
                let (dims, rest) = rest.split_at_checked(4).context("short NeXAS text size")?;
                ensure!(
                    dims.as_bytes().iter().all(u8::is_ascii_digit),
                    "invalid NeXAS text size"
                );
                let height = dims[2..].parse::<u32>()?;
                ensure!(height > 0, "zero NeXAS text height");
                // The plain layout has a single font size per line.
                *size = height;
                body = rest;
            } else if let Some(rest) = body.strip_prefix("@k") {
                // The selector already holds the line until confirmation.
                ensure!(rest.is_empty(), "unsupported inline NeXAS key wait");
                body = rest;
            } else if let Some(rest) = body.strip_prefix("@r") {
                // Base text and reading, each closed by its own mark.
                let (base, rest) = rest.split_once('@').context("open NeXAS reading")?;
                let (_, rest) = rest.split_once('@').context("open NeXAS reading")?;
                ensure!(line.len() + base.len() < 65536, "NeXAS line too long");
                line.push_str(base);
                body = rest;
            } else if let Some(rest) = body.strip_prefix("@@") {
                line.push('@');
                body = rest;
            } else if let Some((digits, rest)) = pacing(body) {
                // Speed, pauses and advance marks of the letter animation:
                // the whole line appears at once here.
                let (value, rest) = rest.split_at_checked(digits).context("short NeXAS mark")?;
                ensure!(
                    value.bytes().all(|n| n.is_ascii_digit()),
                    "invalid NeXAS text mark"
                );
                body = rest;
            } else if let Some(rest) = body.strip_prefix('\n') {
                let height = *size;
                ensure!(self.lines.len() < 128, "too many NeXAS message lines");
                self.lines.push((String::new(), height));
                body = rest;
            } else {
                let c = body.chars().next().unwrap();
                ensure!(line.len() < 65536, "NeXAS line too long");
                line.push(c);
                body = &body[c.len_utf8()..];
            }
        }
        Ok(())
    }
    fn layers(&self, next: &mut Vec<Value>, w: u32, h: u32, [r, g, b]: [u8; 3]) {
        let y = h.saturating_sub(170);
        let text = |value: &str, size: u32| json!({"kind":"text","font":"default","size":size,"color":[r,g,b,255],"text":value});
        next.push(json!({"rect":[16,y,w.saturating_sub(32),152],"paint":{"kind":"solid","color":[12,18,35,216]}}));
        let x = if let Some(face) = &self.face {
            next.push(json!({"rect":[24,y+6,140,140],"paint":{"kind":"image","asset":face}}));
            176
        } else {
            38
        };
        let width = w.saturating_sub(x + 38);
        next.push(json!({"rect":[x,y+10,width,34],"paint":text(&self.speaker,22)}));
        let mut row = y + 46;
        for (line, size) in &self.lines {
            if row >= y + 152 {
                break;
            }
            if !line.is_empty() {
                next.push(json!({"rect":[x,row,width,y+152-row],"paint":text(line,*size)}));
            }
            row += size + 6;
        }
    }
}

#[test]
fn continuation_keeps_speaker_and_resolves_face() -> Result<()> {
    let mut line = Dialogue::new("Speaker".into());
    line.append("First@k", |_| unreachable!())?;
    line.append("@hS01_TEST_00_N\n@s5050Second", |name| Ok(name.into()))?;
    assert_eq!(line.speaker, "Speaker");
    assert_eq!(line.face.as_deref(), Some("F_S01_TEST_00_N.png"));
    assert_eq!(
        line.lines,
        vec![("First".into(), 23), ("Second".into(), 50)]
    );
    assert!(line.append("@h../", |_| unreachable!()).is_err());
    Ok(())
}

#[test]
fn pacing_marks_and_readings_leave_the_base_text() -> Result<()> {
    let mut line = Dialogue::new(String::new());
    line.append("@a@t0150A@w0500\n@m32@rB@C@ @@D@e@k", |_| unreachable!())?;
    assert_eq!(line.lines, vec![("A".into(), 23), ("B @D".into(), 23)]);
    assert!(line.append("@t01x0", |_| unreachable!()).is_err());
    assert!(line.append("@w05", |_| unreachable!()).is_err());
    Ok(())
}

#[test]
fn zoom_holds_the_pivot_and_resets_for_a_new_visual() -> Result<()> {
    let mut screen = Screen::default();
    screen.visual = Some("test.png".into());
    let canvas = [800, 600];
    screen.zoom_to(0, 100, [400, 400], [-999999, 300], canvas)?;
    assert!(screen.animating());
    let mut seed = 1;
    screen.animate(50, &mut seed)?;
    assert_eq!(screen.visual_rect(canvas), [-600, -450, 2000, 1500]);
    screen.animate(100, &mut seed)?;
    assert!(!screen.animating());
    assert!(screen.zoom.is_none());
    assert_eq!(screen.visual_rect(canvas), [-1200, -900, 3200, 2400]);
    screen.reset_zoom();
    assert_eq!(screen.visual_rect(canvas), [0, 0, 800, 600]);
    Ok(())
}

#[test]
fn queued_motion_uses_absolute_targets_and_retains_overshoot() -> Result<()> {
    let mut pos = Position {
        origin: [100, 75],
        ..Default::default()
    };
    pos.go(0, 100, [150, 75], false)?;
    pos.go(50, 100, [100, 25], true)?;
    pos.sample(150)?;
    assert_eq!(pos.offset, [25, -25]);
    pos.sample(250)?;
    assert_eq!(pos.offset, [0, -50]);
    assert!(!pos.moving());
    Ok(())
}

impl Screen {
    pub fn rings(
        &mut self,
        op: u16,
        now: u64,
        ms: u64,
        amplitude: i32,
        frequency: i32,
    ) -> Result<()> {
        ensure!(
            (0..=32).contains(&amplitude) && (0..=32).contains(&frequency),
            "NeXAS ripple range"
        );
        // 0x498ad0 uses polar displacement. The shared rings program
        // approximates its two shift counts with a normalized phase.
        self.white = matches!(op, 237 | 238);
        let incoming = matches!(op, 235 | 237);
        let (from, to) = if incoming { (255., 0.) } else { (0., 255.) };
        self.cover = from as u8;
        self.fade = Some(ScalarTween::new(from, to, now, ms, Default::default())?);
        if op == 239 {
            self.cover = 0;
            self.fade = None;
            self.dissolve = Some((ms, json!({"kind":"crossfade"})));
            self.transition_end = Some(now.saturating_add(ms));
        }
        let extent = ((frequency as f32 / 5.) * (amplitude.max(1) as f32 / 4.)).clamp(0.2, 2.);
        self.rings = Some((
            ScalarTween::new(0., extent, now, ms, Default::default())?,
            0.,
        ));
        Ok(())
    }
    pub fn scene_change(&mut self, op: u16, mode: i32, now: u64, ms: u64) -> Result<()> {
        // 0x431ce0..0x432100 instantiate the same blend families with
        // identity or explicit scale. 0x496690 quantizes a 65-step mosaic.
        let kind = match op {
            193..=198 => op - 7,
            200..=205 => op - 14,
            199 | 206 => 192,
            _ => op,
        };
        if (186..=189).contains(&kind) {
            return self.transition(kind, now, ms);
        }
        let effect = match kind {
            190..=192 => json!({"kind":"crossfade"}),
            207..=213 => json!({"kind":"mosaic","size":65}),
            // Sign table at 0x4977c8. A shared slide moves both images.
            // Diagonal paths use their horizontal component.
            214..=223 => {
                let mut direction = match mode {
                    0 => None,
                    1 | 2 | 8 => Some(2),
                    3 => Some(0),
                    4..=6 => Some(3),
                    7 => Some(1),
                    _ => bail!("invalid NeXAS slide direction {mode}"),
                };
                if matches!(kind, 214 | 216 | 218 | 221) {
                    direction = direction.map(|d| d ^ 1);
                }
                match direction {
                    Some(direction) => json!({"kind":"slide","direction":direction}),
                    None => json!({"kind":"crossfade"}),
                }
            }
            _ => bail!("unsupported NeXAS scene change {kind}"),
        };
        // The native outgoing selectors retain a solid cover until reveal.
        self.white = matches!(kind, 210 | 217);
        self.cover = if matches!(kind, 191 | 208 | 210 | 215 | 217 | 219 | 222) {
            255
        } else {
            0
        };
        self.fade = None;
        self.dissolve = Some((ms, effect));
        self.transition_end = Some(now.saturating_add(ms));
        Ok(())
    }
}

#[test]
fn choices_return_native_slots() -> Result<()> {
    let mut screen = Screen::default();
    screen.options(
        BTreeMap::from([(2, "A".into()), (6, "B".into())]),
        2,
        [800, 600],
    )?;
    let press = |buttons_pressed| InputFrame {
        buttons_pressed,
        ..Default::default()
    };
    assert_eq!(screen.choose(press(buttons::UP), false), None);
    assert_eq!(screen.choose(press(buttons::ENTER), false), Some(6));
    assert_eq!(screen.choose(press(buttons::MOUSE_LEFT), false), None);
    let [pointer_x, pointer_y, ..] = screen.choices[&2].0;
    assert_eq!(
        screen.choose(
            InputFrame {
                pointer_x,
                pointer_y,
                ..press(buttons::MOUSE_LEFT)
            },
            false
        ),
        Some(2)
    );
    Ok(())
}

#[test]
fn paint_combines_reflection_with_existing_transform() -> Result<()> {
    let mut layer = json!({"transform":{"scale_x":2.,"pivot_x":3}});
    Paint::parse(0x10001, 50, 100, 100)?.apply(&mut layer, [50, 50]);
    assert_eq!(layer["transform"]["scale_x"], -2.);
    assert_eq!(layer["transform"]["pivot_x"], 3);
    assert_eq!(layer["filter"]["multiply"], json!([0.5, 0.5, 0.5]));
    assert!(Paint::parse(0x40000, 0, 0, 0).is_err());
    // A softened copy without a radius is the picture itself.
    assert!(Paint::parse(0x100000, 0, 0, 100)?.filter.is_none());
    assert!(Paint::parse(0x100000, 4, 4, 100).is_err());
    Ok(())
}

#[test]
fn colour_products_and_complements() -> Result<()> {
    let mut layer = json!({"filter":{"multiply":[0.5,1.,1.]}});
    Paint::parse(9, 0, 255, 255)?.apply(&mut layer, [0; 2]);
    assert_eq!(layer["filter"]["multiply"], json!([0., 1., 1.]));
    let mut layer = json!({});
    Paint::parse(10, 255, 0, 0)?.apply(&mut layer, [0; 2]);
    assert_eq!(layer["filter"]["multiply"], json!([0., 1., 1.]));
    assert_eq!(layer["filter"]["add"], json!([1., 0., 0.]));
    let mut layer = json!({});
    Paint::parse(4, 100, 100, 100)?.apply(&mut layer, [0; 2]);
    assert_eq!(layer["filter"]["mono"], 1.);
    Ok(())
}

#[test]
fn scene_tint_wait_is_separate_from_transition() -> Result<()> {
    let mut screen = Screen::default();
    screen.tint(242, 0, 60, 0)?;
    assert!(!screen.tint_moving());
    assert_eq!(screen.tint_alpha, 153. / 256.);
    screen.tint(242, 200, 0, 0)?;
    screen.transition(187, 0, 100)?;
    screen.animate(200, &mut 0)?;
    assert!(screen.tint_moving() && screen.fade.is_none());
    screen.animate(2000, &mut 0)?;
    assert!(!screen.tint_moving());
    assert_eq!(screen.tint_alpha, 0.);
    Ok(())
}

#[test]
fn flip_releases_its_axis_when_covered() -> Result<()> {
    let mut screen = Screen::default();
    screen.flip(0, 100, 2, false)?;
    screen.animate(50, &mut 0)?;
    assert_eq!(screen.flip.offset, [-45, 0]);
    screen.animate(100, &mut 0)?;
    assert_eq!(screen.flip.offset, [0, 0]);
    assert_eq!(screen.cover, 255);
    screen.flip(100, 100, 0, true)?;
    screen.animate(200, &mut 0)?;
    assert_eq!(screen.cover, 0);
    Ok(())
}

#[test]
fn rgb_retargets_without_covering_the_scene() -> Result<()> {
    let mut screen = Screen::default();
    screen.tint(241, 0, 0, 0)?;
    screen.tint_rgb(false, 0, [32, 64, 96], 0)?;
    assert_eq!(screen.tint_alpha, 0.);
    screen.tint_rgb(false, 100, [64, 128, 192], 0)?;
    for track in &mut screen.rgb {
        track.sample(500)?;
    }
    assert_eq!(screen.rgb[0].offset, [48, 96]);
    assert_eq!(screen.rgb[1].offset, [144, 0]);
    assert!(screen.scene_busy(267));
    Ok(())
}

#[test]
fn parts_on_a_page_that_is_not_there_draw_nothing() -> Result<()> {
    // One frame with one part on the only page.
    let mut data = b"SPM VER-2.00\0".to_vec();
    for word in [
        1i32, 1, 50, 20, -25, -10, 25, 10, 0, 0, 0, 0, 0, -25, -10, 25, 10, 50, 20, 8, 4, 58, 24,
        0, 128, 0, 1,
    ] {
        data.extend(word.to_le_bytes());
    }
    data.extend(b"tile.png\0");
    let sheet = crate::spm::parse(&data)?;
    let page = |there: bool| there.then(|| ("tile.png".to_owned(), [64, 32]));
    let mut atlas = Atlas {
        sheet,
        textures: vec![page(false)],
    };
    assert!(Sprite::new(&atlas, 0, 5, 5)?.parts.is_empty());
    atlas.textures = vec![page(true)];
    let parts = Sprite::new(&atlas, 0, 5, 5)?.parts;
    assert_eq!(parts.len(), 1);
    assert_eq!(parts[0].0, [-20, -5, 50, 20]);
    Ok(())
}

#[test]
fn flags_put_pictures_behind_or_before_the_stands() -> Result<()> {
    let mut screen = Screen::default();
    // Slots 0 to 4: background, topmost, front, both upper flags, plain again.
    for (id, flags) in [4, 0x80, 1 | 4, 2 | 0x40, 0].into_iter().enumerate() {
        let layer = json!({"slot": id, "rect": [0, 0, 8, 8], "paint": {"kind": "solid"}});
        let sprite = Sprite::plain([0, 0, 8, 8], layer, flags);
        screen.sprites.insert(id as i32, sprite);
    }
    let planes = screen.sprites.values().map(Sprite::plane);
    assert_eq!(planes.collect::<Vec<_>>(), [0, 4, 1, 3, 0]);
    let mut layers = Vec::new();
    screen.draw(&[(1, 2), (3, 3), (4, 1)], &mut layers)?;
    let slots: Vec<_> = layers.iter().filter_map(|l| l["slot"].as_i64()).collect();
    assert_eq!(slots, [2, 3, 1]);
    Ok(())
}
