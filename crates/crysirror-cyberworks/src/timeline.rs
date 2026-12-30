// SPDX-License-Identifier: MPL-2.0
//! Native m0 ten-millisecond cel timeline. 4760D0 reads eight integers
//! per visible layer and five per terminal action. 476900 indexes complete
//! frames by elapsed time. 469CF0 commits the terminal actions on skip too.
use super::*;
use crysirror_resource::io::read_all_checked;
use std::collections::{BTreeMap, BTreeSet};

type Cel = [i32; 8];
type Finish = [i32; 5];
struct Sequence {
    frames: Vec<Box<[Cel]>>,
    finish: Vec<Finish>,
}

fn row<const N: usize>(data: &mut &[u8]) -> Result<[i32; N]> {
    let mut values = [0; N];
    for n in &mut values {
        let (b, tail) = data
            .split_first_chunk::<4>()
            .context("truncated m0 field")?;
        *n = i32::from_le_bytes(*b);
        *data = tail;
    }
    Ok(values)
}

impl Sequence {
    fn parse(data: &[u8]) -> Result<Self> {
        Self::for_profile(data, false)
    }
    fn for_profile(mut data: &[u8], legacy: bool) -> Result<Self> {
        ensure!(data.len() <= 8 << 20, "oversized m0 sequence");
        let [ms, count] = row(&mut data)?;
        ensure!(
            (1..=100000).contains(&count) && count * 10 == ms,
            "invalid m0 clock"
        );
        let mut frames = Vec::with_capacity(count as usize);
        for i in 1..=count {
            let [t, n] = row(&mut data)?;
            ensure!(
                t == i * 10 && (0..=512).contains(&n),
                "invalid m0 frame {i}"
            );
            let mut cels = Vec::with_capacity(n as usize);
            for _ in 0..n {
                // 2005 stores no explicit per-cel draw order. Keep the
                // serialized frame order for those layers.
                let cel: Cel = if legacy {
                    let [slot, frame, opacity, x, y, a, b] = row(&mut data)?;
                    [slot, frame, opacity, x, y, a, b, cels.len() as i32]
                } else {
                    row(&mut data)?
                };
                ensure!(cel[0] >= 0 && (0..=255).contains(&cel[2]), "invalid m0 cel");
                cels.push(cel);
            }
            frames.push(cels.into_boxed_slice());
        }
        let [count] = row(&mut data)?;
        ensure!((0..=4096).contains(&count), "invalid terminal action count");
        let mut finish = Vec::new();
        for _ in 0..count {
            let action: Finish = row(&mut data)?;
            ensure!(action[0] >= 0, "invalid m0 terminal layer");
            finish.push(action);
        }
        ensure!(data.is_empty(), "trailing m0 data");
        Ok(Self { frames, finish })
    }
}

#[cfg(test)]
pub(super) fn validate_2005(data: &[u8]) -> Result<(usize, usize)> {
    let s = Sequence::for_profile(data, true)?;
    Ok((s.frames.len(), s.frames.iter().map(|f| f.len()).sum()))
}

pub(super) fn validate(data: &[u8]) -> Result<usize> {
    Ok(Sequence::parse(data)?.frames.len())
}

enum Picture {
    Static(String, [u32; 2]),
    Animated(profile2005::Animation),
}

pub(super) struct Playback {
    sequence: Sequence,
    pictures: BTreeMap<(i32, i32), Picture>,
    final_cels: Vec<Cel>,
    playing: BTreeSet<i32>,
    start: Option<u64>,
    shown: Option<usize>,
}
impl Player {
    pub(super) fn timeline(&mut self, h: &mut dyn HostServices, number: i32) -> Result<()> {
        let table = self
            .config
            .timelines
            .get(usize::try_from(number)?)
            .context("unknown m0 timeline")?;
        let base = self.config.scripts.clone();
        let path = VfsPath::new(Mount::Asset, &format!("{base}/{table}.dat"))?;
        let pictures = self.config.picture_root()?.to_owned();
        let picture_ids = self.picture_ids.clone();
        let store = h.storage(self.id)?;
        let ids = self.config.layers.clone();
        let legacy = self.config.profile == "2005";
        let sprites = self.config.sprites.clone();
        let saved = self.stage.saved;
        self.state = State::PreparingTimeline(self.pool.spawn(move |cancel| {
            let read = |path: &VfsPath, limit| {
                read_all_checked(store.open_asset(path)?.as_ref(), limit, &|| cancel.check())
            };
            let sequence = Sequence::for_profile(&read(&path, 8 << 20)?, legacy)?;
            let mut uses = BTreeSet::new();
            for cel in sequence.frames.iter().flat_map(|f| f.iter()) {
                ensure!(cel[5] == 0 && cel[6] == 0, "unsupported m0 cel variant");
                uses.insert((cel[0], cel[1]));
                ensure!(uses.len() <= 4096, "timeline image budget");
            }
            for &[slot, frame, _, action, flags] in &sequence.finish {
                ensure!(
                    (0..=2).contains(&action) && flags == 0,
                    "unsupported m0 terminal action"
                );
                if action != 1 {
                    uses.insert((slot, frame));
                }
            }
            let mut cache = BTreeMap::new();
            let mut final_cels = Vec::new();
            let mut previous = None;
            for (slot, frame) in uses {
                cancel.check()?;
                if !previous.as_ref().is_some_and(|(s, _)| *s == slot) {
                    let id = ids.get(slot as usize).context("unknown m0 layer")?;
                    let path = VfsPath::new(Mount::Asset, &format!("{base}/{id}.dat"))?;
                    let def = stage::Definition::for_profile(&read(&path, 1 << 20)?, legacy)?;
                    previous = Some((slot, def));
                }
                let def = &previous.as_ref().context("missing m0 table")?.1;
                let picture = if legacy && let Some(index) = def.sprite(frame) {
                    Picture::Animated(profile2005::animation(
                        store.as_ref(),
                        &pictures,
                        &picture_ids,
                        &sprites,
                        index,
                        &|| cancel.check(),
                    )?)
                } else {
                    let source = stage::picture_id(&picture_ids, def.resolve(frame)?)?;
                    let (path, size) = stage::picture(store.as_ref(), &pictures, source)?;
                    Picture::Static(path, size)
                };
                cache.insert((slot, frame), picture);
                for &[s, f, point, action, _] in &sequence.finish {
                    if (slot, frame) == (s, f) && action != 1 {
                        let [x, y, z] = def.point(point, &saved)?;
                        final_cels.push([slot, frame, 255, x, y, 0, 0, z]);
                    }
                }
            }
            Ok(Playback {
                sequence,
                pictures: cache,
                final_cels,
                playing: BTreeSet::new(),
                start: None,
                shown: None,
            })
        })?);
        Ok(())
    }
}

impl Playback {
    pub fn update(
        &mut self,
        h: &mut dyn HostServices,
        id: ClientId,
        stage: &mut stage::Stage,
        skip: bool,
    ) -> Result<bool> {
        let now = h.now_ms();
        let index = (now.saturating_sub(*self.start.get_or_insert(now)) / 10) as usize;
        let ending = skip || index >= self.sequence.frames.len();
        if !ending && self.shown == Some(index) {
            return Ok(false);
        }
        self.shown = Some(index);
        let rows = if ending {
            self.final_cels.as_slice()
        } else {
            &self.sequence.frames[index]
        };
        let mut ops = Vec::new();
        if ending {
            for &[slot, _, _, action, _] in &self.sequence.finish {
                if action == 1 {
                    self.playing.insert(slot);
                }
            }
        }
        let mut present = BTreeSet::new();
        for &[slot, frame, a, x, y, _, _, z] in rows {
            let image = self
                .pictures
                .get(&(slot, frame))
                .context("unresolved m0 frame")?;
            let (asset, [w, height]) = match image {
                Picture::Static(path, size) => {
                    stage.legacy.forget(slot);
                    (path.clone(), *size)
                }
                Picture::Animated(anim) => {
                    let same = stage.current(slot) == frame;
                    stage
                        .legacy
                        .timeline(slot, [x, y, z], Some(anim), same, now)?
                        .context("missing m0 animation frame")?
                }
            };
            ops.push(json!({"op":"put","layer":{
                "id":slot+1,"order":[1,z],"rect":[x,y,w,height],"opacity":a,
                "visible":!stage.masked.contains(&z),"filter":stage.filter(),"paint":{"kind":"image","asset":asset}
            }}));
            present.insert(slot);
            stage.visible.insert(slot, (frame, [x, y, z]));
            stage.sources.insert(slot, (asset, [w, height]));
        }
        for &slot in self.playing.difference(&present) {
            if stage.visible.contains_key(&slot) {
                ops.push(json!({"op":"remove","id":slot+1}));
                stage.forget(slot);
            }
        }
        self.playing = present;
        stage::submit(h, id, ops)?;
        Ok(ending)
    }
}

#[cfg(test)]
mod legacy_tests {
    use super::*;
    #[test]
    fn seven_word_cels_preserve_order_and_terminal_actions() -> Result<()> {
        let bytes: Vec<_> = [
            10i32, 1, 10, 2, 9, 1, 0, -12, 30, 0, 0, 2, 3, 255, 40, 50, 0, 0, 1, 9, 1, -1, 1, 0,
        ]
        .into_iter()
        .flat_map(i32::to_le_bytes)
        .collect();
        let seq = Sequence::for_profile(&bytes, true)?;
        assert_eq!(seq.frames[0][0], [9, 1, 0, -12, 30, 0, 0, 0]);
        assert_eq!(seq.frames[0][1], [2, 3, 255, 40, 50, 0, 0, 1]);
        assert_eq!(seq.finish, [[9, 1, -1, 1, 0]]);
        assert!(Sequence::parse(&bytes).is_err());
        assert!(Sequence::for_profile(&bytes[..bytes.len() - 4], true).is_err());
        Ok(())
    }
}
