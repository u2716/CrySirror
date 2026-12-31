// SPDX-License-Identifier: MPL-2.0
//! LYRSADV 41D456 / 41D524: ANM2 and ANM4 have six and ten entry
//! offsets respectively. 420440 selects a PC, then uses the same
//! 4200F0 / 41F190 scheduler as a normal graphic (including forks).
use super::*;

#[derive(Clone, Serialize, Deserialize)]
pub(in crate::pajamas) struct Program {
    // Bounded bytecode only. Keep a single resource directory and never
    // fetch it from the VFS on input. Live tracks reside in Objects.
    data: Vec<u8>,
    #[serde(default)]
    parallel: Vec<Vec<u8>>,
    pivot: [f32; 2],
    undo: Option<(Visual, i32)>,
}

impl Program {
    pub(in crate::pajamas) fn decode(data: &[u8], pivot: [f32; 2]) -> Result<Self> {
        ensure!(data.len() <= 65536, "menu program too large");
        let p = Self {
            data: data.to_vec(),
            parallel: Vec::new(),
            pivot,
            undo: None,
        };
        p.check()?;
        Ok(p)
    }

    pub(in crate::pajamas) fn bytes(&self) -> usize {
        self.parallel
            .iter()
            .fold(self.data.len(), |sum, p| sum.saturating_add(p.len()))
    }

    pub(in crate::pajamas) fn add(&mut self, data: &[u8]) -> Result<()> {
        ensure!(self.parallel.len() < 9, "menu track limit");
        let track = Self::decode(data, self.pivot)?;
        self.parallel.push(track.data);
        Ok(())
    }

    pub(in crate::pajamas) fn check(&self) -> Result<()> {
        ensure!(
            self.parallel.len() < 10
                && self.pivot.iter().all(|x| x.abs() <= 65536.)
                && self.undo.as_ref().is_none_or(|(v, _)| v.finite()),
            "invalid menu program"
        );
        for data in std::iter::once(&self.data).chain(self.parallel.iter()) {
            ensure!(data.len() <= 65536, "menu program too large");
            for i in 0..Self::count(data)? {
                Self::cursor(data, i)
                    .with_context(|| format!("invalid menu animation entry {i}"))?;
            }
        }
        Ok(())
    }

    fn count(data: &[u8]) -> Result<usize> {
        if data.starts_with(b"ANM2") {
            Ok(6)
        } else if data.starts_with(b"ANM4") {
            Ok(10)
        } else {
            bail!("unknown menu animation header")
        }
    }

    fn cursor(data: &[u8], index: usize) -> Result<Cursor> {
        let n = Self::count(data)?;
        ensure!(index < n, "invalid menu entry");
        let dir = 8 + n * 4;
        let count = word(data, 4)? as usize;
        ensure!(count <= 16, "too many menu resources");
        let start = word(data, 8 + index * 4)? as usize;
        let end = if index + 1 == n {
            data.len()
        } else {
            word(data, 12 + index * 4)? as usize
        };
        ensure!(
            dir + count * 32 <= start
                && start < end
                && end <= data.len()
                && start % 4 == 0
                && end % 4 == 0,
            "invalid menu entry bounds"
        );
        // The ordinary parser needs a single start/end pair before the
        // resource table. Branches stay relative to this entry (41F1C7).
        let pc = 16 + 32 * count;
        let mut view = Vec::with_capacity(pc + end - start);
        view.extend_from_slice(b"ANM1");
        view.extend(
            [count, pc, pc + end - start]
                .into_iter()
                .flat_map(|v| (v as u32).to_le_bytes()),
        );
        view.extend_from_slice(&data[dir..dir + count * 32]);
        view.extend_from_slice(&data[start..end]);
        let c = Cursor::decode(&view, false, true)?;
        for op in &c.ops {
            match op {
                Op::Origin(x, y) => ensure!(
                    (0..16384).contains(x) && (0..16384).contains(y),
                    "bad menu origin"
                ),
                Op::Stop
                | Op::Delay(_)
                | Op::Fade(..)
                | Op::Jump(_)
                | Op::Fork(..)
                | Op::Frame
                | Op::Advance
                | Op::Visible(_)
                | Op::Attach(..)
                | Op::Clear
                | Op::Move(..)
                | Op::Tween(Tween::Scale(_), _)
                | Op::Sound(..) => (),
                _ => bail!("unsupported menu graphic command"),
            }
        }
        Ok(c)
    }

    pub(in crate::pajamas) fn play(
        &mut self,
        s: &mut State,
        slot: i32,
        entry: usize,
    ) -> Result<()> {
        // 4204B2..4204DA: checked 7..10 use slots 6..9 if present;
        // ANM2 falls back to the corresponding ordinary event.
        let select = |data: &[u8]| {
            let index = if entry >= 6 && Self::count(data)? == 6 {
                entry - 5
            } else {
                entry
            };
            Self::cursor(data, index)
        };
        let mut cursor = select(&self.data)?;
        // 436D20 walks ten animation slots. Each uses its own code and
        // resources. Resolve the names first, then place their PCs in the
        // common cursor list ahead of any fork made during the first tick.
        for data in &self.parallel {
            let mut next = select(data)?;
            let base = cursor.ops.len();
            ensure!(base + next.ops.len() <= 16384, "menu command budget");
            for op in &mut next.ops {
                if let Op::Jump(t) | Op::Fork(t, _) = op {
                    *t += base;
                }
            }
            cursor.ops.extend(next.ops);
            cursor.branches.push_back(Track {
                entry: base,
                next: base,
                ..Default::default()
            });
        }
        let pj = &mut s.pj;
        ensure!(
            s.scene.sprites.contains_key(&slot),
            "menu graphic disappeared"
        );
        ensure!(
            pj.object_anim.playing.contains_key(&slot) || pj.object_anim.playing.len() < LIMIT,
            "menu graphic cursor capacity"
        );
        // 4201E0 drops every live cursor; 41DA30 / 41D650 accumulate
        // inverse deltas including a partly completed tween. 41D710
        // applies those only for transient events (+324 == 2). Crops,
        // child graphics and fired sounds are not part of this rollback.
        let visual = |pj: &Settings| {
            pj.object_anim
                .visual
                .get(&slot)
                .cloned()
                .unwrap_or_default()
        };
        let alpha = |pj: &Settings, scene: &Scene| {
            pj.alpha
                .get(&slot)
                .copied()
                .unwrap_or(scene.sprites[&slot].pose[4])
        };
        if let Some((base, opacity)) = self.undo.take() {
            let cur = visual(pj);
            let d = Visual {
                xy: std::array::from_fn(|i| base.xy[i] - cur.xy[i]),
                scale: std::array::from_fn(|i| base.scale[i] - cur.scale[i]),
                ..Default::default()
            };
            if d.xy != [0.; 2] || d.scale != [0.; 2] {
                pj.apply_object_delta(&mut s.scene, slot, d)?;
            }
            let diff = opacity.saturating_sub(alpha(pj, &s.scene));
            pj.object_alpha(&mut s.scene, slot, diff);
        }
        pj.object_anim.visual.entry(slot).or_default().pivot = self.pivot;
        if entry >= 2 {
            self.undo = Some((visual(pj), alpha(pj, &s.scene)));
        }
        pj.object_anim.playing.insert(slot, cursor);
        Ok(())
    }
}
