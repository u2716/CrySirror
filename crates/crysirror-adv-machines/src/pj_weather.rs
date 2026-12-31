// SPDX-License-Identifier: MPL-2.0
//! SF0001 0402: transient and persistent controllers, screen planes and emitters.
//! Only projected draw commands are published. Never bake an offset into a sprite.
use super::*;
use crate::{
    pajamas::value,
    player::State,
    scene::{Layers, Scene},
};
use anyhow::bail;
use serde_json::json;

#[path = "pj_weather_particles.rs"]
mod particles;
#[path = "pj_weather_rain.rs"]
mod rain;

const FIRST_FILTER: u32 = 811000;
const FLASH: u32 = 812100;
const DEFAULT: u32 = 0x40000001;

#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct Weather {
    pub enabled: bool,
    shake: Option<Shake>,
    held: Option<Shake>,
    flash: Option<Flash>,
    filters: Vec<Filter>,
    snow: Option<particles::Snow>,
    rain: Option<rain::Rain>,
    petals: Option<particles::Petals>,
}

impl Default for Weather {
    fn default() -> Self {
        Self {
            // tsadv 44F809 sets bit 28 on a fresh profile.
            enabled: true,
            shake: None,
            held: None,
            flash: None,
            filters: Vec::new(),
            snow: None,
            rain: None,
            petals: None,
        }
    }
}

#[derive(Clone, Serialize, Deserialize)]
struct Shake {
    direction: u32,
    amplitude: i32,
    decay: u32,
    elapsed: u32,
    span: Option<u32>,
    targets: Vec<(u32, [i32; 2])>,
    // 432C30 links additional pictures to a controller. They share the
    // leader's delta and never consume a random angle of their own.
    #[serde(default)]
    links: Vec<(u32, usize)>,
    #[serde(default)]
    wide: bool,
}

fn rand(seed: &mut u32) -> u32 {
    *seed = seed.wrapping_mul(214013).wrapping_add(2531011);
    (*seed >> 16) & 32767
}

// LYRSADV 403870, tables 403990 / 4039C0. Gaps take the false
// branch even if both input group numbers are equal.
fn shake_bucket(group: i32) -> Option<i32> {
    Some(match group {
        1..=3 => 1,
        4 | 28 | 32 => group,
        5..=7 => 5,
        8..=10 => 8,
        11..=14 | 17..=20 => 11,
        21..=22 => 21,
        24..=25 => 24,
        29..=31 => 29,
        33..=34 => 33,
        35..=39 => 35,
        _ => return None,
    })
}

impl Shake {
    fn bind(&mut self, s: &State, foreground_only: bool, route: u16, early: bool) {
        // 403C95 / 403F42 / 4041B6 / 40443D. The timer still runs
        // for other low words, but none of the enumerators is entered.
        if route > 2 {
            return;
        }
        let stride = if self.wide {
            40
        } else if early {
            20
        } else {
            30
        };
        let limit = if foreground_only {
            if self.wide { 11 } else { 8 }
        } else {
            stride * (1 + i32::from(s.pj.weather_level()))
        };
        let mut candidates = Vec::new();
        for &slot in s.scene.pictures.keys() {
            let group = s
                .pj
                .weather_group(slot)
                .map(|group| group.saturating_add(stride * i32::from(s.pj.weather_owner(slot))));
            if group.is_some_and(|g| !(0..limit).contains(&g))
                || (foreground_only && group.is_none() && (41000..42000).contains(&slot))
            {
                continue;
            }
            candidates.push((group, (100002 + slot) as u32));
        }
        if self.wide {
            candidates.sort_by_key(|&(g, _)| g.unwrap_or(i32::MAX));
        }
        if !foreground_only {
            if s.scene.show_box || !s.scene.message.is_empty() || !s.scene.speaker.is_empty() {
                candidates.push((None, 1500));
            }
            if !s.scene.speaker.is_empty() {
                candidates.push((None, 1501));
            }
            if !s.scene.message.is_empty() {
                candidates.push((None, 1502));
            }
        }
        // 40427D initializes the comparison group to zero and the
        // previous picture to null. Initial group zero gets no leader.
        let mut previous = Some(0);
        for (group, id) in candidates {
            let linked = match (route, group, previous) {
                (1, Some(a), Some(b)) => a == b,
                (2, Some(a), Some(b)) => {
                    shake_bucket(a).is_some_and(|v| Some(v) == shake_bucket(b))
                }
                _ => false,
            };
            if linked {
                if let Some(index) = self.targets.len().checked_sub(1) {
                    self.links.push((id, index));
                }
            } else {
                // 41FDF0 (2004) accepts 20 animation records. 43D2C0
                // (2019) accepts 64. Links are not animation records.
                let capacity = if early { 20 } else { 64 };
                if self.targets.len() == capacity {
                    break;
                }
                self.targets.push((id, [0; 2]));
                previous = group;
            }
        }
    }

    fn valid(&self) -> bool {
        self.direction < 8
            && self.span.is_none_or(|n| self.elapsed < n)
            && self.targets.len() <= 64
            && self.links.len() <= 65540
            && self
                .links
                .iter()
                .all(|&(id, index)| matches!(id, 100001..=165537) && index < self.targets.len())
            && self
                .targets
                .iter()
                .all(|(id, _)| matches!(*id, 1500..=1502 | 100001..=165537))
    }

    // tsadv 42FA25, 42FAA4 and 42FAFB. The native phase divisor is
    // 2000*pi, not a period in milliseconds. A random angle is drawn
    // for each animation record on each update.
    fn tick(&mut self, dt: u32, seed: &mut u32) -> bool {
        self.elapsed = self.elapsed.saturating_add(dt);
        if self.span.is_some_and(|n| self.elapsed >= n) {
            return false;
        }
        let ms = self.elapsed as f32;
        let amplitude = self.amplitude as f32 - ms / 1000. * self.decay as f32;
        let radius = amplitude * (ms * 100. / (2000. * std::f32::consts::PI)).sin();
        for (_, offset) in &mut self.targets {
            if self.span.is_some() && amplitude < 1. {
                *offset = [0; 2];
                continue;
            }
            let angle = match self.direction {
                // 403B30 differentiates signed directions in LYRSADV.
                1 if self.wide => -90.,
                2 if self.wide => 180.,
                0 | 1 | 4 => 90.,
                2 | 3 | 5 => 0.,
                6 => ms / 1000. * 150.,
                _ => rand(seed) as f32 * 360. / 32767.,
            };
            let (sin, cos) = angle.to_radians().sin_cos();
            *offset = [
                (cos * radius).round() as i32,
                (-sin * radius).round() as i32,
            ];
        }
        true
    }
    fn decorate(&self, layers: &mut Layers) {
        let leaders = self.targets.iter().map(|&(id, offset)| (id, offset));
        let followers = self
            .links
            .iter()
            .filter_map(|&(id, index)| self.targets.get(index).map(|&(_, offset)| (id, offset)));
        for (id, offset) in leaders.chain(followers) {
            if let Some(layer) = layers.get_mut(&id) {
                for (i, &delta) in offset.iter().enumerate() {
                    if delta != 0 {
                        let coord = &mut layer["rect"][i];
                        if let Some(n) = coord.as_i64() {
                            *coord = json!(n.saturating_add(delta as i64));
                        } else if let Some(n) = coord.as_f64() {
                            *coord = json!(n + delta as f64);
                        }
                    }
                }
            }
        }
    }
}

#[derive(Clone, Serialize, Deserialize)]
struct Flash {
    interval: u32,
    duration: u32,
    elapsed: u32,
    rgb: [u8; 3],
    alpha: u8,
    cycle: Option<u32>,
}

impl Flash {
    // 4315D0 creates one opaque group-24 quad. 42FE1D forces the
    // first sample of every cycle to full alpha, then 428266 clamps.
    fn tick(&mut self, dt: u32) -> bool {
        self.elapsed = self.elapsed.saturating_add(dt);
        if self.elapsed >= self.duration {
            return false;
        }
        let cycle = self.elapsed / self.interval;
        let pos = self.elapsed % self.interval;
        self.alpha = if self.cycle != Some(cycle) {
            255
        } else {
            let fall = (pos as u64 * 512 + self.interval as u64 / 2) / self.interval as u64;
            (384 - fall as i32).clamp(0, 255) as u8
        };
        self.cycle = Some(cycle);
        true
    }
}

#[derive(Clone, Serialize, Deserialize)]
struct Filter {
    mode: u32,
    group: u32,
    #[serde(default)]
    level: u8,
    rgb: [u8; 3],
}

// 411ED2 / 411F8B call 43CCB0 to start a capture at group 0, then
// replace the target group with the processed result. 42B0C9 / 42B12C
// install the two pixel shaders; 42BAC8 selects ONE, ZERO. LayerProgram
// works in premultiplied, encoded RGB, while D3D's dot uses straight RGB.
const TONING: &str = r#"
varying vec2 vTextureCoord;
uniform sampler2D uSampler;
uniform vec4 weights;
uniform vec4 offset;
void main() {
    vec4 src = texture2D(uSampler, vTextureCoord);
    vec3 rgb = src.rgb / max(src.a, 0.000001);
    float y = clamp(dot(rgb, weights.rgb), 0.0, 1.0);
    float alpha = mix(src.a, y, weights.a);
    vec3 toned = clamp(vec3(y) + offset.rgb, 0.0, 1.0);
    gl_FragColor = vec4(toned * alpha, alpha);
}
"#;

impl Filter {
    fn tone(&self) -> crysirror_scene::layer::LayerProgram {
        let constants: [f32; 8] = if self.mode == 1 {
            // 497F18: y + (-.2 * [0,-.344,1.722]) + (.1 * [1.402,-.714,0]).
            [0.299, 0.587, 0.114, 1., 0.1402, -0.0026, -0.3444, 0.]
        } else {
            // 497EB8 really specifies .584; do not normalize this vector.
            [0.299, 0.584, 0.114, 0., 0., 0., 0., 0.]
        };
        crysirror_scene::layer::LayerProgram {
            glsl: TONING.into(),
            params: constants.map(f32::to_bits).to_vec(),
            images: Vec::new(),
            nearest: true,
        }
    }

    // 40E94D -> 430CA0 -> 42BD9F (+11) -> 421586. With an opaque
    // source the two screen modes are algebraically equivalent.
    fn draw(&self, layers: &mut Layers, size: [u32; 2], index: u32) {
        // Planes::draw_order publishes groups 1/4 as -1/0.
        let mut order = match self.group {
            3 => [-1, 1_000_000 + index as i32],
            7 => [0, 1_000_000 + index as i32],
            10 => [10, 1_000_000 + index as i32],
            _ => [69000, index as i32],
        };
        order[0] += 65536 * i32::from(self.level);
        let id = FIRST_FILTER + index;
        if matches!(self.mode, 1 | 9) {
            layers.insert(
                id,
                json!({"id":id,"order":order,"rect":[0,0,size[0],size[1]],
                "paint":{"kind":"backdrop"},"blend":"opaque","filter":{"program":self.tone()}}),
            );
            return;
        }
        let (blend, [r, g, b]) = match self.mode {
            2 => ("inverse_destination", [255; 3]),
            3 => ("modulate_add", self.rgb),
            4 => ("modulate", self.rgb),
            5 | 7 => ("screen", self.rgb),
            6 => ("modulate", self.rgb.map(|v| 255 - v)),
            // 411F73 → 43CC10 → 42BAB0: both D3D blend factors ONE.
            8 => ("add", self.rgb),
            _ => return,
        };
        layers.insert(
            id,
            json!({"id":id, "order":order, "rect":[0,0,size[0],size[1]],
            "paint":{"kind":"solid","color":[r,g,b,255]}, "blend":blend}),
        );
    }
}

impl Weather {
    // 411D65, 411DB0 / 417A7A, 417AC1. Both recreate a single
    // controller, leaving the other live particle systems intact.
    pub(crate) fn preset(&mut self, petals: bool, wide: bool) -> Result<()> {
        if petals {
            self.petals = Some(particles::Petals::new([
                1,
                if wide { 63 } else { 64 },
                60,
                256,
            ])?);
        } else {
            self.rain = Some(rain::Rain::preset(wide)?);
        }
        Ok(())
    }

    pub(crate) fn seasonal(&mut self, confetti: bool, args: [i32; 7]) -> Result<()> {
        self.petals = Some(particles::Petals::seasonal(confetti, args)?);
        Ok(())
    }
    pub fn valid(&self) -> bool {
        self.shake
            .as_ref()
            .is_none_or(|s| s.valid() && s.span.is_some())
            && self
                .held
                .as_ref()
                .is_none_or(|s| s.valid() && s.span.is_none())
            && self
                .flash
                .as_ref()
                .is_none_or(|f| f.interval > 0 && f.elapsed < f.duration)
            && self.filters.len() <= 1023
            && self.filters.iter().all(|f| {
                (1..=9).contains(&f.mode)
                    && f.level <= 4
                    && matches!(f.group, 3 | 7 | 10 | 18 | 25 | 34)
            })
            && self.snow.as_ref().is_none_or(particles::Snow::valid)
            && self.rain.as_ref().is_none_or(rain::Rain::valid)
            && self.petals.as_ref().is_none_or(particles::Petals::valid)
    }

    pub fn pending(&self) -> Option<&'static str> {
        self.snow
            .as_ref()
            .and_then(particles::Snow::pending)
            .or_else(|| self.petals.as_ref().and_then(particles::Petals::pending))
    }

    pub fn bind(&mut self, path: String, size: [u32; 2], canvas: [u32; 2]) -> Result<()> {
        ensure!(
            size.iter().all(|v| (1..=16384).contains(v)),
            "invalid PJADV particle dimensions"
        );
        if let Some(snow) = &mut self.snow
            && snow.pending().is_some()
        {
            return snow.bind(path, size, canvas);
        }
        if let Some(petals) = &mut self.petals
            && petals.pending().is_some()
        {
            return petals.bind(path, size, canvas);
        }
        bail!("PJADV particle resource without request")
    }

    pub fn advance(&mut self, scene: &mut Scene, dt: u32, random: &mut (u32, u32)) {
        for shake in [&mut self.shake, &mut self.held] {
            if let Some(record) = shake {
                scene.dirty = true;
                if !record.tick(dt, &mut random.0) {
                    *shake = None;
                }
            }
        }
        if let Some(flash) = &mut self.flash {
            scene.dirty = true;
            if !flash.tick(dt) {
                self.flash = None;
            }
        }
        if let Some(rain) = &mut self.rain {
            rain.tick(dt, random);
            scene.dirty = true;
        }
        if let Some(snow) = &mut self.snow {
            snow.tick(dt, &mut random.0);
            scene.dirty = true;
        }
        if let Some(petals) = &mut self.petals {
            petals.tick(dt, random);
            scene.dirty = true;
        }
    }

    pub fn decorate(&self, layers: &mut Layers, size: [u32; 2]) {
        for shake in [&self.shake, &self.held].into_iter().flatten() {
            shake.decorate(layers);
        }
        for (i, filter) in self.filters.iter().enumerate() {
            filter.draw(layers, size, i as u32);
        }
        if let Some(f) = &self.flash {
            let [r, g, b] = f.rgb;
            layers.insert(
                FLASH,
                json!({"id":FLASH,"order":[68000,0],"rect":[0,0,size[0],size[1]],
                "paint":{"kind":"solid","color":[r,g,b,f.alpha]}}),
            );
        }
        if let Some(rain) = &self.rain {
            rain.draw(layers, size);
        }
        if let Some(snow) = &self.snow {
            snow.draw(layers, size);
        }
        if let Some(petals) = &self.petals {
            petals.draw(layers, size);
        }
    }
}

pub(crate) fn dispatch(
    s: &mut State,
    op: u32,
    operands: &[u8],
    wide: bool,
    early: bool,
) -> Result<()> {
    let arg = |i: usize| value(s, word(operands, i * 4)?);
    match op {
        0x04020005 | 0x04020507 => {
            // The extended opcode itself identifies the later ABI even
            // in a script with no extended mixer instructions.
            let wide = wide || op == 0x04020507;
            let early = early && !wide;
            let (kind, route, params) = if op == 0x04020507 {
                // 4125E5 resolves all six words (including 40000001) before
                // OR-ing the selector. The last word is retained at 6C3F24
                // for controller reconstruction. It is not a target index.
                let selector = ((arg(0)? as u32 | 0x8000) << 16) | arg(1)? as u32;
                let params = [arg(2)?, arg(3)?, arg(4)?];
                let _reserved = arg(5)?;
                let kind = match selector >> 16 {
                    0x8001 => 0,
                    0x8002 => 1,
                    0x8003 => 2,
                    0x8004 => 5,
                    n => bail!("unverified PJADV extended shake {n:#x}"),
                };
                (kind, selector as u16, params)
            } else {
                let kind = arg(0)?;
                // The sentinel is checked on the operand itself, before resolution.
                let mut params = match kind {
                    0..=2 | 5 => [7, 20, 1000],
                    3 => [4, 1000, 0],
                    4 => [4, 1000, 1],
                    _ => bail!("unsupported PJADV controller {kind}"),
                };
                for (i, v) in params.iter_mut().enumerate() {
                    if word(operands, 4 + i * 4)? != DEFAULT {
                        *v = arg(i + 1)?;
                    }
                }
                (kind, 0, params)
            };
            let [a, b, c] = params;
            // 409C0A only dispatches types 0..4. Earlier controllers
            // have no option bit 28 test (compare TSADV 40E2B9).
            if early && kind == 5 {
                return Ok(());
            }
            // 411C49 creates a flash without consulting the shake option.
            // 403C4C / 404167 retire the old record before checking bit 28.
            if !early && !s.pj.weather.enabled && !(wide && kind == 4) {
                if wide {
                    match kind {
                        0 | 1 => {
                            s.pj.weather.shake = None;
                            s.pj.weather.flash = None;
                        }
                        2 | 5 => s.pj.weather.held = None,
                        _ => {}
                    }
                    s.scene.dirty = true;
                }
                return Ok(());
            }
            match kind {
                3 => particles::Snow::start(&mut s.pj.weather.snow, params)?,
                4 => {
                    let count = if a == 0 { 4 } else { a };
                    let interval = if b == 0 { 1000 } else { b };
                    ensure!(count > 0 && interval > 0, "invalid PJADV flash");
                    let duration = (interval as u32)
                        .checked_mul(count as u32)
                        .context("PJADV flash duration overflow")?;
                    let [_, r, g, b] = (if c == 1 { 0xffffff } else { c }).to_be_bytes();
                    let w = &mut s.pj.weather;
                    w.flash = Some(Flash {
                        interval: interval as u32,
                        duration,
                        elapsed: 0,
                        rgb: [r, g, b],
                        alpha: 255,
                        cycle: None,
                    });
                    w.shake = None;
                    s.scene.delay = duration;
                    s.scene.skippable = false;
                }
                _ => {
                    let held = matches!(kind, 2 | 5);
                    ensure!((0..=7).contains(&a), "invalid PJADV shake direction {a}");
                    ensure!(held || c > 0, "invalid PJADV shake duration");
                    let decay = if kind == 1 {
                        (b as u32)
                            .wrapping_mul(1000)
                            .checked_div(c as u32)
                            .context("zero PJADV decay span")?
                            .max(1)
                    } else {
                        0
                    };
                    let mut shake = Shake {
                        direction: a as u32,
                        amplitude: b,
                        decay,
                        elapsed: 0,
                        span: (!held).then_some(c as u32),
                        targets: Vec::new(),
                        links: Vec::new(),
                        wide,
                    };
                    shake.bind(s, kind == 5, route, early);
                    let w = &mut s.pj.weather;
                    if held {
                        w.held = Some(shake);
                    } else {
                        w.shake = Some(shake);
                        w.flash = None;
                        s.scene.delay = c as u32;
                        s.scene.skippable = false;
                    }
                }
            }
        }
        0x04020101 => {
            // 40E130 stops persistent effects only. Screen planes have
            // their own clear command, and option bit 28 is not reset.
            let w = &mut s.pj.weather;
            w.held = None;
            w.snow = None;
            w.rain = None;
            w.petals = None;
        }
        0x04020204 => {
            let mode = arg(0)? as u32;
            // 40A06B, 40E8B5, 411DF6. Local groups add one native bank
            // per script context (20/30/40); keep the level separate for
            // the host's 65536-order context spacing.
            let selector = arg(1)?;
            let top = if wide {
                34
            } else if early {
                18
            } else {
                25
            };
            let group = match selector {
                1 | 11 => 3,
                2 | 12 => top,
                3 | 13 if wide => 10,
                _ => 7,
            };
            let level = if matches!(selector, 10..=12) || (selector == 13 && wide) {
                s.pj.weather_level()
            } else {
                0
            };
            // EAX at 40E8D1 is raw packed RGB, never a reference.
            let [_, r, g, b] = word(operands, 8)?.to_be_bytes();
            let filters = &mut s.pj.weather.filters;
            match mode {
                // 411EAE clears only the absolute groups, not child banks.
                0 => filters.retain(|f| f.level != 0),
                // 40BC14 (2004) and 41208C (2011) point at the VM tail.
                1 if !wide => return Ok(()),
                // Out-of-range unsigned modes branch directly to the VM tail.
                n if n > if wide { 9 } else { 7 } => return Ok(()),
                _ => {
                    ensure!(filters.len() < 1023, "too many PJADV screen planes");
                    filters.push(Filter {
                        mode,
                        group,
                        level,
                        rgb: [r, g, b],
                    });
                }
            }
        }
        0x04020305 => {
            let params = [arg(0)?, arg(1)?, arg(2)?, arg(3)?];
            s.pj.weather.petals = Some(particles::Petals::new(params)?);
        }
        0x04020405 | 0x04020406 | 0x04020408 => {
            // 40EAF2/40ED4C/40EC11, 4120C8/411FBF/4122BA. The long
            // form advances over eight operands despite the low byte.
            let mut params = [arg(0)?, arg(1)?, arg(2)?, arg(3)?, 200, 2000, 0];
            if op == 0x04020406 {
                params[6] = arg(4)?;
            }
            if op == 0x04020408 {
                params[4] = arg(4)?;
                params[5] = arg(5)?;
                let _ = arg(6)?;
                params[6] = arg(7)?;
            }
            rain::Rain::start(&mut s.pj.weather.rain, wide, params)?;
        }
        _ => bail!("unknown PJADV effect {op:#x}"),
    }
    s.scene.dirty = true;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pajamas::Script;

    fn script(words: &[u32]) -> Result<Script> {
        let mut code = PJ_HEADER.to_vec();
        code.resize(32, 0);
        code.extend(words.iter().flat_map(|n| n.to_le_bytes()));
        Script::new(code, vec![], vec![])
    }

    fn state() -> State {
        let mut s = State {
            pc: 32,
            ..Default::default()
        };
        s.scene.pictures.insert(1, "scene.epa".into());
        s.scene.set_sprite(1, 40, 60);
        s.scene.pictures.insert(41000, "window.epa".into());
        s.scene.message = "text".into();
        s
    }

    fn layers(s: &State) -> Layers {
        let mut layers = s.scene.layers([800, 600]);
        s.pj.decorate(&s.scene, &mut layers);
        s.pj.weather.decorate(&mut layers, [800, 600]);
        layers
    }

    #[test]
    fn held_native_sequence_is_nonblocking_and_reset_removes_displacement() -> Result<()> {
        // tsadv SF 4D4C, 4D60, 4D68. The short final operand is not
        // the end of a held controller. The script supplies its wait.
        let p = script(&[0x04020005, 5, 7, 10, 100, 0x01000502, 100, 0x04020101])?;
        let mut s = state();
        let before = layers(&s);
        p.step(&mut s)?;
        assert_eq!(s.scene.delay, 0);
        p.step(&mut s)?;
        assert_eq!(s.scene.delay, 100);
        s.pj.advance(&mut s.scene, 100)?;
        let shown = layers(&s);
        assert_eq!(shown[&100003]["rect"], json!([50, 60, 800, 600]));
        assert_eq!(shown[&141002], before[&141002]);
        assert_eq!(shown[&1502], before[&1502]);
        assert_eq!(s.scene.sprites[&1].pose[..2], [40, 60]);
        let mut restored: State = serde_json::from_slice(&serde_json::to_vec(&s)?)?;
        assert!(restored.pj.valid());
        assert_eq!(layers(&restored), shown);
        s.pj.advance(&mut s.scene, 50)?;
        restored.pj.advance(&mut restored.scene, 50)?;
        assert_eq!(layers(&restored), layers(&s));
        p.step(&mut restored)?;
        assert_eq!(layers(&restored), before);
        Ok(())
    }

    #[test]
    fn axis_shakes_decay_and_cover_window_only_when_requested() -> Result<()> {
        let p = script(&[
            0x04020005, 0, 1, 20, 200, 0x04020005, 1, 2, 20, 200, 0x04020005, 2, 1, 20, DEFAULT,
        ])?;
        let mut s = state();
        let before = layers(&s);
        p.step(&mut s)?;
        assert_eq!(s.scene.delay, 200);
        s.pj.advance(&mut s.scene, 100)?;
        let shown = layers(&s);
        assert_eq!(shown[&100003]["rect"], json!([40, 40, 800, 600]));
        assert_eq!(shown[&141002]["rect"][1], -20);
        s.pj.advance(&mut s.scene, 100)?;
        assert_eq!(layers(&s), before);
        p.step(&mut s)?;
        s.pj.advance(&mut s.scene, 100)?;
        assert_eq!(layers(&s)[&100003]["rect"], json!([50, 60, 800, 600]));
        s.pj.advance(&mut s.scene, 100)?;
        assert_eq!(layers(&s), before);
        p.step(&mut s)?;
        s.pj.advance(&mut s.scene, 100)?;
        assert_eq!(layers(&s)[&141002]["rect"][1], -20);
        Ok(())
    }

    #[test]
    fn flash_repeats_with_first_sample_peak_and_saturating_alpha() -> Result<()> {
        let p = script(&[0x04020005, 4, 2, 300, 1, 0x04020005, 4, DEFAULT, DEFAULT, 0])?;
        let mut s = state();
        p.step(&mut s)?;
        assert_eq!(s.scene.delay, 600);
        for (dt, a) in [(16, 255), (134, 128), (100, 0), (50, 255), (150, 128)] {
            s.pj.advance(&mut s.scene, dt)?;
            assert_eq!(
                layers(&s)[&FLASH]["paint"]["color"],
                json!([255, 255, 255, a])
            );
        }
        s.pj.advance(&mut s.scene, 150)?;
        assert!(!layers(&s).contains_key(&FLASH));
        p.step(&mut s)?;
        assert_eq!(s.scene.delay, 4000);
        assert_eq!(layers(&s)[&FLASH]["paint"]["color"], json!([0, 0, 0, 255]));
        Ok(())
    }

    #[test]
    fn screen_planes_resolve_raw_rgb_and_have_their_own_clear() -> Result<()> {
        let p = script(&[
            0x04020204, 4, 11, 0x10010203, 0x04020204, 2, 0, 0, 0x04020101, 0x04020204, 0, 0, 0,
        ])?;
        let mut s = state();
        p.step(&mut s)?;
        p.step(&mut s)?;
        p.step(&mut s)?;
        let shown = layers(&s);
        assert_eq!(
            shown[&FIRST_FILTER]["paint"]["color"],
            json!([1, 2, 3, 255])
        );
        assert_eq!(shown[&FIRST_FILTER]["blend"], "modulate");
        assert_eq!(shown[&FIRST_FILTER]["order"][0], -1);
        assert_eq!(shown[&(FIRST_FILTER + 1)]["blend"], "inverse_destination");
        p.step(&mut s)?;
        assert!(!layers(&s).contains_key(&FIRST_FILTER));
        Ok(())
    }

    #[test]
    fn disabled_option_suppresses_wait_and_unrecognized_controller_is_rejected() -> Result<()> {
        let p = script(&[
            0x00100c02, 0, 0x04020005, 4, 1, 500, 1, 0x04020005, 6, 1, 500, 1,
        ])?;
        let mut s = state();
        p.step(&mut s)?;
        p.step(&mut s)?;
        assert!(!layers(&s).contains_key(&FLASH));
        assert_eq!(s.scene.delay, 0);
        assert!(p.step(&mut s).is_err());
        Ok(())
    }

    #[test]
    fn snow_and_petals_bind_original_sources_advance_and_stop_together() -> Result<()> {
        let p = script(&[
            0x04020005, 3, 0, 0, 100, 0x04020305, 1, 32, 30, 100, 0x04020101,
        ])?;
        let mut s = state();
        p.step(&mut s)?;
        assert_eq!(s.pj.weather.pending(), Some("snow.epa"));
        s.pj.weather
            .bind("graph/snow.epa".into(), [64, 64], [800, 600])?;
        p.step(&mut s)?;
        assert_eq!(s.pj.weather.pending(), Some("sakura.epa"));
        assert!(
            s.pj.weather
                .bind("graph/bad.epa".into(), [64, 64], [800, 600])
                .is_err()
        );
        s.pj.weather
            .bind("graph/sakura.epa".into(), [256, 512], [800, 600])?;
        let mut snow = false;
        let mut petals = false;
        for _ in 0..200 {
            s.pj.advance(&mut s.scene, 16)?;
            let shown = layers(&s);
            snow |= shown
                .range(812200..812456)
                .any(|(_, l)| l["paint"]["asset"] == "graph/snow.epa");
            petals |= shown.range(812500..812756).any(|(_, l)| {
                l["paint"]["asset"] == "graph/sakura.epa"
                    && l["uv"].as_array().is_some_and(|uv| uv.len() == 4)
            });
            if snow && petals {
                break;
            }
        }
        assert!(snow && petals);
        let mut restored: State = serde_json::from_slice(&serde_json::to_vec(&s)?)?;
        assert!(restored.pj.valid());
        restored.pj.advance(&mut restored.scene, 16)?;
        s.pj.advance(&mut s.scene, 16)?;
        assert_eq!(layers(&restored), layers(&s));
        p.step(&mut restored)?;
        assert!(layers(&restored).range(812200..812756).next().is_none());
        Ok(())
    }

    #[test]
    fn rain_short_form_emits_then_clears_without_a_wait() -> Result<()> {
        let p = script(&[0x04020405, 0, 256, 0, 10, 0x04020101])?;
        let mut s = state();
        p.step(&mut s)?;
        assert_eq!(s.pc, 52);
        assert_eq!(s.scene.delay, 0);
        let mut emitted = false;
        for _ in 0..40 {
            s.pj.advance(&mut s.scene, 16)?;
            if layers(&s).range(812800..=812801).next().is_some() {
                emitted = true;
                break;
            }
        }
        assert!(emitted);
        p.step(&mut s)?;
        assert!(layers(&s).range(812800..=812801).next().is_none());
        Ok(())
    }

    #[test]
    fn rain_wide_form_reads_variable_direction_and_projects_coloured_strips() -> Result<()> {
        let p = script(&[
            0x04020406, 0, 70, 0x30000000, 10, 100, 0x04020101, 0x00101902, 0,
        ])?;
        let mut s = state();
        s.put(0x30000000, 0)?;
        p.step(&mut s)?;
        assert_eq!(s.pc, 56);
        for _ in 0..32 {
            s.pj.advance(&mut s.scene, 16)?;
            let mut published = Layers::new();
            s.pj.weather.decorate(&mut published, [1280, 720]);
            if let Some((_, layer)) = published.range(812800..=812801).next() {
                let part = &layer["paint"]["frame"]["parts"][0];
                let v = &part["vertices"];
                assert_eq!(layer["blend"], "screen");
                assert_eq!(layer["paint"]["frame"]["size"], json!([1280, 720]));
                assert_eq!(v[0]["color"][0].as_f64(), Some(0.));
                assert!(v[1]["color"][0].as_f64().unwrap() > 0.);
                assert_eq!(v[1]["color"], v[2]["color"]);
                assert_ne!(v[1]["position"], v[2]["position"]);
                assert_eq!(part["indices"].as_array().unwrap().len() % 6, 0);
                return Ok(());
            }
        }
        bail!("wide rain produced no projected streaks")
    }

    #[test]
    fn rain_long_form_consumes_eighth_parameter_and_checks_divisor() -> Result<()> {
        let p = script(&[0x04020408, 0, 256, 0, 10, 200, 100, 0, 100, 0x04020101])?;
        let mut s = state();
        p.step(&mut s)?;
        assert_eq!(s.pc, 68);
        s.pj.advance(&mut s.scene, 16)?;
        assert!(layers(&s).range(812800..=812801).next().is_some());
        p.step(&mut s)?;
        assert!(s.pj.weather.rain.is_none());
        let invalid = script(&[0x04020408, 0, 256, 0, 10, 0, 100, 0, 100])?;
        assert!(invalid.step(&mut state()).is_err());
        assert!(script(&[0x04020408, 0, 256, 0, 10, 200, 100, 0]).is_err());
        Ok(())
    }

    #[test]
    fn extended_shake_uses_packed_selector_and_waits_even_without_targets() -> Result<()> {
        let p = script(&[
            0x04020507, 1, 0, 2, 20, 200, 0, 0x04020507, 1, 3, 2, 20, 200, 0,
        ])?;
        let mut s = state();
        p.step(&mut s)?;
        assert_eq!(s.scene.delay, 200);
        s.pj.advance(&mut s.scene, 100)?;
        assert_eq!(layers(&s)[&100003]["rect"], json!([20, 60, 800, 600]));
        s.pj.advance(&mut s.scene, 100)?;
        assert_eq!(layers(&s)[&100003]["rect"], json!([40, 60, 800, 600]));
        s.scene.delay = 0;
        p.step(&mut s)?;
        assert_eq!(s.scene.delay, 200);
        s.pj.advance(&mut s.scene, 100)?;
        assert_eq!(layers(&s)[&100003]["rect"], json!([40, 60, 800, 600]));
        Ok(())
    }
    #[test]
    fn wide_direction_sign_and_variable_resolution_differ_from_legacy_defaults() -> Result<()> {
        let p = script(&[
            0x04020507, 1, 0, DEFAULT, 20, 200, 0, 0x04020005, 0, 1, 20, 200, 0x00101902, 0,
        ])?;
        let mut s = state();
        s.ints.insert(DEFAULT, 2);
        p.step(&mut s)?;
        s.pj.advance(&mut s.scene, 100)?;
        assert_eq!(layers(&s)[&100003]["rect"], json!([20, 60, 800, 600]));
        p.step(&mut s)?;
        s.pj.advance(&mut s.scene, 100)?;
        assert_eq!(layers(&s)[&100003]["rect"], json!([40, 80, 800, 600]));
        Ok(())
    }

    fn grouped_shake(route: u32, groups: [i32; 3], selector: u32) -> Result<State> {
        let mut code = PJ_HEADER.to_vec();
        code.resize(32, 0);
        let mut files = b"PJADV_FL0001".to_vec();
        files.extend(3u32.to_le_bytes());
        for slot in 1..=3u32 {
            code.extend(
                [0x04000004, slot, slot, 0]
                    .into_iter()
                    .flat_map(u32::to_le_bytes),
            );
            files.extend(format!("pic{slot}").as_bytes());
            files.resize(files.len() + 28, 0);
        }
        code.extend(
            [0x04020507, selector, route, 7, 20, 200, 0, 0x00101902, 0]
                .into_iter()
                .flat_map(u32::to_le_bytes),
        );
        let mut p = Script::new(code, vec![], files)?;
        let mut s = State {
            pc: 32,
            ..Default::default()
        };
        for (i, group) in groups.into_iter().enumerate() {
            p.layer_definition(
                &format!("pic{}", i + 1),
                format!("src=scene.epa\nxpos=0\nypos=0\ndrawgroup={group}").as_bytes(),
            )?;
            let crate::player::Output::Picture(slot, name) = p.step(&mut s)? else {
                bail!("expected native picture")
            };
            s.scene.pictures.insert(slot, name);
            assert_eq!(s.pj.weather_group(slot), Some(group));
        }
        p.step(&mut s)?;
        s.pj.advance(&mut s.scene, 100)?;
        Ok(s)
    }

    #[test]
    fn extended_shake_links_only_native_group_peers_and_preserves_the_link_on_load() -> Result<()> {
        let exact = grouped_shake(1, [5, 5, 7], 3)?;
        let exact_layers = layers(&exact);
        assert_eq!(exact_layers[&100003]["rect"], exact_layers[&100004]["rect"]);
        assert_ne!(exact_layers[&100003]["rect"], exact_layers[&100005]["rect"]);
        let mut bucket = grouped_shake(2, [5, 5, 7], 3)?;
        let mut restored: State = serde_json::from_slice(&serde_json::to_vec(&bucket)?)?;
        assert!(restored.pj.weather.valid());
        for dt in [0, 40, 170] {
            if dt != 0 {
                bucket.pj.advance(&mut bucket.scene, dt)?;
                restored.pj.advance(&mut restored.scene, dt)?;
            }
            let viewed = layers(&restored);
            assert_eq!(viewed, layers(&bucket));
            assert_eq!(viewed[&100003]["rect"], viewed[&100005]["rect"]);
        }
        restored.pj.weather.held.as_mut().unwrap().links[0].1 = 1;
        assert!(!restored.pj.weather.valid());
        Ok(())
    }

    #[test]
    fn held_subset_and_equivalence_gaps_follow_the_native_draw_ranges() -> Result<()> {
        let s = grouped_shake(2, [10, 11, 12], 4)?;
        assert_eq!(s.scene.delay, 0);
        let shown = layers(&s);
        assert_eq!(shown[&100003]["rect"][0], 20);
        assert_eq!(shown[&100004]["rect"][0], 0);
        assert_eq!(shown[&100005]["rect"][0], 0);
        let s = grouped_shake(2, [14, 17, 21], 3)?;
        assert_eq!(s.pj.weather.held.as_ref().unwrap().links, vec![(100004, 0)]);
        let s = grouped_shake(2, [15, 15, 16], 3)?;
        assert!(s.pj.weather.held.as_ref().unwrap().links.is_empty());
        Ok(())
    }

    #[test]
    fn additive_plane_uses_raw_rgb_and_local_planes_survive_absolute_clear() -> Result<()> {
        let p = script(&[
            0x01001302, 44, 0x01000001, 0x04020204, 8, 13, 0x10112233, 0x04020204, 4, 3, 0xffffff,
            0x04020204, 0, 0, 0, 0x00101902, 0,
        ])?;
        let mut s = state();
        for _ in 0..4 {
            p.step(&mut s)?;
        }
        let result = layers(&s);
        let plane = &result[&FIRST_FILTER];
        assert_eq!(plane["order"][0], 65546);
        assert_eq!(plane["paint"]["color"], json!([17, 34, 51, 255]));
        assert_eq!(plane["blend"], "add");
        assert!(!result.contains_key(&(FIRST_FILTER + 1)));
        assert!(s.pj.weather.valid());
        Ok(())
    }

    #[test]
    fn mode_bounds_default_group_and_top_plane_are_versioned() -> Result<()> {
        for (top, suffix) in [
            (18, vec![0x80030b14; 21]),
            (25, vec![]),
            (34, vec![0x00101902, 0]),
        ] {
            let mut words = vec![
                0x04020204, 4, 2, 0, 0x04020204, 2, 99, 0, 0x04020204, 10, 1, 0,
            ];
            words.extend(suffix);
            let mut s = state();
            let p = script(&words)?;
            for _ in 0..3 {
                p.step(&mut s)?;
            }
            assert_eq!(s.pj.weather.filters.len(), 2);
            assert_eq!(s.pj.weather.filters[0].group, top);
            assert_eq!(s.pj.weather.filters[1].group, 7);
            assert!(s.pj.weather.valid());
        }
        Ok(())
    }

    #[test]
    fn wide_flash_bypasses_disabled_shake_option() -> Result<()> {
        let p = script(&[
            0x00100c02, 0, 0x04020005, 4, 1, 500, 0x112233, 0x00101902, 0,
        ])?;
        let mut s = state();
        p.step(&mut s)?;
        p.step(&mut s)?;
        assert_eq!(s.scene.delay, 500);
        assert_eq!(
            layers(&s)[&FLASH]["paint"]["color"],
            json!([17, 34, 51, 255])
        );
        Ok(())
    }
    #[test]
    fn wide_color_programs_capture_live_composition_and_use_distinct_luma() -> Result<()> {
        use crysirror_scene::layer::{Blend, LayerSpec, Paint};
        let mut s = state();
        let p = script(&[
            0x04020204, 1, 2, 0x00445566, 0x04020204, 9, 1, 0x448899ab, 0x00101902, 0,
        ])?;
        p.step(&mut s)?;
        p.step(&mut s)?;
        assert!(s.pj.weather.valid());
        let projected = layers(&s);
        for (index, order, green, red_bias, blue_bias, alpha_y) in [
            (0, 69000, 0.587, 0.1402, -0.3444, 1.0),
            (1, -1, 0.584, 0., 0., 0.),
        ] {
            let layer: LayerSpec =
                serde_json::from_value(projected[&(FIRST_FILTER + index)].clone())?;
            assert!(matches!(
                layer.paint,
                Paint::Backdrop {
                    history: false,
                    mip_canvas: None
                }
            ));
            assert_eq!(layer.blend, Blend::Opaque);
            assert_eq!(layer.order[0], order);
            let filter = layer.filter.unwrap();
            filter.validate()?;
            let params = filter
                .program
                .unwrap()
                .params
                .into_iter()
                .map(f32::from_bits)
                .collect::<Vec<_>>();
            assert_eq!(params.len(), 8);
            assert_eq!(
                (params[1], params[4], params[6], params[3]),
                (green, red_bias, blue_bias, alpha_y)
            );
        }
        let legacy = script(&[0x04020204, 1, 2, 0, 0x04020204, 9, 1, 0])?;
        let mut old = state();
        legacy.step(&mut old)?;
        legacy.step(&mut old)?;
        assert!(old.pj.weather.filters.is_empty());
        Ok(())
    }
    #[test]
    fn early_controller_has_twenty_records_and_no_type_five() -> Result<()> {
        let mut words = vec![
            0x04020005, 5, 2, 20, 200, 0x04020005, 0, 2, 20, 200, 0x80030b14,
        ];
        words.extend([0; 20]);
        let p = script(&words)?;
        let mut s = State {
            pc: 32,
            ..Default::default()
        };
        for slot in 1..=21 {
            s.scene.pictures.insert(slot, "scene.epa".into());
            s.scene.set_sprite(slot, 0, 0);
        }
        p.step(&mut s)?;
        assert!(s.pj.weather.held.is_none());
        s.pj.weather.enabled = false;
        p.step(&mut s)?;
        s.pj.advance(&mut s.scene, 100)?;
        let shown = layers(&s);
        assert_eq!(shown[&100022]["rect"][0], 20);
        assert_eq!(shown[&100023]["rect"][0], 0);
        Ok(())
    }
}
