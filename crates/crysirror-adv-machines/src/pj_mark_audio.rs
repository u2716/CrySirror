// SPDX-License-Identifier: MPL-2.0
//! Name-table audio cues are resolved at the instruction, independently
//! of the wait mark's texture list. Playback goes through player::start_sound.
use super::*;
use std::collections::BTreeMap;

#[derive(Clone, Serialize, Deserialize)]
pub(crate) enum Cue {
    Effect { secondary: bool },
    Voice { secondary: bool },
    Music { looping: bool, fade_ms: u32 },
}

pub(crate) fn decode(
    op: u32,
    body: &[u8],
    p: &mut usize,
    names: &BTreeMap<u32, String>,
) -> Result<Step> {
    let id = word(body, *p)?;
    *p += 4;
    let name = names
        .get(&id)
        .context("missing ANM1 audio name")?
        .to_owned();
    let cue = match op {
        // 40F3C7,41733D,41F531: allocate a new centered one-shot.
        // 41FD98 passes 1 as the secondary bus flag, not the loop bit.
        16 | 50 => Cue::Effect {
            secondary: op == 50,
        },
        // 417374 and 41F568 perform voice prefix matching. 41FBAA
        // uses the -2 selector and secondary gain, as in 4144DA.
        17 | 40 => Cue::Voice {
            secondary: op == 40,
        },
        // 417E09 / 41FCFC: 463510(name, loop), then 4635E0(ms).
        // Unlike the script form this does not write the saved FL id.
        46 => {
            let looping = word(body, *p)? != 0;
            let ms = word(body, *p + 4)? as i32;
            *p += 8;
            ensure!(ms >= 0, "negative ANM1 music fade");
            Cue::Music {
                looping,
                fade_ms: ms as u32,
            }
        }
        _ => anyhow::bail!("unsupported ANM1 cue {op}"),
    };
    Ok(Step::Sound(name, cue))
}

impl Cue {
    pub(crate) fn output(
        &self,
        name: &str,
        next: &mut u32,
        routes: &mut BTreeMap<u32, bool>,
    ) -> Result<Output> {
        Ok(match self {
            Cue::Effect { secondary } => {
                let slot = *next;
                ensure!(
                    slot <= i32::MAX as u32 && routes.len() < 4096,
                    "PJADV effect channel limit"
                );
                // Same sequence as 05010004. Channel 6 is reserved for
                // the secondary voice. No script return register is set.
                let channel = if slot < 4 { slot + 2 } else { slot + 3 };
                *next = if slot == i32::MAX as u32 { 9 } else { slot + 1 };
                routes.insert(channel, *secondary);
                Output::Pan(channel, name.to_owned(), false, 0)
            }
            Cue::Voice { secondary } => {
                Output::Audio(if *secondary { 6 } else { 1 }, name.to_owned(), false)
            }
            Cue::Music { looping, fade_ms } => {
                Output::PjMusic(0, name.to_owned(), *looping, *fade_ms)
            }
        })
    }
}

impl Mark {
    pub(crate) fn take_audio(
        &mut self,
        next: &mut u32,
        routes: &mut BTreeMap<u32, bool>,
    ) -> Result<Vec<Output>> {
        let mut out = Vec::with_capacity(self.sounds.len());
        for pc in self.sounds.drain(..) {
            let Some(Step::Sound(name, cue)) = self.code.get(pc) else {
                anyhow::bail!("invalid ANM1 cue reference")
            };
            out.push(cue.output(name, next, routes)?);
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn program(words: &[u32], tag: u8) -> Result<Mark> {
        let mut bytes = b"ANM1".to_vec();
        for v in [1, 48, 48 + 4 * words.len() as u32] {
            bytes.extend(v.to_le_bytes());
        }
        bytes.push(tag);
        bytes.extend(b"cue.ogg");
        bytes.resize(48, 0);
        bytes.extend(words.iter().flat_map(|v| v.to_le_bytes()));
        let mut m = Mark::read_bound(
            &bytes,
            [0; 2],
            Atlas::parse(Some("sheet.epa"), Some("0,0,8,8"), Some("0,0"))?,
        )?;
        assert_eq!(m.images().len(), 1);
        assert_eq!(m.images()[0].0, "sheet.epa");
        m.images()[0].1 = [16, 16];
        Ok(m)
    }

    #[test]
    fn pj_mark_audio_one_shots_share_effect_allocator_across_snapshot() -> Result<()> {
        let mut m = program(&[16, 3, 50, 3, 17, 3, 40, 3, 46, 3, 1, 250, 0], 0x13)?;
        let mut routes = BTreeMap::new();
        let mut next = 3;
        assert!(m.valid());
        assert!(!m.tick(17));
        let mut m: Mark = serde_json::from_slice(&serde_json::to_vec(&m)?)?;
        assert!(m.valid());
        assert!(
            matches!(m.take_audio(&mut next,&mut routes)?.as_slice(),[Output::Pan(5,n,false,0)] if n=="cue.ogg")
        );
        assert!(m.take_audio(&mut next, &mut routes)?.is_empty());
        m.tick(17);
        assert!(
            matches!(m.take_audio(&mut next,&mut routes)?.as_slice(),[Output::Pan(7,n,false,0)] if n=="cue.ogg")
        );
        assert_eq!(routes, BTreeMap::from([(5, false), (7, true)]));
        for channel in [1, 6] {
            m.tick(17);
            assert!(
                matches!(m.take_audio(&mut next,&mut routes)?.as_slice(),[Output::Audio(ch,n,false)] if n=="cue.ogg" && *ch==channel)
            );
        }
        m.tick(17);
        assert!(
            matches!(m.take_audio(&mut next,&mut routes)?.as_slice(),[Output::PjMusic(0,n,true,250)] if n=="cue.ogg")
        );
        assert_eq!(next, 5);
        m.reset();
        assert!(m.take_audio(&mut next, &mut routes)?.is_empty());
        Ok(())
    }

    #[test]
    fn pj_mark_named_resources_require_real_entries_and_valid_music_operands() -> Result<()> {
        assert!(program(&[16, 2], 0x23).is_err());
        assert!(program(&[17, 3], 0x33).is_err());
        assert!(program(&[46, 3, 1], 0x23).is_err());
        assert!(program(&[46, 3, 0, u32::MAX], 0x23).is_err());
        let mut m = program(&[46, 3, 0, 30, 0], 0x23)?;
        m.tick(17);
        assert!(matches!(
            m.take_audio(&mut 0, &mut BTreeMap::new())?.as_slice(),
            [Output::PjMusic(0, _, false, 30)]
        ));
        Ok(())
    }

    #[test]
    fn pj_mark_parallel_audio_fires_in_parent_then_child_order() -> Result<()> {
        // Child starts at byte 28. 29 keeps dispatching the parent first.
        let mut m = program(&[29, 28, 16, 3, 5, 34, 0, 50, 3, 0], 0x13)?;
        let mut routes = BTreeMap::new();
        let mut next = 0;
        m.advance_checked(17, &mut (1, 1), 17)?;
        assert!(matches!(
            m.take_audio(&mut next, &mut routes)?.as_slice(),
            [Output::Pan(2, _, false, 0), Output::Pan(3, _, false, 0)]
        ));
        assert_eq!(routes, BTreeMap::from([(2, false), (3, true)]));
        m.advance_checked(17, &mut (1, 1), 34)?;
        assert!(m.take_audio(&mut next, &mut routes)?.is_empty());
        Ok(())
    }
}
