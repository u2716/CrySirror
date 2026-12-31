// SPDX-License-Identifier: MPL-2.0
//! TSADV countdown, LYRSADV read indicators and SF0001 preset commands.
use super::*;
use crate::scene::{Layers, Scene};
use serde_json::json;
use std::collections::BTreeMap;

// After the main message windows, before the choices, speaker and scrollbars.
const WINDOWS: std::ops::Range<i32> = 41300..41556;
const RET: u32 = 0x40000000;
#[derive(Clone, Default, Serialize, Deserialize)]
pub(super) struct High {
    // (native group, controller-owned). Groups 26 and 27 have different
    // roles in TSADV and LYRSADV. Keep them apart even across save/load.
    windows: BTreeMap<i32, (i32, bool)>,
    read: bool,
    gauge: Option<Gauge>,
    batch: Option<Batch>,
}
#[derive(Clone, Serialize, Deserialize)]
struct Gauge {
    slot: i32,
    mode: u16,
    upper: i32,
    lower: i32,
}
#[derive(Clone, Serialize, Deserialize)]
struct Batch {
    dimensions: [u32; 4],
    scale: f32,
    count: usize,
}
// 45F950: immutable index storage is shared; do not serialize 12 KiB
// for every backlog checkpoint. A fresh batch has no live geometry.
static INDICES: std::sync::LazyLock<[u16; 6144]> = std::sync::LazyLock::new(|| {
    std::array::from_fn(|i| 4 * (i / 6) as u16 + [0, 1, 2, 2, 1, 3][i % 6])
});
impl High {
    pub(super) fn set_read(&mut self, read: bool) {
        self.read = read;
    }
    pub(super) fn reset_batch(&mut self) {
        self.batch = None;
    }
    pub(super) fn valid(&self) -> bool {
        self.windows.iter().all(|(&slot, &(group, meter))| {
            WINDOWS.contains(&slot) && (26..=27).contains(&group)
                || (WINDOWS.contains(&slot) && group == 28 && meter)
        }) && self.gauge.as_ref().is_none_or(|g| {
            (1..=8).contains(&g.mode) && self.windows.get(&g.slot) == Some(&(27, true))
        }) && self.batch.as_ref().is_none_or(|b| {
            b.dimensions == [256, 64, 16, 16] && b.scale == 1. && b.count <= INDICES.len() / 6
        })
    }
}
impl Gauge {
    // TSADV 42D3F0 / 42D668. MulDiv rounds to nearest. The crop
    // always starts from the unmodified atlas region, even after a tick.
    fn draw(&self, layer: &mut serde_json::Value, remaining: i32) -> bool {
        if remaining <= self.lower {
            return false;
        }
        if remaining >= self.upper {
            return true;
        }
        let axis = usize::from(matches!(self.mode, 3 | 4 | 7 | 8));
        let span = i64::from(self.upper) - i64::from(self.lower);
        let full = layer["rect"][2 + axis]
            .as_i64()
            .unwrap_or(0)
            .clamp(0, 16384);
        let cut = (full * (i64::from(self.upper) - i64::from(remaining)) + span / 2) / span;
        if cut >= full {
            return false;
        }
        if cut == 0 {
            return true;
        }
        let start = matches!(self.mode, 1 | 3 | 6 | 8);
        if !layer["uv"].is_array() {
            layer["uv"] = json!([0., 0., 1., 1.]);
        }
        let a = layer["uv"][axis].as_f64().unwrap_or(0.);
        let b = layer["uv"][2 + axis].as_f64().unwrap_or(1.);
        let delta = (b - a) * cut as f64 / full as f64;
        if start {
            layer["uv"][axis] = json!(a + delta)
        } else {
            layer["uv"][2 + axis] = json!(b - delta)
        }
        layer["rect"][2 + axis] = json!(full - cut);
        if self.mode >= 5 {
            let origin = layer["rect"][axis].as_i64().unwrap_or(0);
            layer["rect"][axis] = json!(origin.saturating_add(if start { -cut } else { cut }));
        }
        true
    }
}

impl Settings {
    pub(super) fn high_advance(&mut self, scene: &mut Scene, dt: u32) -> Result<()> {
        // Native deletes issued by ordinary handle commands also remove
        // the object from its draw list.
        self.high
            .windows
            .retain(|&slot, (group, _)| self.planes.group(slot) == Some(*group));
        if self
            .high
            .gauge
            .as_ref()
            .is_some_and(|g| !self.high.windows.contains_key(&g.slot))
        {
            self.high.gauge = None;
        }
        if dt != 0 && self.high.gauge.is_some() && self.auto() && scene.waiting {
            scene.dirty = true;
        }
        Ok(())
    }
    pub(super) fn high_decorate(&self, scene: &Scene, layers: &mut Layers) {
        if self.high.windows.is_empty() {
            return;
        }
        let shown = !self.ui.hidden && !scene.message.is_empty() && !scene.choosing;
        // 42BA60 propagates the gauge's visibility to both trim groups.
        let gauge_visible = shown
            && scene.waiting
            && self.typing.is_none()
            && self.auto()
            && self.high.gauge.as_ref().is_some_and(|g| {
                let left = self.auto_limit(scene).saturating_sub(self.auto_elapsed);
                layers
                    .get_mut(&(100002 + g.slot as u32))
                    .is_some_and(|l| g.draw(l, left as i32))
            });
        for (&slot, &(group, meter)) in &self.high.windows {
            let key = 100002 + slot as u32;
            // 41525A calls 469390 before the line is marked. 4037E0
            // selects group 26 on first reading, 27 on a repeated line.
            let visible = if meter {
                gauge_visible
            } else {
                shown && group == 26 + i32::from(self.high.read)
            };
            if !visible {
                layers.remove(&key);
            } else if let Some(layer) = layers.get_mut(&key) {
                layer["order"] = json!([41000 + group, slot]);
            }
        }
    }
}
fn clear_gauge(s: &mut State) {
    // 42D3B0 releases the controller's image, not its separate trim.
    if let Some(g) = s.pj.high.gauge.take() {
        s.pj.high.windows.remove(&g.slot);
        capture::clear(s, g.slot);
    }
}
impl Script {
    fn high_window(
        &self,
        s: &mut State,
        name: String,
        group: i32,
        meter: bool,
    ) -> Result<(i32, Output)> {
        let slot = WINDOWS
            .clone()
            .find(|i| {
                !s.pj.high.windows.contains_key(i)
                    && !s.pj.planes.editable(*i)
                    && !s.scene.sprites.contains_key(i)
                    && !s.scene.pictures.contains_key(i)
            })
            .context("PJADV read / timer window limit")?;
        let picture = self.place(s, slot, name, false)?;
        if !s.scene.sprites.contains_key(&slot) {
            s.scene.set_sprite(slot, 0, 0);
        }
        let handle = s.pj.planes.window(slot, group)?;
        s.pj.high.windows.insert(slot, (group, meter));
        if !meter {
            s.put(RET, handle)?;
        }
        Ok((slot, picture))
    }
    pub(super) fn high_step(&self, s: &mut State, op: u32, pos: usize) -> Result<Output> {
        let raw = |i: usize| word(&self.code, pos + i * 4);
        let arg = |i| value(s, raw(i)?);
        match op {
            // 411532 / 416C26 read the same scalar as 80020B02.
            0x80020d01 => s.put(RET, s.pj.ui.alpha.unwrap_or(255))?,
            0x80020f05 => {
                let mode = arg(1)? as u16;
                let name = self.file(raw(2)?)?;
                let (upper, lower) = (arg(3)?, arg(4)?);
                ensure!(
                    (1..=8).contains(&mode),
                    "unverified PJADV countdown mode {mode}"
                );
                clear_gauge(s);
                let (slot, out) = self.high_window(s, name, 27, true)?;
                s.pj.high.gauge = Some(Gauge {
                    slot,
                    mode,
                    upper,
                    lower,
                });
                return Ok(out);
            }
            0x80021103 | 0x80021303 => {
                let trim = op == 0x80021103;
                let group = if arg(2)? != 0 {
                    26
                } else if trim {
                    28
                } else {
                    27
                };
                if trim && s.pj.high.gauge.is_none() {
                    return Ok(Output::Continue);
                }
                let name = self.file(raw(1)?)?;
                return Ok(self.high_window(s, name, group, trim)?.1);
            }
            0x80021001 => clear_gauge(s),
            0x80021401 => {
                // 416D98 clears only native groups 26 and 27.
                let slots: Vec<_> =
                    s.pj.high
                        .windows
                        .iter()
                        .filter_map(|(&slot, &(group, _))| (group != 28).then_some(slot))
                        .collect();
                for slot in slots {
                    s.pj.high.windows.remove(&slot);
                    capture::clear(s, slot);
                }
                s.pj.high.gauge = None;
            }
            0xf0000101 | 0xf0000201 => {
                s.pj.weather
                    .preset(op == 0xf0000201, self.voice_capacity == 64)?;
                s.scene.dirty = true;
                return Ok(Output::Frame);
            }
            0xf0000301 => {
                std::sync::LazyLock::force(&INDICES);
                s.pj.high.batch = Some(Batch {
                    dimensions: [256, 64, 16, 16],
                    scale: 1.,
                    count: 0,
                });
            }
            0xf002000f => {
                // 417DD1..417F32 updates only 6C8598..6C85CC.
                let mut style = s.pj.log_style;
                for (i, dst) in style[..14].iter_mut().enumerate() {
                    *dst = arg(i + 1)?;
                }
                s.pj.log_style = style;
                s.scene.dirty = true;
            }
            _ => bail!("unknown PJADV high opcode {op:#x}"),
        }
        Ok(Output::Continue)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn program(words: &[u32]) -> Result<(Script, State)> {
        let mut code = PJ_HEADER.to_vec();
        code.resize(32, 0);
        code.extend(words.iter().flat_map(|w| w.to_le_bytes()));
        let mut fl = b"PJADV_FL0001".to_vec();
        fl.extend(1u32.to_le_bytes());
        fl.extend(b"meter.epa");
        fl.resize(48, 0);
        Ok((
            Script::new(code, b"PJADV_TF0001\0\0\0\0Test\0".to_vec(), fl)?,
            State {
                pc: 32,
                ..Default::default()
            },
        ))
    }
    fn layers(s: &State) -> Layers {
        let mut out = s.scene.layers([800, 600]);
        s.pj.decorate(&s.scene, &mut out);
        out
    }
    fn image(p: &Script, s: &mut State) -> Result<i32> {
        let Output::Picture(slot, name) = p.step(s)? else {
            bail!("missing high image")
        };
        s.scene.pictures.insert(slot, name);
        s.scene.sprites.get_mut(&slot).unwrap().size = Some([100, 20]);
        Ok(slot)
    }
    #[test]
    fn pj_high_unread_and_read_are_independent_of_window_alpha() -> Result<()> {
        let (p, mut s) = program(&[
            0x80020d01, 0x80020b02, 77, 0x80020d01, 0x80021303, 1, 1, 0x80021303, 1, 0, 0x80000307,
            0, 0, 16, 72, 0, 0, 0x80000307, 0, 0, 16, 72, 0, 0, 0x80021401,
        ])?;
        p.step(&mut s)?;
        assert_eq!(s.ints[&RET], 255);
        p.step(&mut s)?;
        p.step(&mut s)?;
        assert_eq!(s.ints[&RET], 77);
        let first = image(&p, &mut s)?;
        assert_eq!(s.pj.planes.slot(s.ints[&RET]), first);
        let second = image(&p, &mut s)?;
        assert_eq!(s.pj.planes.group(second), Some(27));
        assert!(s.pj.planes.valid());
        let (a, b) = (100002 + first as u32, 100002 + second as u32);
        assert!(!layers(&s).contains_key(&a));
        p.step(&mut s)?;
        assert_eq!(layers(&s)[&a]["order"][0], 41026);
        assert!(!layers(&s).contains_key(&b));
        p.step(&mut s)?;
        assert_eq!(layers(&s)[&b]["order"][0], 41027);
        assert!(!layers(&s).contains_key(&a));
        p.step(&mut s)?;
        assert!(!s.scene.sprites.contains_key(&first));
        assert_eq!(s.pj.planes.group(second), None);
        Ok(())
    }
    #[test]
    fn pj_high_meter_reclips_atlas_using_auto_clock_and_releases_root() -> Result<()> {
        let (p, mut s) = program(&[
            0x80021103, 9999, 0, 0x80020f05, 5, 1, 100, 0, 0x80021103, 1, 0, 0x80021001,
        ])?;
        s.put(RET, 19)?;
        p.step(&mut s)?;
        let root = image(&p, &mut s)?;
        let trim = image(&p, &mut s)?;
        assert_eq!(s.ints[&RET], 19);
        assert_eq!(s.pj.planes.group(trim), Some(28));
        let key = 100002 + root as u32;
        s.scene.sprites.get_mut(&root).unwrap().crop = Some([20, 0, 60, 20]);
        s.scene.message = "A".into();
        s.scene.waiting = true;
        s.pj.ui.hidden = false;
        s.pj.message_flags = 10;
        assert!(!layers(&s).contains_key(&key));
        s.pj.skip = 0x800;
        assert_eq!(layers(&s)[&key]["rect"][2], 60);
        s.pj.auto_key(&s.scene, 0, 50, false, None);
        let out = layers(&s);
        assert_eq!(out[&key]["rect"], json!([30, 0, 30, 20]));
        assert!((out[&key]["uv"][2].as_f64().unwrap() - 0.5).abs() < 0.00001);
        assert_eq!(layers(&s)[&key], out[&key]);
        s.pj.auto_key(&s.scene, 0, 50, false, None);
        assert!(!layers(&s).contains_key(&key));
        assert!(!layers(&s).contains_key(&(100002 + trim as u32)));
        p.step(&mut s)?;
        assert!(!s.scene.sprites.contains_key(&root));
        assert!(s.scene.sprites.contains_key(&trim));
        Ok(())
    }
    #[test]
    fn pj_high_timer_modes_round_and_translate_from_original_region() {
        for (i, xy) in [
            [0, 0],
            [0, 0],
            [0, 0],
            [0, 0],
            [3, 0],
            [-3, 0],
            [0, 3],
            [0, -3],
        ]
        .into_iter()
        .enumerate()
        {
            let g = Gauge {
                slot: 41300,
                mode: i as u16 + 1,
                lower: 0,
                upper: 10,
            };
            let mut l = json!({"rect":[0,0,5,5]});
            assert!(g.draw(&mut l, 5));
            assert_eq!(l["rect"][0], xy[0]);
            assert_eq!(l["rect"][1], xy[1]);
            let axis = usize::from(i % 4 >= 2);
            assert_eq!(l["rect"][axis + 2], 2);
            assert_eq!(
                l["uv"][axis],
                if matches!(g.mode, 1 | 3 | 6 | 8) {
                    0.6
                } else {
                    0.0
                }
            );
            assert!(!g.draw(&mut l, 0));
        }
    }
    #[test]
    fn pj_high_history_style_prefix_affects_render_and_retains_tail() -> Result<()> {
        let (p, mut s) = program(&[
            0xf002000f, 18, 240, 25, 12, 23, 0, 0x112233, 0, 0x30000000, 31, 0, 0, 0x8899aa, 0,
            0x80030101,
        ])?;
        s.put(0x30000000, 21)?;
        s.pj.log_style[14..].fill(42);
        s.pj.history.push_back(("Name".into(), "Hello".into()));
        s.pj.extra.push_history();
        p.step(&mut s)?;
        p.step(&mut s)?;
        let out = layers(&s);
        assert_eq!(out[&162000]["paint"]["size"], 21);
        assert_eq!(out[&162001]["paint"]["color"], json!([17, 34, 51, 255]));
        assert_eq!(&s.pj.log_style[14..], &[42; 6]);
        Ok(())
    }
    #[test]
    fn pj_high_presets_coexist_without_discarding_rain() -> Result<()> {
        let (p, mut s) = program(&[0xf0000101, 0xf0000201])?;
        p.step(&mut s)?;
        p.step(&mut s)?;
        let w = &mut s.pj.weather;
        assert_eq!(w.pending(), Some("sakura.epa"));
        w.bind("sakura.epa".into(), [256, 512], [800, 600])?;
        let mut r = (1, 1);
        let (mut rain, mut petals) = (false, false);
        for _ in 0..240 {
            w.advance(&mut s.scene, 16, &mut r);
            let mut out = Layers::new();
            w.decorate(&mut out, [800, 600]);
            rain |= out.range(812800..=812801).next().is_some();
            petals |= out
                .range(812500..812756)
                .any(|(_, l)| l["paint"]["asset"] == "sakura.epa");
            if rain && petals {
                break;
            }
        }
        assert!(rain && petals);
        Ok(())
    }
    #[test]
    fn pj_high_field_index_capacity_reset_and_release() -> Result<()> {
        let (p, mut s) = program(&[0xf0000301, 0xf0000301, 0x04030401])?;
        p.step(&mut s)?;
        assert_eq!(&INDICES[6138..], &[4092, 4093, 4094, 4094, 4093, 4095]);
        s.pj.high.batch.as_mut().unwrap().count = 1025;
        assert!(!s.pj.high.valid());
        p.step(&mut s)?;
        assert_eq!(s.pj.high.batch.as_ref().unwrap().count, 0);
        p.step(&mut s)?;
        assert!(s.pj.high.batch.is_none());
        Ok(())
    }
}
