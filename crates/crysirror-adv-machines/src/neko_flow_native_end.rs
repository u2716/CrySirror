// SPDX-License-Identifier: MPL-2.0
//! ADVScript2 switch after the seventh episode. Each script edge records
//! the return case actually written by the player, including sparse keys.
use super::*;

pub(super) const CHAPTERS: [usize; 16] = [
    148, 167, 187, 200, 211, 223, 231, 244, 252, 259, 266, 276, 287, 292, 300, 312,
];

#[derive(Clone, Copy)]
pub(crate) enum Test {
    Flag(u32),
    Either26Or27,
    Replay,
    Cleared(usize),
}
impl Test {
    pub(crate) fn met(self, chapter: &Chapter) -> bool {
        let set = |id| chapter.flags.get(&id).copied().unwrap_or_default() != 0;
        match self {
            Self::Flag(id) => set(id),
            Self::Either26Or27 => set(26) || set(27),
            Self::Replay => set(31) && set(20) && chapter.has_clear(),
            Self::Cleared(i) => chapter.clears[i],
        }
    }
}
fn decide(test: Test, pass: Route, fail: Route) -> Route {
    Route::Decide(test, Box::new([pass, fail]))
}
impl Cases<'_> {
    pub(super) fn tail_jump(&self, p: usize) -> Option<usize> {
        if self.text.get(p) == Some(&0xeb) {
            (p + 2).checked_add_signed(*self.text.get(p + 1)? as i8 as isize)
        } else {
            self.jump(p)
        }
    }
    fn terminal(&self, p: usize, slot: usize, progress: usize, sparse: bool) -> Option<Route> {
        let b = self.text.get(p..p + 0xcb)?;
        let fade = (self.call)((self.offset)(106)? + 0x10)?;
        let delta = if sparse { 14 } else { 0 };
        if ![9, 0x1e, 0x37]
            .into_iter()
            .all(|i| word(b, i + 1).ok() == Some(1000))
            || b[14..16] != [0x6a, 0]
            || b[0x23..0x29] != [0xbd, 1, 0, 0, 0, 0x55]
            || b[0x3c] != 0x55
            || ![0x10, 0x29, 0x3d]
                .into_iter()
                .all(|o| (self.call)(p + o) == Some(fade))
            || (!sparse && b[0x74..0x7c] != [0x6a, 60, 0x55, 0xb8, 16, 0, 0, 0])
            || (sparse && (b[0x7a..0x7c] != [0x6a, 16] || b[0x87..0x8a] != [0x6a, 60, 0x55]))
            || word(b, 0x8d + delta).ok()? != u32::MAX
            || word(b, 0xab + delta).ok()? != 0x1c48 + progress as u32 * 4
            || word(b, 0xb4 + delta).ok()? != [0x1d88, 0x1d90, 0x1d94, 0x1d98, 0x1d9c, 0x1d8c][slot]
            || self.jump(p + 0xb8 + delta)? != self.a + 0x6dd7
        {
            return None;
        }
        Some(Route::Clear(slot, progress))
    }
    pub(super) fn last_chapters(&self, tail: &str) -> Option<Links> {
        let p = self.offset;
        let d = |a| word(self.text, a).ok();
        let simple = |a| self.plain(a, a + 0x30);
        let plain = |i| simple(p(i)?);
        let mut edges = vec![(tail.to_owned(), 147)];
        let mut cases = BTreeMap::new();
        for i in CHAPTERS {
            let r = self.episode(i)?;
            let Route::Episode(_, _, path, _) = &r else {
                return None;
            };
            edges.push((path.clone(), i + 2));
            cases.insert(i, r);
        }
        for range in [
            150..=157,
            159..=159,
            161..=162,
            164..=164,
            171..=172,
            174..=175,
            177..=180,
            182..=184,
            190..=190,
            192..=192,
            194..=194,
            196..=198,
            202..=210,
            213..=219,
            221..=221,
            225..=230,
            233..=239,
            241..=242,
            246..=251,
            254..=257,
            261..=265,
            268..=272,
            274..=274,
            278..=279,
            281..=285,
            289..=289,
            294..=299,
            302..=303,
            305..=306,
            308..=311,
            316..=316,
            318..=318,
            320..=321,
        ] {
            for i in range {
                let name = plain(i)?;
                edges.push((name.clone(), i + 1));
                cases.insert(i, Route::Next(name));
            }
        }
        if self.body(147)?.get(..0x18)? != self.body(110)?.get(..0x18)?
            || d(p(147)? + 0x1b)? != 167
            || d(p(147)? + 0x2e)? != 148
            || p(166)? != p(186)?
            || d(p(186)? + 5)? != 187
        {
            return None;
        }
        cases.insert(
            147,
            Route::Fork(Box::new([self.episode(148)?, self.episode(167)?])),
        );
        // Conditional reentry into the dispatcher (61D410).
        for (i, fields) in [
            (
                158,
                &[
                    (2, 0x320),
                    (15, 159),
                    (0x1f, 0x310),
                    (0x2a, 161),
                    (0x3b, 164),
                ][..],
            ),
            (176, &[(2, 0x31c), (15, 177), (0x20, 182)]),
            (
                191,
                &[
                    (2, 0x320),
                    (0x63, 0x310),
                    (0x6d, 0x314),
                    (0x7a, 196),
                    (0x8d, 192),
                ],
            ),
            (195, &[(2, 0x310), (15, 244), (0x20, 223)]),
            (199, &[(2, 0x318)]),
            (286, &[(0x4e, 292), (0x61, 287)]),
        ] {
            for &(off, value) in fields {
                if d(p(i)? + off)? != value {
                    return None;
                }
            }
        }
        let next = |i| plain(i).map(Route::Next);
        cases.insert(
            158,
            decide(
                Test::Flag(30),
                next(159)?,
                decide(Test::Flag(26), next(161)?, next(164)?),
            ),
        );
        cases.insert(176, decide(Test::Flag(29), next(177)?, next(182)?));
        for (i, to) in [(160, 165), (163, 165), (181, 185)] {
            if self.tail_jump(p(i)? + 0x2b)? != p(to)? + 0x2b {
                return None;
            }
            let name = self.path(p(i)?)?;
            edges.push((name.clone(), 187));
            cases.insert(i, Route::Next(name));
        }
        for i in [165, 185] {
            let name = self.explicit(p(i)?, i as u32 + 1)?;
            edges.push((name.clone(), 187));
            cases.insert(i, Route::Next(name));
        }
        let menu = self.select(169)?;
        for path in &menu.scripts {
            edges.push((path.clone(), 171));
        }
        cases.insert(169, Route::Select(menu));
        for (i, flag) in [(173, 32), (193, 26)] {
            if d(p(i)? + 2)? != 0x2a8 + 4 * flag
                || self.body(i)?.get(6..10)? != [0x85, 0xc0, 0x74, 0x30]
            {
                return None;
            }
            let names = [simple(p(i)? + 10)?, simple(p(i)? + 58)?];
            edges.extend(names.iter().map(|s| (s.clone(), i + 1)));
            cases.insert(i, Route::Nonzero(flag, names));
        }
        if self.body(189)?.get(..30)? != self.body(139)?.get(..30)? {
            return None;
        }
        let names = [simple(p(189)? + 0x4e)?, simple(p(189)? + 0x1e)?];
        edges.extend(names.iter().map(|s| (s.clone(), 190)));
        cases.insert(189, Route::Compare(Split::ChapterSeven, names));
        let name = self.explicit(p(191)? + 10, 276)?;
        edges.push((name.clone(), 276));
        cases.insert(
            191,
            decide(
                Test::Flag(30),
                Route::Next(name),
                decide(Test::Either26Or27, next(192)?, next(196)?),
            ),
        );
        cases.insert(
            195,
            decide(Test::Flag(26), self.episode(244)?, self.episode(223)?),
        );
        let arms = [
            self.explicit(p(199)? + 10, 200)?,
            self.explicit(p(199)? + 0x61, 259)?,
        ];
        edges.extend([(arms[0].clone(), 200), (arms[1].clone(), 259)]);
        cases.insert(199, Route::Nonzero(28, arms));
        for i in [280, 286] {
            let b = self.body(i)?;
            for (k, v) in [0x324, 0x2f8, 0x1d88, 0x1d90, 0x1d94, 0x1d98, 0x1d9c]
                .into_iter()
                .enumerate()
            {
                let off = k * 10 + if k < 2 { 2 } else { 5 };
                if word(b, off).ok()? != v
                    || b[off + 6] != if (2..6).contains(&k) { 0x75 } else { 0x74 }
                {
                    return None;
                }
            }
        }
        let l = simple(p(280)? + 0x49)?;
        let r = simple(p(280)? + 0x79)?;
        edges.extend([(l.clone(), 281), (r.clone(), 281)]);
        cases.insert(280, decide(Test::Replay, Route::Next(l), Route::Next(r)));
        cases.insert(
            286,
            decide(Test::Replay, self.episode(292)?, self.episode(287)?),
        );
        for (i, slot) in [(304, 3), (307, 2), (315, 2), (319, 2)] {
            if d(p(i)? + 5)? != 0x1d8c + 4 * slot as u32 || self.text.get(p(i)? + 11) != Some(&0x74)
            {
                return None;
            }
        }
        for (i, slot) in [(304, 3), (307, 2)] {
            if d(p(i)? + 0x42)? != i as u32 + 1 {
                return None;
            }
            let opt = simple(p(i)? + 13)?;
            edges.push((opt.clone(), i + 1));
            cases.insert(
                i,
                decide(Test::Cleared(slot), Route::Next(opt), next(i + 1)?),
            );
        }
        // Short branches on both sides of the common 623CE3 destructor.
        for (i, off, to) in [(314, 0, 315), (315, 0x60, 316)] {
            let a = p(i)? + off;
            if self.tail_jump(a + 0x2b)? != self.a + 0x6888 {
                return None;
            }
            let path = self.path(a)?;
            edges.push((path.clone(), to));
            let mut route = Route::Next(path);
            if i == 315 {
                let yes = self.path(p(i)? + 13)?;
                edges.push((yes.clone(), to));
                route = decide(Test::Cleared(2), Route::Next(yes), route);
            }
            cases.insert(i, route);
        }
        let yes = self.explicit(p(319)? + 13, 0x2850)?;
        let sparse = self.a + 0x6d78;
        if d(p(319)? + 0x69)? != 0x2850 || d(sparse + 0x5b)? != 320 {
            return None;
        }
        let join = self.path(sparse)?;
        edges.extend([(yes.clone(), 0x2850), (join.clone(), 320)]);
        cases.insert(
            319,
            decide(
                Test::Cleared(2),
                Route::Next(yes),
                Route::Next(join.clone()),
            ),
        );
        cases.insert(0x2850, Route::Next(join));
        // Four switch slots share 62234A. 258 and 290 have explicit return keys.
        let extra = self.explicit(p(258)?, 0x2813)?;
        edges.push((extra.clone(), 0x2813));
        cases.insert(258, Route::Next(extra));
        let la = self.a + 0x6d17;
        let min = self.a + 0x6c11;
        if d(la + 0x5b)? != 291 || d(p(290)? + 0x13)? != 0x2831 || d(min - 9)? != 0x2811 {
            return None;
        }
        edges.push((self.path(la)?, 291));
        edges.push((self.plain(min, min + 0x3b)?, 0x2812));
        for (i, episode) in [
            (220, 13),
            (240, 15),
            (273, 19),
            (317, 24),
            (290, 21),
            (0x2813, 17),
        ] {
            if i != 0x2813
                && (self.text.get(p(i)?..p(i)? + 9)? != [0x6a, 120, 0x6a, 1, 0xb8, 4, 0, 0, 0]
                    || (self.call)(p(i)? + 11)? != self.a.checked_sub(0x52b)?)
            {
                return None;
            }
            let name = match i {
                0x2813 => self.plain(min, min + 0x3b)?,
                290 => self.path(la)?,
                _ => plain(i + 1)?,
            };
            cases.insert(
                i,
                match roll::Assets::read(self, episode) {
                    Some(assets) => Route::Credits(assets, name),
                    None => Route::OuterScene(4),
                },
            );
        }
        for (i, slot, progress) in [
            (222, 1, 1),
            (243, 3, 2),
            (275, 2, 4),
            (291, 0, 0),
            (322, 5, 0),
            (0x2812, 4, 3),
        ] {
            cases.insert(
                i,
                self.terminal(
                    if i == 0x2812 { min + 0x3b } else { p(i)? },
                    slot,
                    progress,
                    i == 0x2812,
                )?,
            );
        }
        let mut links = Links::new();
        for (path, key) in edges {
            if links
                .insert(path.to_ascii_lowercase(), cases.get(&key)?.clone())
                .is_some()
            {
                return None;
            }
        }
        Some(links)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn terminal_flags_set_only_after_fades_and_replay_excludes_extra_clear() -> Result<()> {
        for (slot, progress) in [(1, 1), (3, 2), (4, 3), (2, 4), (0, 0), (5, 0)] {
            let mut s = State::default();
            let route = Route::Clear(slot, progress);
            s.neko.chapter.flags = BTreeMap::from([(31, 1), (20, 1)]);
            for _ in 0..3 {
                assert!(matches!(route.finish(&mut s)?, Output::StopGroup(_, 1000)));
                assert!(!s.neko.chapter.has_clear());
                assert!(!s.neko.chapter.extra_clear);
            }
            assert!(matches!(route.finish(&mut s)?, Output::Frame));
            assert_eq!(s.neko.chapter.extra_clear, slot == 5);
            assert_eq!(s.neko.chapter.clears, std::array::from_fn(|i| i == slot));
            assert_eq!(
                s.neko.chapter.progress,
                std::array::from_fn(|i| i == progress)
            );
            // 405928..405933 clears this run's flag bank at the
            // ending. A replay still needs both choices in the new run.
            assert!(s.neko.chapter.flags.is_empty());
            assert!(!Test::Replay.met(&s.neko.chapter));
            s.neko.chapter.flags.insert(31, 1);
            assert!(!Test::Replay.met(&s.neko.chapter));
            s.neko.chapter.flags.insert(20, 1);
            assert_eq!(Test::Replay.met(&s.neko.chapter), slot != 5);
            s.neko.chapter.flags.remove(&20);
            assert!(!Test::Replay.met(&s.neko.chapter));
        }
        Ok(())
    }
    #[test]
    #[ignore = "requires the local 2007 player"]
    fn mounted_episode_nine_and_late_replay_gates() -> Result<()> {
        let exe = std::fs::read(std::env::var("NEKO_PLAYER_2007")?)?;
        let routes = opening(&PeData::parse(&exe)?)?
            .context("missing dispatch")?
            .chapter
            .context("missing chapter")?
            .episode;
        for (flag, name) in [(30, "004"), (26, "005"), (27, "005"), (28, "009")] {
            let mut s = State::default();
            s.neko.chapter.flags.insert(flag, 1);
            assert!(matches!(
                routes["scr/10.ep09/se_010_003.txt"].finish(&mut s)?,
                Output::EnterScript
            ));
            assert_eq!(
                s.neko.script,
                Some(format!("scr/10.EP09/se_010_{name}.txt"))
            );
        }
        for (unlocked, flag) in [(false, 220), (true, 221)] {
            let mut s = State::default();
            s.neko.chapter.flags = BTreeMap::from([(31, 1), (20, 1)]);
            s.neko.chapter.clears[2] = unlocked;
            assert!(matches!(
                routes["scr/15.ep10-la/se_016_003.txt"].finish(&mut s)?,
                Output::NekoChapter(_)
            ));
            assert_eq!(s.neko.chapter.flags[&flag], 1);
        }
        let Route::Select(branch) = &routes["scr/09.ep08-to/se_009_000.txt"] else {
            panic!("missing choice 169")
        };
        for (index, score) in [(0, 407), (1, 405)] {
            let mut flags = BTreeMap::new();
            branch.effects[index].apply(&mut flags);
            assert_eq!(flags[&score], 1);
            assert_eq!(flags[&(32 + index as u32)], 1);
        }
        assert_eq!(
            routes
                .values()
                .filter(|r| matches!(r, Route::Clear(..)))
                .count(),
            6
        );
        Ok(())
    }
}
