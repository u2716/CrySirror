// SPDX-License-Identifier: MPL-2.0
//! LYRSADV movie-backed graphics. Only script state belongs in a checkpoint.
//! The texture lease and the decoder are owned by the player.
use super::*;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Serialize, Deserialize)]
struct Clip {
    file: String,
    repeats: i32,
}
#[derive(Default)]
pub(super) struct Lists(BTreeMap<String, Vec<u8>>);

fn valid_name(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 128
        && !s.contains(['/', '\\', ':', '\0', '\n', '\r'])
        && !matches!(s, "." | "..")
}
fn clips(data: &[u8]) -> Result<Vec<Clip>> {
    // 45D200..45D3AD reads the 32-byte header then 0x68-byte entries.
    // 45BFB2 searches exactly 0x20 decoder pointers for a free slot.
    ensure!(
        data.len() >= 32 && data.starts_with(b"PJADVLISTFILE\0"),
        "bad PJADVLISTFILE header"
    );
    let count = word(data, 20)? as usize;
    ensure!(
        (1..=32).contains(&count) && data.len() == 32 + 104 * count,
        "invalid PJADVLISTFILE record count or size"
    );
    data[32..]
        .chunks_exact(104)
        .map(|r| {
            let file = sjis(&r[..32])?;
            ensure!(valid_name(&file), "invalid PJADV movie filename");
            let repeats = word(r, 64)? as i32;
            Ok(Clip {
                file,
                repeats: if repeats == 0 { 1 } else { repeats },
            })
        })
        .collect()
}
#[derive(Default, Clone, Serialize, Deserialize)]
pub(crate) struct Players {
    pub(crate) objects: BTreeMap<i32, Object>,
    serial: u64,
}
#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct Object {
    entries: Vec<Clip>,
    pub(crate) serial: u64,
    pub(crate) revision: u64,
    index: usize,
    remaining: i32,
    // +EBD4 is exported on a layer copy. Both controls write only
    // positive values, so jumping to entry zero preserves the old mark.
    marker: usize,
}
impl Object {
    pub(crate) fn current(&self) -> Option<&str> {
        self.entries.get(self.index).map(|c| c.file.as_str())
    }
    fn select(&mut self, index: usize) {
        self.index = index;
        self.revision = self.revision.wrapping_add(1);
        self.remaining = self.entries.get(index).map_or(0, |c| c.repeats);
    }
    pub(crate) fn ended(&mut self) {
        // 45C221..45C312: positive counts descend to zero. An
        // unbounded entry rewinds until mode one arms its final pass.
        if self.current().is_none() {
            return;
        }
        if self.remaining > 0 {
            self.remaining -= 1;
        }
        if self.remaining == 0 {
            self.select(self.index + 1);
        } else {
            self.revision = self.revision.wrapping_add(1);
        }
    }
    fn control(&mut self, op: u32, arg: i32) -> Result<()> {
        let Some(current) = self.entries.get(self.index) else {
            return Ok(());
        };
        let marker = if op == 0x04060103 {
            // 45CA40 tests the *original* repeat count before moving.
            let ret = if current.repeats > 0 {
                0
            } else {
                self.index + 1
            };
            match arg {
                0 => self.select(self.index + 1),
                1 => self.remaining = 1,
                _ => {} // 45CA6D branches directly to the marker return.
            }
            ret
        } else {
            // 45CA90 forwards just the second operand to 45C770.
            // A vacant in-range pointer terminates the active list.
            ensure!(
                (0..32).contains(&arg),
                "PJADV movie index out of bounds {arg}"
            );
            self.select(arg as usize);
            self.index
        };
        if marker > 0 {
            self.marker = marker;
        }
        Ok(())
    }
}
impl Players {
    pub(super) fn valid(&self) -> bool {
        self.objects.len() <= 4096
            && self.objects.iter().all(|(&slot, m)| {
                (0..=65535).contains(&slot)
                    && (1..=32).contains(&m.entries.len())
                    && m.index <= 32
                    && m.marker <= 32
                    && m.serial <= self.serial
                    && m.entries
                        .iter()
                        .all(|c| valid_name(&c.file) && c.repeats != 0)
                    && (m.current().is_none() || m.remaining != 0)
            })
    }
}
fn field<'a>(body: &'a str, key: &str) -> Option<&'a str> {
    body.lines()
        .filter_map(|l| l.split_once('='))
        .find(|(k, _)| k.trim().eq_ignore_ascii_case(key))
        .map(|(_, v)| v.split(';').next().unwrap_or("").trim())
}

impl Script {
    // Existing script preparation worker. Only tiny list descriptors,
    // never movie bytes or decoder handles, are loaded here.
    pub(crate) fn load_playlists(
        &mut self,
        fs: &dyn ClientStorage,
        roots: &[String],
    ) -> Result<()> {
        let mut needed = self
            .defs
            .values()
            .filter(|body| field(body, "layer").is_some_and(|s| s.eq_ignore_ascii_case("v_none")))
            .filter_map(|body| field(body, "srclist"))
            .map(str::to_ascii_lowercase)
            .collect::<BTreeSet<_>>();
        for root in std::iter::once("").chain(roots.iter().map(String::as_str)) {
            if needed.is_empty() {
                break;
            }
            for name in fs.list(Mount::Asset, root)? {
                let key = name.to_ascii_lowercase();
                if !needed.remove(&key) {
                    continue;
                }
                let path = if root.is_empty() {
                    name
                } else {
                    format!("{root}/{name}")
                };
                ensure!(self.playlists.0.len() < 2048, "too many PJADV movie lists");
                let file = fs.open_asset(&VfsPath::new(Mount::Asset, &path)?)?;
                self.playlists
                    .0
                    .insert(key, read_all(file.as_ref(), 32 + 104 * 32)?);
            }
        }
        Ok(())
    }
    pub(super) fn start_playback(&self, s: &mut State, slot: i32, body: &str) -> Result<Output> {
        let layer = field(body, "layer").context("missing PJADV movie layer")?;
        ensure!(
            layer.eq_ignore_ascii_case("v_none"),
            "unverified PJADV movie blend {layer}"
        );
        let entries = if let Some(list) = field(body, "srclist") {
            let bytes = self
                .playlists
                .0
                .get(&list.to_ascii_lowercase())
                .with_context(|| format!("missing PJADV movie list {list}"))?;
            clips(bytes)?
        } else {
            let name = field(body, "src").context("missing PJADV movie source")?;
            ensure!(valid_name(name), "invalid PJADV movie name");
            let count = field(body, "lcount")
                .map(str::parse::<i32>)
                .transpose()?
                .unwrap_or(0);
            // 43886F chooses 1 or -1 for the single-clip constructor.
            vec![Clip {
                file: name.to_owned(),
                repeats: if count == 0 { 1 } else { -1 },
            }]
        };
        let p = &mut s.pj.playback;
        ensure!(
            (0..=65535).contains(&slot) && p.objects.len() < 4096,
            "PJADV movie slot limit"
        );
        p.serial = p
            .serial
            .checked_add(1)
            .context("PJADV movie serial overflow")?;
        p.objects.insert(
            slot,
            Object {
                remaining: entries[0].repeats,
                entries,
                serial: p.serial,
                revision: 0,
                index: 0,
                marker: 0,
            },
        );
        s.scene.dirty = true;
        Ok(Output::Frame)
    }
    pub(super) fn playback_step(&self, s: &mut State, op: u32, pos: usize) -> Result<Output> {
        let operand = |n: usize| value(s, word(&self.code, pos + n * 4)?);
        let slot = s.pj.planes.slot(operand(1)?);
        let arg = operand(2)?;
        if op == 0x04060304 {
            let _ = operand(3)?;
        }
        // 434F00/434F50 require a non-null object of class 0x2.
        // No RET write, including on an absent or ordinary image handle.
        if s.scene.sprites.contains_key(&slot)
            && let Some(m) = s.pj.playback.objects.get_mut(&slot)
        {
            let old = m.revision;
            m.control(op, arg)?;
            if old != m.revision {
                s.scene.dirty = true;
                return Ok(Output::Frame);
            }
        }
        Ok(Output::Continue)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn program(ops: &[u32]) -> Result<(Script, State)> {
        let mut code = PJ_HEADER.to_vec();
        code.resize(32, 0);
        code.extend(ops.iter().flat_map(|v| v.to_le_bytes()));
        let mut fl = b"PJADV_FL0001".to_vec();
        fl.extend(2u32.to_le_bytes());
        fl.extend(b"screen");
        fl.resize(48, 0);
        fl.extend(b"photo.epa");
        fl.resize(80, 0);
        let mut s = State {
            pc: 32,
            ..Default::default()
        };
        s.put(0x40000000, 47)?;
        Ok((Script::new(code, vec![], fl)?, s))
    }
    fn playlist() -> Vec<u8> {
        let mut bytes = vec![0; 32 + 104 * 3];
        bytes[..13].copy_from_slice(b"PJADVLISTFILE");
        bytes[20..24].copy_from_slice(&3u32.to_le_bytes());
        for ((file, n), row) in [("a.mvi", -1i32), ("b.mvi", 2), ("c.mvi", 0)]
            .into_iter()
            .zip(bytes[32..].chunks_exact_mut(104))
        {
            row[..file.len()].copy_from_slice(file.as_bytes());
            row[64..68].copy_from_slice(&n.to_le_bytes());
        }
        bytes
    }
    fn list_program(ops: &[u32]) -> Result<(Script, State)> {
        let (mut p, s) = program(ops)?;
        p.layer_definition("screen", b"layer=v_none\nsrclist=clips.lst\nxpos=14")?;
        p.playlists.0.insert("clips.lst".into(), playlist());
        Ok((p, s))
    }
    #[test]
    fn pj_playback_armed_end_and_finite_repeats_follow_native_clock() -> Result<()> {
        let (p, mut s) = list_program(&[0x04000004, 6, 1, 0, 0x04060103, 6, 1])?;
        assert!(matches!(p.step(&mut s)?, Output::Frame));
        assert_eq!(s.scene.sprites[&6].pose[0], 14);
        let m = s.pj.playback.objects.get_mut(&6).unwrap();
        m.ended();
        assert_eq!(m.current(), Some("a.mvi"));
        assert_eq!(m.remaining, -1);
        assert!(matches!(p.step(&mut s)?, Output::Continue));
        let m = s.pj.playback.objects.get_mut(&6).unwrap();
        assert_eq!((m.marker, m.remaining), (1, 1));
        m.ended();
        assert_eq!(m.current(), Some("b.mvi"));
        m.ended();
        assert_eq!((m.index, m.remaining), (1, 1));
        m.ended();
        assert_eq!(m.current(), Some("c.mvi"));
        assert_eq!(m.remaining, 1);
        m.ended();
        assert_eq!(m.current(), None);
        assert_eq!(s.ints[&0x40000000], 47);
        Ok(())
    }
    #[test]
    fn pj_playback_step_jump_restart_clear_and_preserve_ret() -> Result<()> {
        let (p, mut s) = list_program(&[
            0x04000004, 9, 1, 0, 0x04060103, 9, 0, 0x04060304, 9, 0x30000000, 23, 0x04060304, 9, 2,
            0, 0x04060304, 9, 0, 0, 0x04000004, 9, 2, 0, 0x04060103, 9, 0,
        ])?;
        s.put(0x30000000, 2)?;
        p.step(&mut s)?;
        p.step(&mut s)?;
        assert_eq!(s.pj.playback.objects[&9].current(), Some("b.mvi"));
        p.step(&mut s)?;
        let old = s.pj.playback.objects[&9].revision;
        assert_eq!(s.pj.playback.objects[&9].current(), Some("c.mvi"));
        p.step(&mut s)?;
        assert!(s.pj.playback.objects[&9].revision > old);
        s.pj = serde_json::from_slice(&serde_json::to_vec(&s.pj)?)?;
        p.step(&mut s)?;
        let m = &s.pj.playback.objects[&9];
        assert_eq!((m.current(), m.marker), (Some("a.mvi"), 2));
        assert!(matches!(p.step(&mut s)?, Output::Picture(9, _)));
        assert!(s.pj.playback.objects.is_empty());
        p.step(&mut s)?;
        assert_eq!(s.ints[&0x40000000], 47);
        Ok(())
    }
    #[test]
    fn pj_playback_wrong_class_is_inert_but_still_evaluates_all_operands() -> Result<()> {
        let (p, mut s) = program(&[
            0x04060103, 3, 1, 0x04060304, 3, 2, 99, 0x04060304, 3, 0, 0x80000000,
        ])?;
        s.scene.set_sprite(3, 12, 16);
        p.step(&mut s)?;
        p.step(&mut s)?;
        assert_eq!(s.pc, 60);
        assert!(p.step(&mut s).is_err());
        assert_eq!(s.scene.sprites[&3].pose[..2], [12, 16]);
        assert_eq!(s.ints[&0x40000000], 47);
        Ok(())
    }
    #[test]
    fn pj_playback_list_bounds_missing_and_unoccupied_index() -> Result<()> {
        let (mut p, mut s) = list_program(&[0x04000004, 6, 1, 0])?;
        p.playlists.0.clear();
        assert!(
            p.step(&mut s)
                .err()
                .context("expected missing list")?
                .to_string()
                .contains("clips.lst")
        );
        let mut bytes = playlist();
        bytes[20..24].copy_from_slice(&33u32.to_le_bytes());
        assert!(clips(&bytes).is_err());
        assert!(clips(&playlist()[..130]).is_err());
        let (p, mut s) = list_program(&[
            0x04000004, 6, 1, 0, 0x04060304, 6, 32, 0, 0x04060304, 6, 8, 0,
        ])?;
        p.step(&mut s)?;
        assert!(p.step(&mut s).is_err());
        assert_eq!(s.pj.playback.objects[&6].current(), Some("a.mvi"));
        p.step(&mut s)?;
        assert_eq!(s.pj.playback.objects[&6].current(), None);
        Ok(())
    }
    #[test]
    fn pj_playback_compiled_single_movie_uses_layer_not_draw_group() -> Result<()> {
        let (p, mut s) = program(&[0x04000004, 5, 1, 0, 0x04060103, 5, 0])?;
        let mut data = b"PJGraphicDef".to_vec();
        data.extend(1u32.to_le_bytes());
        data.resize(16 + 5752, 0);
        let row = &mut data[16..];
        row[4..8].copy_from_slice(&0x20000000u32.to_le_bytes());
        row[68..74].copy_from_slice(b"screen");
        row[100..105].copy_from_slice(b"m.mvi");
        row[5676..5680].copy_from_slice(&1u32.to_le_bytes());
        let p = p.definitions(&data)?;
        p.step(&mut s)?;
        assert_eq!(s.pj.playback.objects[&5].remaining, -1);
        p.step(&mut s)?;
        assert_eq!(s.pj.playback.objects[&5].current(), None);
        Ok(())
    }
}
