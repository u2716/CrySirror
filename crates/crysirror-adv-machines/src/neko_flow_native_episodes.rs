// SPDX-License-Identifier: MPL-2.0
//! Compiled episode transitions and flags in the 2007 switch.
//! Compare calls and return tails against the identified opening switch.
use super::*;
use choice::{Branch, Effects};
#[path = "neko_flow_native_end.rs"]
mod end;
pub(super) use end::Test;

#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct Label {
    path: String,
    size: [i32; 2],
}
impl Label {
    pub(super) fn resolve(&mut self, fs: &dyn ClientStorage) -> Result<()> {
        if !fs.exists(&VfsPath::new(Mount::Asset, &self.path)?) {
            self.path = format!("__neko/{}", self.path);
        }
        self.size = crate::neko::size(fs, &self.path)?;
        self.path = ContextState::flow_image(fs, std::mem::take(&mut self.path))?;
        Ok(())
    }
    pub(super) fn valid(&self) -> bool {
        self.size.iter().all(|x| (1..=16384).contains(x))
            && VfsPath::new(Mount::Asset, &self.path).is_ok()
    }
    pub(super) fn draw(&self, layers: &mut Layers) {
        // 40C980 -> 4A2280 -> 5B9960 stores this image separately
        // from the message plate. 5B9F51 draws it only while visible.
        if layers.contains_key(&1500) {
            let [w, h] = self.size;
            layers.insert(
                92510,
                json!({"id":92510,"order":[1500,92510],"rect":[21,451,w,h],
                "paint":{"kind":"image","asset":self.path}}),
            );
        }
    }
}

pub(super) struct Cases<'a> {
    pub(super) text: &'a [u8],
    pub(super) a: usize,
    pub(super) c: usize,
    pub(super) offset: &'a dyn Fn(usize) -> Option<usize>,
    pub(super) call: &'a dyn Fn(usize) -> Option<usize>,
    pub(super) string: &'a dyn Fn(u32) -> Option<String>,
}
impl Cases<'_> {
    fn body(&self, i: usize) -> Option<&[u8]> {
        self.text.get((self.offset)(i)?..(self.offset)(i + 1)?)
    }
    fn jump(&self, p: usize) -> Option<usize> {
        if self.text.get(p) != Some(&0xe9) {
            return None;
        }
        (p + 5).checked_add_signed(word(self.text, p + 1).ok()? as i32 as isize)
    }
    fn path(&self, p: usize) -> Option<String> {
        if self.text.get(p) != Some(&0x68)
            || (self.call)(p + 12)? != (self.call)(self.a + 0x64)?
            || (self.call)(p + 0x24)? != (self.call)(self.a + 0x75)?
        {
            return None;
        }
        script_path((self.string)(word(self.text, p + 1).ok()?)?)
    }
    fn plain(&self, p: usize, end: usize) -> Option<String> {
        // 623CE3 releases the string, sets scene 2 and increments state.
        let target = match end.checked_sub(p)? {
            0x30 => self.a + 0x6888,
            0x3b => self.a + 0x83,
            _ => return None,
        };
        if self.jump(end - 5)? != target {
            return None;
        }
        self.path(p)
    }
    fn episode(&self, i: usize) -> Option<Route> {
        let b = self.body(i)?;
        let p = (self.offset)(i)?;
        let (number, flagpos) = match i {
            25 if b.len() == 0x50
                && b[0x1b..0x23] == [0x6a, 60, 0xbd, 1, 0, 0, 0, 0x55]
                && (self.call)(p + 0x13)? == (self.call)(self.a + 0x94)?
                && (self.call)(p + 0x23)? == (self.call)(self.a + 0xa0)? =>
            {
                (2, 0x45)
            }
            49 if b.len() == 0x3f
                && b[..18]
                    == [
                        0x6a, 60, 0xb8, 3, 0, 0, 0, 0xbd, 1, 0, 0, 0, 0x55, 0x8b, 0xf7, 0x89, 0x47,
                        0x6c,
                    ]
                && (self.call)(p + 0x12)? == self.a.checked_sub(0x52b)? =>
            {
                (3, 0x34)
            }
            65 | 87 | 111 | 125 | 137 | 148 | 167 | 187 | 200 | 211 | 223 | 231 | 244 | 252
            | 259 | 266 | 276 | 287 | 292 | 300 | 312
                if b.len() == 0x43
                    && b[..18]
                        == [
                            0x6a, 60, 0xbd, 1, 0, 0, 0, 0x55, 0xb8, 3, 0, 0, 0, 0x8b, 0xf7, 0xc7,
                            0x47, 0x6c,
                        ]
                    && word(b, 18).ok()?
                        == match i {
                            65 => 4,
                            87 => 5,
                            111 => 6,
                            125 => 7,
                            137 => 8,
                            _ => 9 + end::CHAPTERS.iter().position(|n| *n == i)? as u32,
                        }
                    && (self.call)(p + 0x16)? == self.a.checked_sub(0x52b)? =>
            {
                (word(b, 18).ok()?, 0x38)
            }
            _ => return None,
        };
        if b[flagpos..flagpos + 2] != [0x89, 0xaf]
            || word(b, flagpos + 2).ok()? != 0x2a8 + 4 * (199 + number)
            || self.jump(p + b.len() - 5)? != self.a + 0x6dd7
        {
            return None;
        }
        let q = (self.offset)(i + 1)?;
        let setup = self.body(i + 1)?;
        if !matches!(setup.len(), 0x86 | 0x8d | 0x8a)
            || setup[12] != 0x68
            || setup[0x12..0x1c] != [0xbe, 21, 0, 0, 0, 0xbb, 0xc3, 1, 0, 0]
            || (self.call)(q + 0x1c)? != (self.call)(self.a + 0x21)?
            || (self.call)(q + 0x3b)? != (self.call)(self.a + 0x40)?
            || if i == 312 {
                setup.len() != 0x8a || self.tail_jump(q + 0x88)? != self.a + 0x6893
            } else {
                self.jump(q + setup.len() - 5)? != self.a + if i == 25 { 0x7c } else { 0x6893 }
            }
        {
            return None;
        }
        let template = (self.string)(word(setup, 13).ok()?)?.replace('\\', "/");
        let (left, right) = template.split_once("%03d")?;
        if !left.starts_with("obj/") || left.contains('%') || right != ".bmp" {
            return None;
        }
        let path = format!("{left}{:03}{right}", number - 1);
        VfsPath::new(Mount::Asset, &path).ok()?;
        let images = chapter::images(self.text, self.c, number, &self.string)?;
        Some(Route::Episode(
            number,
            images,
            self.path(q + 0x56)?,
            Label { path, size: [0; 2] },
        ))
    }
    fn arm(&self, p: usize, end: usize) -> Option<(String, Effects)> {
        if let Some(name) = self.plain(p, end) {
            return Some((name, Effects::default()));
        }
        let script = self.path(p)?;
        let b = self.text.get(p..end)?;
        if b.get(0x3b..0x46)? != [0x6a, 0, 0x6a, 0, 0xb8, 2, 0, 0, 0, 0x8b, 0xf7]
            || (self.call)(p + 0x46)? != self.a.checked_sub(0x52b)?
            || b.get(0x4b..0x4e)? != [0xff, 0x47, 0x60]
            || self.jump(end - 5)? != self.a + 0x6dd7
        {
            return None;
        }
        let mut effects = Effects::default();
        let mut pos = 0x4e;
        while pos + 32 <= b.len() {
            let off = word(b, pos + 2).ok()?;
            if b[pos + 6..pos + 11] == [0xbd, 1, 0, 0, 0] {
                // 93/96 write a specific successor after their flag store.
                if pos + 46 == b.len()
                    && b[pos + 25..pos + 27] == [0x89, 0xaf]
                    && word(b, pos + 27).ok()? == off
                    && (0x2e4..=0x2f0).contains(&off)
                    && off % 4 == 0
                    && b[pos + 34..pos + 37] == [0xc7, 0x47, 0x60]
                {
                    effects.set = Some((off - 0x2a8) / 4);
                    return Some((script, effects));
                }
                if pos + 39 != b.len()
                    || b[pos + 28..pos + 30] != [0x89, 0xaf]
                    || word(b, pos + 30).ok()? != off
                    || !(0x2ac..=0x32c).contains(&off)
                    || off % 4 != 0
                {
                    return None;
                }
                effects.set = Some((off - 0x2a8) / 4);
                return Some((script, effects));
            }
            let id = word(b, pos + 12).ok()?;
            if !(400..=407).contains(&id) || off != 0x2a8 + id * 4 || b[pos + 11] != 0x68 {
                return None;
            }
            effects.increment.push(id);
            // Case 29's final counter is incremented via eax instead of inc [edi+...].
            if pos + 47 == b.len()
                && b[pos + 26..pos + 28] == [0x8b, 0x87]
                && word(b, pos + 28).ok()? == off
                && b[pos + 32..pos + 38] == [0x83, 0xc4, 0x30, 0x40, 0x89, 0x87]
                && word(b, pos + 38).ok()? == off
            {
                return Some((script, effects));
            }
            if b[pos + 26..pos + 28] != [0xff, 0x87] || word(b, pos + 28).ok()? != off {
                return None;
            }
            pos += 32;
        }
        None
    }
    fn select(&self, i: usize) -> Option<Branch> {
        let menu = self.body(i)?;
        let p = (self.offset)(i)?;
        let q = (self.offset)(i + 1)?;
        let d = self.body(i + 1)?;
        if !matches!(menu.len(), 0x78 | 0x7c)
            || menu[0] != 0x68
            || menu[0x11] != 0x68
            || (self.call)(p + 0x46)? != self.a.checked_sub(0x2db)?
            || self.jump(q - 5)? != self.a + if i == 28 { 0x91 } else { 0x689d }
            || d.get(..8)? != [0x8b, 0x87, 0xa4, 2, 0, 0, 0x85, 0xc0]
        {
            return None;
        }
        let (start, alt) = match d.get(8..10)? {
            [0x75, 0x30] => (10, 58),
            [0x0f, 0x85] => (14, 14 + word(d, 10).ok()? as usize),
            _ => return None,
        };
        if alt >= d.len() {
            return None;
        }
        let (left, l) = self.arm(q + start, q + alt)?;
        let (right, r) = self.arm(q + alt, q + d.len())?;
        let button = |off| choice::bmp((self.string)(word(menu, off).ok()?)?);
        Some(Branch {
            buttons: [button(0x12)?, button(1)?],
            scripts: [left, right],
            effects: [l, r],
            layout: None,
        })
    }
    // 61F506..61F68B: a signed score <4 and a nonzero selection
    // both run case 84, which sets flag 34 and skips the second choice.
    fn gate(&self) -> Option<Branch> {
        let b = self.body(82)?;
        let p = (self.offset)(82)?;
        let ok = (self.offset)(83)?;
        let no = (self.offset)(84)?;
        let left = self.body(83)?;
        let right = self.body(84)?;
        if b.len() != 0x95
            || left.len() != 0x74
            || right.len() != 0x7c
            || b[..9] != [0x83, 0xbf, 0xe8, 8, 0, 0, 4, 0x0f, 0x8c]
            || p + 13 + word(b, 9).ok()? as usize != ok + 0x61
            || b[13] != 0x68
            || b[0x1e] != 0x68
            || (self.call)(p + 0x53)? != self.a.checked_sub(0x2db)?
            || (self.call)(p + 0x84)? != self.a.checked_sub(0x52b)?
            || b[0x89..0x90] != [0xc7, 0x47, 0x60, 83, 0, 0, 0]
            || left[..10] != [0x8b, 0x87, 0xa4, 2, 0, 0, 0x85, 0xc0, 0x75, 0x57]
            || left[0x55..0x5c] != [0xc7, 0x47, 0x60, 85, 0, 0, 0]
            || left[0x63..0x6a] != [0xc7, 0x47, 0x60, 84, 0, 0, 0]
            || (self.call)(ok + 0x6a)? != self.a.checked_sub(0x4b)?
            || right[0x54..0x59] != [0xbd, 1, 0, 0, 0]
            || right[0x67..0x6d] != [0x89, 0xaf, 0x30, 3, 0, 0]
            || right[0x70..0x77] != [0xc7, 0x47, 0x60, 87, 0, 0, 0]
        {
            return None;
        }
        let button = |off| choice::bmp((self.string)(word(b, off).ok()?)?);
        Some(Branch {
            buttons: [button(0x1f)?, button(14)?],
            scripts: [self.path(ok + 10)?, self.path(no)?],
            effects: [
                Effects::default(),
                Effects {
                    increment: vec![],
                    set: Some(34),
                },
            ],
            layout: None,
        })
    }
    fn step(&self, i: usize) -> Option<(Route, Vec<String>, usize)> {
        let p = (self.offset)(i)?;
        let b = self.body(i)?;
        match i {
            25 | 49 | 65 | 87 | 111 | 125 | 137 | 148 | 167 | 187 | 200 | 211 | 223 | 231 | 244
            | 252 | 259 | 266 | 276 | 287 | 292 | 300 | 312 => {
                let route = self.episode(i)?;
                let Route::Episode(_, _, name, _) = &route else {
                    return None;
                };
                let next = vec![name.clone()];
                Some((route, next, i + 2))
            }
            28 | 35 | 45 | 52 | 58 | 61 | 68 | 72 | 76 | 116 => {
                let branch = self.select(i)?;
                let names = branch.scripts.to_vec();
                Some((Route::Select(branch), names, i + 2))
            }
            99 | 101 | 103 | 132 => {
                if b.get(..2)? != [0x8b, 0x87] || b.get(6..10)? != [0x85, 0xc0, 0x74, 0x30] {
                    return None;
                }
                let flag = match word(b, 2).ok()? {
                    0x2e8 => 16,
                    0x2f0 => 18,
                    0x2d4 => 11,
                    _ => return None,
                };
                let names = [
                    self.plain(p + 10, p + 58)?,
                    self.plain(p + 58, p + b.len())?,
                ];
                let dest = names.to_vec();
                Some((Route::Nonzero(flag, names), dest, i + 1))
            }
            38 | 40 | 43 => {
                // Case 43 recursively runs case 44 on the false arm.
                if b.get(..2)? != [0x83, 0xbf] || b.get(6..9)? != [1, 0x75, 0x30] {
                    return None;
                }
                let flag = match word(b, 2).ok()? {
                    0x2b8 => 4,
                    0x2bc => 5,
                    _ => return None,
                };
                let yes = self.plain(p + 9, p + 0x39)?;
                let no = if i == 43 {
                    if b.get(0x39..0x42)? != [0x8b, 0xcf, 0xc7, 0x47, 0x60, 44, 0, 0, 0]
                        || (self.call)(p + 0x42)? != self.a.checked_sub(0x4b)?
                    {
                        return None;
                    }
                    self.plain((self.offset)(44)?, (self.offset)(45)?)?
                } else {
                    self.plain(p + 0x39, p + b.len())?
                };
                let mut dest = vec![yes.clone()];
                if i != 43 {
                    dest.push(no.clone());
                }
                Some((Route::Conditional(flag, [yes, no]), dest, i + 1))
            }
            _ => {
                let path = self.plain(p, p + b.len())?;
                Some((Route::Next(path.clone()), vec![path], i + 1))
            }
        }
    }
    pub(super) fn extend(
        &self,
        routes: &mut BTreeMap<String, Route>,
        mut from: Vec<String>,
        seen: &mut std::collections::BTreeSet<String>,
    ) {
        let mut i = 25;
        while i < 110 {
            if i == 91 {
                let Some((extra, dest)) = self.fifth(&from) else {
                    break;
                };
                routes.extend(extra);
                from = dest;
                i = 99;
                continue;
            }
            if i == 105 {
                let Some((extra, dest)) = self.ending(&from) else {
                    break;
                };
                routes.extend(extra);
                from = dest;
                i = 110;
                continue;
            }
            if i == 82 {
                let (Some(gate), Some(follow)) = (self.gate(), self.select(85)) else {
                    break;
                };
                let [left, right] = gate.scripts.clone();
                let joins = follow.scripts.clone();
                if ![&left, &right, &joins[0], &joins[1]]
                    .into_iter()
                    .all(|s| seen.insert(s.to_ascii_lowercase()))
                {
                    break;
                }
                for path in from {
                    routes.insert(path.to_ascii_lowercase(), Route::Gate(gate.clone()));
                }
                routes.insert(left.to_ascii_lowercase(), Route::Select(follow));
                from = vec![right, joins[0].clone(), joins[1].clone()];
                i = 87;
                continue;
            }
            let Some((route, dest, next)) = self.step(i) else {
                break;
            };
            if !dest
                .iter()
                .all(|path| seen.insert(path.to_ascii_lowercase()))
            {
                break;
            }
            for path in from {
                routes.insert(path.to_ascii_lowercase(), route.clone());
            }
            from = dest;
            i = next;
        }
        if i == 110
            && let Some((extra, fork)) = self.sixth()
        {
            routes.extend(extra);
            for path in from {
                routes.insert(path.to_ascii_lowercase(), fork.clone());
            }
            return;
        }
        for path in from {
            routes.insert(path.to_ascii_lowercase(), Route::Unconfirmed(i));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn episode_exit_sets_badge_and_keeps_prior_counters() -> Result<()> {
        let mut s = State::default();
        s.neko.chapter.flags.insert(400, 3);
        let names = [
            "obj/bg.bmp".into(),
            "obj/left.bmp".into(),
            "obj/right.bmp".into(),
        ];
        let route = Route::Episode(
            2,
            names.clone(),
            "scr/second.txt".into(),
            Label {
                path: "obj/badge.alp".into(),
                size: [80, 22],
            },
        );
        assert!(matches!(route.finish(&mut s)?, Output::NekoChapter(_)));
        assert_eq!(s.neko.chapter.flags[&201], 1);
        s.neko.chapter.bind(names, [[800, 600]; 3])?;
        for _ in 0..172 {
            assert!(
                !s.neko
                    .chapter
                    .tick(&mut s.scene, &InputFrame::default(), buttons::SPACE)
            );
        }
        assert!(s.neko.chapter.tick(&mut s.scene, &InputFrame::default(), 0));
        assert!(matches!(route.finish(&mut s)?, Output::EnterScript));
        assert_eq!(s.neko.script.as_deref(), Some("scr/second.txt"));
        assert_eq!(s.neko.chapter.flags[&400], 3);
        s.neko.chapter = serde_json::from_slice(&serde_json::to_vec(&s.neko.chapter)?)?;
        assert!(s.neko.chapter.valid());
        let mut layers = Layers::default();
        s.neko.chapter.draw(&mut layers, [800, 600]);
        assert!(layers.is_empty());
        layers.insert(1500, json!({}));
        s.neko.chapter.draw(&mut layers, [800, 600]);
        assert_eq!(layers[&92510]["rect"], json!([21, 451, 80, 22]));
        assert_eq!(layers[&92510]["paint"]["asset"], "obj/badge.alp");
        Ok(())
    }
    #[test]
    fn earlier_option_controls_following_script_and_threshold_is_signed() -> Result<()> {
        let mut s = State::default();
        let names = ["scr/a.txt".into(), "scr/b.txt".into()];
        let conditional = Route::Conditional(4, names.clone());
        for (value, expected) in [(0, 1), (1, 0), (2, 1)] {
            s.neko.chapter.flags.insert(4, value);
            assert!(matches!(conditional.finish(&mut s)?, Output::EnterScript));
            assert_eq!(s.neko.script.as_ref(), Some(&names[expected]));
        }
        let route = Route::Gate(Branch {
            buttons: Default::default(),
            scripts: names.clone(),
            effects: [
                Effects::default(),
                Effects {
                    set: Some(34),
                    ..Default::default()
                },
            ],
            layout: None,
        });
        for n in [-1, 3, 4] {
            s.neko.chapter.flags.clear();
            s.neko.chapter.flags.insert(400, n);
            s.neko.script = None;
            if n < 4 {
                assert!(matches!(route.finish(&mut s)?, Output::EnterScript));
                assert_eq!(s.neko.chapter.flags[&34], 1);
                assert_eq!(s.neko.script.as_ref(), Some(&names[1]));
            } else {
                assert!(route.finish(&mut s).is_err());
                assert!(!s.neko.chapter.flags.contains_key(&34));
                assert!(s.neko.script.is_none());
            }
        }
        Ok(())
    }
    #[test]
    fn late_split_sparse_route_and_ties_preserve_the_written_flags() {
        let mut flags = BTreeMap::from([(401, 1), (402, 2), (404, 2)]);
        assert_eq!(Split::HkEntry.choose(&mut flags), 1);
        assert_eq!(flags[&27], 1);
        assert_eq!(Split::ChapterSeven.choose(&mut flags), 0);
        flags.clear();
        assert_eq!(Split::HkEntry.choose(&mut flags), 0);
        assert_eq!(Split::HkScore.choose(&mut flags), 0);
        assert_eq!(flags[&30], 1);
        flags.clear();
        assert_eq!(Split::ToScore.choose(&mut flags), 1);
        assert_eq!(flags[&28], 1);
        assert_eq!(Split::ChapterSeven.choose(&mut flags), 1);
        flags.insert(407, 1);
        assert_eq!(Split::ToScore.choose(&mut flags), 0);
        assert_eq!(flags[&29], 1);
    }
    #[test]
    fn unbound_ending_requires_mounted_scene_16_destination_after_fades() -> Result<()> {
        let mut s = State::default();
        for group in [256, 768, 768] {
            let Output::StopGroup(base, 1000) = Route::Finale.finish(&mut s)? else {
                panic!("missing audio fade")
            };
            assert_eq!(base, group);
        }
        assert!(matches!(Route::Finale.finish(&mut s)?, Output::Frame));
        for _ in 0..60 {
            assert!(
                !s.neko
                    .chapter
                    .tick(&mut s.scene, &InputFrame::default(), buttons::ENTER)
            );
        }
        let mut layers = Layers::new();
        s.neko.chapter.draw(&mut layers, [800, 600]);
        assert_eq!(layers[&91010]["paint"]["color"][3], 255);
        assert!(s.neko.chapter.tick(&mut s.scene, &InputFrame::default(), 0));
        assert!(
            Route::Finale
                .finish(&mut s)
                .err()
                .unwrap()
                .to_string()
                .contains("scene 16")
        );
        assert!(!s.neko.chapter.has_clear());
        Ok(())
    }
    #[test]
    fn episode_five_signed_ties_and_profile_clear_gate() -> Result<()> {
        let mut s = State::default();
        let score = Route::Score(["a".into(), "b".into()]);
        for (a, b, c, force, name) in [(5, 4, 5, 0, "b"), (-1, 3, 2, 0, "a"), (0, 0, 1, 1, "a")] {
            s.neko.chapter.flags = BTreeMap::from([(401, a), (402, b), (407, c), (34, force)]);
            assert!(matches!(score.finish(&mut s)?, Output::EnterScript));
            assert_eq!(s.neko.script.as_deref(), Some(name));
        }
        let ending = Route::Ending(
            "early".into(),
            Branch {
                buttons: Default::default(),
                scripts: ["first".into(), "second".into()],
                effects: Default::default(),
                layout: None,
            },
        );
        assert!(matches!(ending.finish(&mut s)?, Output::EnterScript));
        assert_eq!(s.neko.script.as_deref(), Some("early"));
        s.neko.chapter.flags.clear();
        assert!(matches!(ending.finish(&mut s)?, Output::EnterScript));
        assert_eq!(s.neko.script.as_deref(), Some("first"));
        s.neko.chapter.clears[3] = true;
        s.neko.chapter = serde_json::from_slice(&serde_json::to_vec(&s.neko.chapter)?)?;
        assert!(ending.finish(&mut s).is_err());
        let fork = Route::Fork(Box::new([
            Route::Next("hk".into()),
            Route::Next("to".into()),
        ]));
        for (value, name) in [(1, "hk"), (2, "to")] {
            s.neko.chapter.flags = BTreeMap::from([(403, 1), (406, value)]);
            assert!(matches!(fork.finish(&mut s)?, Output::EnterScript));
            assert_eq!(s.neko.script.as_deref(), Some(name));
        }
        Ok(())
    }
    #[test]
    #[ignore = "requires the local 2007 player"]
    fn mounted_episode_cases() -> Result<()> {
        let exe = std::fs::read(std::env::var("NEKO_PLAYER_2007")?)?;
        let plan = opening(&PeData::parse(&exe)?)?.context("missing dispatch")?;
        let card = plan.chapter.context("missing card")?;
        let routes = card.episode;
        for (path, number) in [
            ("scr/00.ep01/se_000_022.txt", 2),
            ("scr/01ep02/se_001_024.txt", 3),
            ("scr/02ep03/se_002_014.txt", 4),
            ("scr/03ep04/se_003_018.txt", 5),
        ] {
            let Some(Route::Episode(n, images, _, label)) = routes.get(path) else {
                let stop = routes.values().find_map(|r| {
                    if let Route::Unconfirmed(i) = r {
                        Some(i)
                    } else {
                        None
                    }
                });
                panic!("missing card after {path}, stopped at {stop:?}");
            };
            assert_eq!(*n, number);
            assert_eq!(images[1], format!("obj/m_000_{:03}.bmp", 2 * number - 1));
            assert_eq!(label.path, format!("obj/w_001_{:03}.bmp", number - 1));
        }
        let Route::Select(first) = &routes["scr/01ep02/se_001_001.txt"] else {
            panic!("missing menu")
        };
        assert!(first.effects[0].increment.is_empty());
        assert_eq!(first.effects[1].increment, [400, 405, 406]);
        let Route::Select(second) = &routes["scr/01ep02/se_001_008.txt"] else {
            panic!("missing split")
        };
        for i in 0..2 {
            let mut s = State::default();
            second.effects[i].apply(&mut s.neko.chapter.flags);
            assert_eq!(s.neko.chapter.flags[&(4 + i as u32)], 1);
            for (from, expected) in [(11, 12 + i), (14, 15 + i), (18, 20 - i)] {
                let key = format!("scr/01ep02/se_001_{from:03}.txt");
                assert!(matches!(routes[&key].finish(&mut s)?, Output::EnterScript));
                assert_eq!(
                    s.neko.script,
                    Some(format!("scr/01EP02/se_001_{expected:03}.txt"))
                );
            }
        }
        assert!(matches!(
            &routes["scr/03ep04/se_003_015.txt"],
            Route::Gate(_)
        ));
        assert!(matches!(
            &routes["scr/04ep05/se_004_002.txt"],
            Route::Score(_)
        ));
        for (source, target) in [(4, 11), (5, 6), (6, 11), (8, 9), (9, 11), (10, 11)] {
            let key = format!("scr/04ep05/se_004_{source:03}.txt");
            let Route::Next(path) = &routes[&key] else {
                panic!("missing join at {source}")
            };
            assert_eq!(path, &format!("scr/04EP05/se_004_{target:03}.txt"));
        }
        assert!(matches!(
            routes["scr/04ep05/se_004_020.txt"],
            Route::Ending(..)
        ));
        assert!(matches!(
            routes["scr/04ep05/se_004_025.txt"],
            Route::Fork(_)
        ));
        assert!(matches!(
            routes["scr/05ep06-hk/se_005_006.txt"],
            Route::Compare(Split::HkEntry, _)
        ));
        assert!(matches!(
            routes["scr/06ep06-to/se_006_008.txt"],
            Route::Compare(Split::ToScore, _)
        ));
        assert!(matches!(routes["scr/04ep05/se_004_021.txt"], Route::Finale));
        assert!(matches!(
            routes["scr/07ep07/se_007_003.txt"],
            Route::Replay(_)
        ));
        assert!(matches!(
            routes["scr/07ep07/se_007_009.txt"],
            Route::Fork(_)
        ));
        Ok(())
    }
}

type Links = BTreeMap<String, Route>;
impl Cases<'_> {
    fn explicit(&self, p: usize, next: u32) -> Option<String> {
        let name = self.path(p)?;
        if (self.call)(p + 0x46)? != self.a.checked_sub(0x52b)?
            || self.text.get(p + 0x4b..p + 0x4e)? != [0xc7, 0x47, 0x60]
            || word(self.text, p + 0x4e).ok()? != next
            || self.jump(p + 0x52)? != self.a + 0x6dd7
        {
            return None;
        }
        Some(name)
    }
    fn fifth(&self, from: &[String]) -> Option<(Links, Vec<String>)> {
        let p = (self.offset)(91)?;
        let test = self.body(91)?;
        // 61F906 compares two leading counters against three others.
        if test.len() != 0x100
            || test[..14]
                != [
                    0x8b, 0x87, 0x30, 3, 0, 0, 0x85, 0xc0, 0xf, 0x85, 0x9b, 0, 0, 0,
                ]
            || word(test, 16).ok()? != 0x8ec
            || word(test, 22).ok()? != 0x8f0
            || test[0x1a..0x1e] != [0x3b, 0xc8, 0x7f, 0x1c]
            || test[0x36..0x3a] != [0x3b, 0xc8, 0x7c, 0x18]
        {
            return None;
        }
        for (index, off) in [0x8f8, 0x8fc, 0x904].into_iter().enumerate() {
            for start in [0x1e, 0x3a] {
                let k = start + index * 8;
                if word(test, k + 2).ok()? != off
                    || test[k + 6] != if index == 2 { 0x7f } else { 0x7e }
                {
                    return None;
                }
            }
        }
        let first = self.explicit(p + 0xa9, 92)?;
        let second = self.explicit(p + 0x52, 95)?;
        let left = self.select(92)?;
        let right = self.select(95)?;
        for (i, x, y) in [(93, 98, 94), (96, 97, 98)] {
            let b = self.body(i)?;
            if word(b, 0xa1).ok()? != x || word(b, b.len().checked_sub(9)?).ok()? != y {
                return None;
            }
        }
        let direct = |i| self.plain((self.offset)(i)?, (self.offset)(i + 1)?);
        // 61FBEF jumps into the tail of 97. Both extra scripts join 98.
        let m = (self.offset)(94)?;
        if self.jump(m + 0x2b)? != (self.offset)(97)? + 0x2b {
            return None;
        }
        let middle = self.path(m)?;
        let extra = self.explicit((self.offset)(97)?, 98)?;
        let join = direct(98)?;
        let mut routes = Links::new();
        for path in from {
            routes.insert(
                path.to_ascii_lowercase(),
                Route::Score([first.clone(), second.clone()]),
            );
        }
        routes.insert(
            left.scripts[1].to_ascii_lowercase(),
            Route::Next(middle.clone()),
        );
        routes.insert(
            right.scripts[0].to_ascii_lowercase(),
            Route::Next(extra.clone()),
        );
        let choose = Route::Select(right.clone());
        routes.insert(first.to_ascii_lowercase(), Route::Select(left.clone()));
        routes.insert(second.to_ascii_lowercase(), choose);
        for path in [&left.scripts[0], &middle, &extra, &right.scripts[1]] {
            routes.insert(path.to_ascii_lowercase(), Route::Next(join.clone()));
        }
        Some((routes, vec![join]))
    }
    fn ending(&self, from: &[String]) -> Option<(Links, Vec<String>)> {
        let b = self.body(105)?;
        let d = self.body(107)?;
        let p = (self.offset)(105)?;
        let q = (self.offset)(107)?;
        if b.len() != 0x122
            || d.len() != 0x99
            || b[..10] != [0x8b, 0x87, 0x30, 3, 0, 0, 0x85, 0xc0, 0x74, 0x57]
            || b[0x9a] != 0x68
            || b[0xab] != 0x68
            || (self.call)(p + 0xe0)? != self.a.checked_sub(0x2db)?
            || d[..10] != [0x8b, 0x87, 0xa4, 2, 0, 0, 0x85, 0xc0, 0x75, 0x13]
            || word(d, 15).ok()? != 108
            || word(d, 0x90).ok()? != 109
            || d[0x84..0x8a] != [0x89, 0xaf, 0xf8, 2, 0, 0]
        {
            return None;
        }
        // 620088 inspects persistent clear slots, independent of this run.
        for (j, slot) in [0x1d88, 0x1d90, 0x1d94, 0x1d98, 0x1d9c]
            .into_iter()
            .enumerate()
        {
            if word(b, 0x66 + j * 10).ok()? != slot {
                return None;
            }
        }
        let early = self.explicit(p + 10, 106)?;
        let button = |off| choice::bmp((self.string)(word(b, off).ok()?)?);
        let next = |i| self.plain((self.offset)(i)?, (self.offset)(i + 1)?);
        let names = [next(108)?, self.path(q + 0x1d)?];
        let join = next(109)?;
        let branch = Branch {
            buttons: [button(0xac)?, button(0x9b)?],
            scripts: names.clone(),
            effects: [
                Effects::default(),
                Effects {
                    set: Some(20),
                    ..Default::default()
                },
            ],
            layout: None,
        };
        let mut routes = Links::new();
        for path in from {
            routes.insert(
                path.to_ascii_lowercase(),
                Route::Ending(early.clone(), branch.clone()),
            );
        }
        let end = self.body(106)?;
        let ctrl = (self.offset)(106)?;
        let verified = end.len() == 0xab
            && [9, 0x1e, 0x37]
                .into_iter()
                .all(|o| word(end, o + 1).ok() == Some(1000))
            && end[14..16] == [0x6a, 0]
            && end[0x23..0x29] == [0xbd, 1, 0, 0, 0, 0x55]
            && end[0x3c] == 0x55
            && (self.call)(ctrl + 0x10)? == (self.call)(ctrl + 0x29)?
            && (self.call)(ctrl + 0x10)? == (self.call)(ctrl + 0x3d)?
            && end[0x74..0x7c] == [0x6a, 60, 0x55, 0xb8, 16, 0, 0, 0]
            && word(end, 0x8d).ok()? == u32::MAX;
        routes.insert(
            early.to_ascii_lowercase(),
            if verified {
                Route::Finale
            } else {
                Route::Unconfirmed(106)
            },
        );
        for path in names {
            routes.insert(path.to_ascii_lowercase(), Route::Next(join.clone()));
        }
        Some((routes, vec![join]))
    }
    fn sixth(&self) -> Option<(Links, Route)> {
        let b = self.body(110)?;
        if b.len() != 0x3c
            || word(b, 2).ok()? != 0x900
            || word(b, 8).ok()? != 0x8f4
            || word(b, 16).ok()? != 0x8ec
            || b[12] != 0x7d
            || b[20] != 0x7d
            || word(b, 0x1b).ok()? != 125
            || word(b, 0x2e).ok()? != 111
        {
            return None;
        }
        let fork = Route::Fork(Box::new([self.episode(111)?, self.episode(125)?]));
        let mut routes = Links::new();
        for (start, end) in [(111, 119), (125, 134)] {
            let mut from = vec![];
            let mut i = start;
            while i < end {
                let (route, dest, next) = self.step(i)?;
                for path in from {
                    routes.insert(path, route.clone());
                }
                from = dest
                    .into_iter()
                    .map(|path| path.to_ascii_lowercase())
                    .collect();
                i = next;
            }
            for path in from {
                routes.insert(path, Route::Unconfirmed(end));
            }
        }
        if let Some(links) = self.late(&routes) {
            routes.extend(links);
        }
        Some((routes, fork))
    }
}

#[derive(Clone, Copy)]
pub(crate) enum Split {
    HkEntry,
    HkScore,
    ToScore,
    ChapterSeven,
}
impl Split {
    pub(super) fn choose(self, flags: &mut BTreeMap<u32, i32>) -> usize {
        let get = |id| flags.get(&id).copied().unwrap_or_default();
        let (right, write) = match self {
            // 620669 jumps to sparse switch key 10120, not case 120.
            Self::HkEntry => {
                let skip = get(404) <= get(402) && get(401) < get(402);
                (skip, skip.then_some(27))
            }
            Self::HkScore => {
                let right = get(401) < get(404);
                (right, Some(if right { 26 } else { 30 }))
            }
            Self::ToScore => {
                let right = get(407) <= get(405);
                (right, Some(if right { 28 } else { 29 }))
            }
            Self::ChapterSeven => ([26, 27, 30].into_iter().all(|id| get(id) == 0), None),
        };
        if let Some(id) = write {
            flags.insert(id, 1);
        }
        usize::from(right)
    }
}

impl Cases<'_> {
    fn late(&self, prior: &Links) -> Option<Links> {
        let entry = |i| {
            prior.iter().find_map(|(k, r)| {
                if matches!(r,Route::Unconfirmed(n) if *n==i) {
                    Some(k.clone())
                } else {
                    None
                }
            })
        };
        let mut links = Links::new();
        let p = self.offset;
        let simple = |i| self.plain(p(i)?, p(i + 1)?);
        let sparse = self.a + 0x6ad1;
        let hk = self.body(119)?;
        let hs = self.body(120)?;
        let to = self.body(134)?;
        if hk.get(..14)?
            != [
                0x8b, 0x87, 0xf8, 8, 0, 0, 0x3b, 0x87, 0xf0, 8, 0, 0, 0x7f, 0x13,
            ]
            || word(hk, 0x13).ok()? != 0x2788
            || (self.call)(p(119)? + 0x17)? != self.a.checked_sub(0x4b)?
            || self.text.get(sparse..sparse + 14)?
                != [
                    0x8b, 0x97, 0xec, 8, 0, 0, 0x3b, 0x97, 0xf0, 8, 0, 0, 0x7c, 0x64,
                ]
            || word(self.text, sparse + 0x69).ok()? != 120
            || word(self.text, sparse + 0xe8).ok()? != 0x314
            || word(self.text, sparse + 0xf2).ok()? != 121
            || hs.get(..14)?
                != [
                    0x8b, 0x8f, 0xec, 8, 0, 0, 0x3b, 0x8f, 0xf8, 8, 0, 0, 0x7c, 0x75,
                ]
            || word(hs, 0x7a).ok()? != 0x320
            || word(hs, 0xef).ok()? != 0x310
            || to.get(..14)?
                != [
                    0x8b, 0x8f, 4, 9, 0, 0, 0x3b, 0x8f, 0xfc, 8, 0, 0, 0x7e, 0x7c,
                ]
            || word(to, 0x77).ok()? != 0x31c
            || word(to, 0xf3).ok()? != 0x318
            || word(to, 0x81).ok()? != 135
            || word(to, 0xfd).ok()? != 136
        {
            return None;
        }
        let hk_main = self.explicit(p(119)? + 0x21, 120)?;
        if self.path(sparse + 14)? != hk_main {
            return None;
        }
        let hk_alt = self.path(sparse + 0x72)?;
        links.insert(
            entry(119)?,
            Route::Compare(Split::HkEntry, [hk_main.clone(), hk_alt.clone()]),
        );
        let group = [self.path(p(120)? + 14)?, self.path(p(120)? + 0x83)?];
        links.insert(
            hk_main.to_ascii_lowercase(),
            Route::Compare(Split::HkScore, group.clone()),
        );
        let join = simple(121)?;
        for path in group.into_iter().chain([hk_alt]) {
            links.insert(path.to_ascii_lowercase(), Route::Next(join.clone()));
        }
        let seven = self.episode(137)?;
        let Route::Episode(_, _, first, _) = &seven else {
            return None;
        };
        if word(self.body(122)?, 2).ok()? != 0x314
            || word(self.body(122)?, 0x66).ok()? != 124
            || word(self.body(124)?, 5).ok()? != 137
        {
            return None;
        }
        let opt = self.explicit(p(122)? + 10, 123)?;
        links.insert(
            join.to_ascii_lowercase(),
            Route::Optional(opt.clone(), Box::new(seven.clone())),
        );
        links.insert(opt.to_ascii_lowercase(), Route::Next(simple(123)?));
        links.insert(simple(123)?.to_ascii_lowercase(), seven.clone());
        let t = [self.path(p(134)? + 14)?, self.path(p(134)? + 0x8a)?];
        links.insert(entry(134)?, Route::Compare(Split::ToScore, t.clone()));
        links.insert(t[0].to_ascii_lowercase(), Route::Next(simple(135)?));
        for path in [simple(135)?, t[1].clone()] {
            links.insert(path.to_ascii_lowercase(), Route::Next(simple(136)?));
        }
        links.insert(simple(136)?.to_ascii_lowercase(), seven.clone());
        let test = self.body(139)?;
        for (i, off) in [0x310, 0x314, 0x320].into_iter().enumerate() {
            if word(test, 10 * i + 2).ok()? != off || test.get(10 * i + 8) != Some(&0x75) {
                return None;
            }
        }
        let branch = [
            self.plain(p(139)? + 0x4e, p(140)?)?,
            self.plain(p(139)? + 0x1e, p(139)? + 0x4e)?,
        ];
        links.insert(
            first.to_ascii_lowercase(),
            Route::Compare(Split::ChapterSeven, branch.clone()),
        );
        for path in branch {
            links.insert(path.to_ascii_lowercase(), Route::Next(simple(140)?));
        }
        links.insert(simple(140)?.to_ascii_lowercase(), Route::Unconfirmed(141));
        if let Some(replay) = self.replay() {
            links.extend(replay);
        }
        Some(links)
    }
    fn replay(&self) -> Option<Links> {
        let p = self.offset;
        let b = self.body(141)?;
        for (i, off) in [0x1d88, 0x1d90, 0x1d94, 0x1d98, 0x1d9c]
            .into_iter()
            .enumerate()
        {
            if word(b, 5 + i * 10).ok()? != off {
                return None;
            }
        }
        let d = self.body(142)?;
        if word(b, 0x3a).ok()? != 143
            || word(b, 0xc7).ok()? != 142
            || word(d, 0x77).ok()? != 0x324
            || word(d, 0x81).ok()? != 144
            || (self.call)(p(141)? + 0x8e)? != self.a.checked_sub(0x2db)?
        {
            return None;
        }
        let button = |off| choice::bmp((self.string)(word(b, off).ok()?)?);
        let names = [self.path(p(142)? + 14)?, self.plain(p(143)?, p(144)?)?];
        let branch = Branch {
            buttons: [button(0x5a)?, button(0x49)?],
            scripts: names.clone(),
            effects: [
                Effects {
                    increment: vec![],
                    set: Some(31),
                },
                Effects::default(),
            ],
            layout: None,
        };
        let mut links = Links::new();
        links.insert(
            self.plain(p(140)?, p(141)?)?.to_ascii_lowercase(),
            Route::Replay(branch),
        );
        let join = self.plain(p(144)?, p(145)?)?;
        for path in names {
            links.insert(path.to_ascii_lowercase(), Route::Next(join.clone()));
        }
        let short = |start: usize, end: usize| {
            if end - start != 0x2a
                || self.text.get(start) != Some(&0x68)
                || (self.call)(start + 9)? != (self.call)(self.a + 0x64)?
                || (self.call)(start + 0x1e)? != (self.call)(self.a + 0x75)?
                || self.jump(end - 5)? != self.a + 0x6888
            {
                return None;
            }
            script_path((self.string)(word(self.text, start + 1).ok()?)?)
        };
        if self.body(145)?.get(..10)? != [0x8b, 0x87, 0xe4, 2, 0, 0, 0x85, 0xc0, 0x74, 0x30] {
            return None;
        }
        let split = [
            self.plain(p(145)? + 10, p(145)? + 0x3a)?,
            short(p(145)? + 0x3a, p(146)?)?,
        ];
        let tail = short(p(146)?, p(147)?)?;
        links.insert(join.to_ascii_lowercase(), Route::Nonzero(15, split.clone()));
        for path in split {
            links.insert(path.to_ascii_lowercase(), Route::Next(tail.clone()));
        }
        if let Some(extra) = self.last_chapters(&tail) {
            links.extend(extra);
        } else {
            links.insert(tail.to_ascii_lowercase(), Route::Unconfirmed(147));
        }
        Some(links)
    }
}
