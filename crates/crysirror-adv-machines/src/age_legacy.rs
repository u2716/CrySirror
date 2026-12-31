// SPDX-License-Identifier: MPL-2.0
//! SYS3087 binds sound handlers at run time. Its mode selectors are profile
//! settings, independent of the later volume mixer and of the current save.
use super::*;

#[derive(Default, Clone, Copy, Serialize, Deserialize)]
#[repr(i32)]
enum Effects {
    Off,
    #[default]
    DirectSound,
    WaveOut,
}
#[derive(Default, Clone, Copy, Serialize, Deserialize)]
#[repr(i32)]
enum Source {
    Off,
    #[default]
    Disc,
    Midi,
}

#[derive(Default, Serialize, Deserialize)]
pub(crate) struct Modes {
    effects: Effects,
    // None for later engines, which must still use their own catalog music.
    source: Option<Source>,
}
impl Modes {
    pub(crate) fn disc(&self) -> bool {
        matches!(self.source, Some(Source::Disc))
    }
    pub(crate) fn midi(&self) -> bool {
        matches!(self.source, Some(Source::Midi))
    }
    pub(crate) fn wave_out(&self) -> bool {
        matches!(self.effects, Effects::WaveOut)
    }
}

// Host convention for a user-supplied local audio track. Track numbers are
// MCI TMSF numbers, including the initial data track. Never substitute a
// SYS4 BGM file. No mounted audio is the failed cd_open case at 0x41d830.
pub(crate) fn disc_track(fs: &dyn ClientStorage, track: u32) -> Result<Option<Arc<[u8]>>> {
    if !(2..=99).contains(&track) {
        return Ok(None);
    }
    for ext in ["wav", "ogg"] {
        let path = VfsPath::new(Mount::Asset, &format!("DiscMusic/Track{track:02}.{ext}"))?;
        match fs.open_asset(&path) {
            Ok(reader) => {
                return Ok(Some(
                    crysirror_resource::io::read_all(&*reader, MAX_FILE)?.into(),
                ));
            }
            Err(crysirror_core::Error::NotFound) => continue,
            Err(e) => return Err(e.into()),
        }
    }
    Ok(None)
}

impl Catalog {
    pub(crate) fn movie_by_name(
        &self,
        fs: &dyn ClientStorage,
        module: u32,
    ) -> Result<Arc<dyn crysirror_core::service::AssetReader>> {
        // A direct open must neither use the archive's name nor transiently
        // add the movie to the opened set (which other workers can inspect).
        let name = self.member_name(module)?;
        let actual = fs
            .list(Mount::Asset, "")?
            .into_iter()
            .find(|v| v.eq_ignore_ascii_case(&name))
            .with_context(|| format!("missing SYS3 movie {name}"))?;
        let reader = fs.open_asset(&VfsPath::new(Mount::Asset, &actual)?)?;
        let mut prefix = [0; 4];
        read_exact_at(&*reader, 0, &mut prefix)?;
        ensure!(
            matches!(prefix, [0, 0, 1, 0xba | 0xb3]),
            "SYS3 movie {module}: expected MPEG"
        );
        Ok(reader)
    }
}

impl Script {
    pub(super) fn legacy_op(&self, s: &mut State, op: u32, a: [Arg; 11]) -> Result<Output> {
        if op == 0x1c0 {
            // 3.09H 0x419930 opens by name. 3.24 and later catalog opens
            // also update the persistent record queried by 0x19d.
            let by_name = match &self.bytes[..7] {
                b"SYS3309" | b"SYS3321" => true,
                b"SYS3288" | b"SYS3324" | b"SYS3335" => false,
                _ => bail!("unsupported AGE 0x1c0 revision"),
            };
            return Ok(Output::SurfaceMovie(crate::player::MovieSpec {
                slot: 2,
                file: self.num(s, a[0])? as u32,
                flags: 0x20006, // music, skippable, retain final frame
                legacy_by_name: Some(by_name),
                modal: true,
                delay: 0,
                seek: 0,
            }));
        }
        ensure!(
            self.bytes.starts_with(b"SYS3087"),
            "unsupported AGE audio selector {op:#x} outside SYS3087"
        );
        match op {
            0xb4 | 0xb5 | 0xb6 | 0xba => {
                let channel = self.num(s, a[usize::from(op == 0xb4)])? as u32;
                ensure!(channel < 10, "unsupported SYS3087 audio channel {channel}");
                match op {
                    0xb4 => {
                        let resource = self.num(s, a[0])? as u32;
                        s.age.sounds.insert(channel, resource);
                        return Ok(Output::ResetSfx(channel));
                    }
                    0xb6 => {
                        s.age.sounds.remove(&channel);
                        return Ok(Output::ResetSfx(channel));
                    }
                    _ if !matches!(s.age.read.legacy.effects, Effects::Off)
                        && s.age.sounds.contains_key(&channel) =>
                    {
                        return Ok(Output::StartSfx(channel, op == 0xba));
                    }
                    _ => return Ok(Output::Continue),
                }
            }
            0xbb => {
                // 0x405d20 tears down both players even on a same-mode set.
                // The ten resource IDs at ctx+0x6c270 outlive this teardown.
                let effects = match self.num(s, a[0])? {
                    0 => Effects::Off,
                    1 => Effects::DirectSound,
                    2 => Effects::WaveOut,
                    _ => return Ok(Output::Continue),
                };
                s.age.read.legacy.effects = effects;
                s.age.read.dirty = true;
                return Ok(Output::ReloadLegacySounds);
            }
            0xbd | 0xbe => {
                let modes = &s.age.read.legacy;
                let value = if op == 0xbd {
                    modes.effects as i32
                } else {
                    // 0x41dba0 defaults Music to internal mode 0, CD.
                    modes.source.unwrap_or_default() as i32
                };
                s.put(self.key(a[0], false)?, value)?;
                return Ok(Output::Continue);
            }
            0xbc => {
                let mode = match self.num(s, a[0])? {
                    0 => Source::Off,
                    1 => Source::Disc,
                    2 => Source::Midi,
                    n => {
                        // 0x40f1c0 returns without advancing. Report the stall
                        // at the original PC instead of spinning the host.
                        s.pc -= 3;
                        bail!("SYS3087 music mode {n} stalls at {:#x}", s.pc)
                    }
                };
                s.age.read.legacy.source = Some(mode);
                s.age.read.dirty = true;
            }
            0xb7 | 0xb9 => {
                let track = self.num(s, a[0])? as u32;
                if track != 0 {
                    s.age.music.retained = track;
                }
            }
            0xb8 => return self.music_op(s, op, a),
            _ => bail!("invalid legacy audio op {op:#x}"),
        }
        // 0x405b30 always loops the retained track from the start, even
        // after a one-shot or a switch to the mode already in use.
        let source = *s.age.read.legacy.source.get_or_insert(Source::Disc);
        let music = &mut s.age.music;
        music.paused = false;
        music.active = (music.retained != 0 && !matches!(source, Source::Off))
            .then_some((music.retained, op != 0xb9));
        Ok(Output::Music(true))
    }
}

#[cfg(test)]
#[path = "age_legacy_tests.rs"]
mod tests;

// Arterial SYS4438 input_callback_tables_reset@0x405400, used by 0xfc
// and scene reset. A suspended caller's registrations are in the same
// native tables. The repeat mask, active scan, step ordinal, frame vectors,
// history boundary and window callbacks are separate fields.
pub(super) fn reset_key_jumps(s: &mut State) {
    s.age.controller.steps = 0;
    s.age.callbacks.table.clear();
    for frame in s.frames.iter_mut().chain(s.age.slots.values_mut()) {
        frame.callbacks.table.clear();
    }
}

impl Script {
    // SYS3087 0x40c750 substitutes operand_address_text@0x40c810 for
    // operand_text. The value being printed belongs to the guest. Rust's
    // sparse maps have no stable physical cell pointers and must never
    // expose a native address. Encode the VM's resolved (frame, bank, cell)
    // identity, reserving one 32 MiB address range per typed bank. A direct
    // cell and a reference to that cell therefore print the same address.
    pub(super) fn operand_address_text(&self, s: &State, a: Arg) -> Result<String> {
        let (bank, key) = match a.0 {
            3 | 9 => (1u32, self.key(a, false)?),
            4 | 10 => (2, self.float_key(a)?),
            5 | 11 => (3, self.key(a, true)?),
            _ => bail!("AGE address text requires an addressable cell"),
        };
        let index = key & !LOCAL;
        let frame = if key & LOCAL != 0 {
            // 0x08 switches to a numbered frame. Its locals survive return
            // at 0x02 and an ordinary call from there is its adjacent child.
            let depth = s.frames.len();
            let slot = s.age.active_slot().map(|n| n as usize).unwrap_or_else(|| {
                s.frames
                    .iter()
                    .rev()
                    .enumerate()
                    .find_map(|(i, f)| f.slot.map(|n| n as usize + i + 1))
                    .unwrap_or(depth)
            });
            slot + 1
        } else {
            0
        };
        ensure!(
            frame <= 40 && index < 1 << 23,
            "AGE address outside debug address space"
        );
        let group = 3 * frame as u32 + bank;
        Ok(format!("{:08X}", (group << 25) | (index << 2)))
    }
}
