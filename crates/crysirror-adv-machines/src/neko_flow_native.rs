// SPDX-License-Identifier: MPL-2.0
//! The older player compiles the outer script sequencer into a PE switch.
//! Read only verified PlayScript tails and known outer-scene changes.
//! Treat instructions as fixed data records; no native code is ever run.
use super::*;
use crysirror_resource::pe::PeData;

#[path = "neko_flow_native_chapter.rs"]
mod chapter;
#[path = "neko_flow_native_choice.rs"]
mod choice;
#[path = "neko_flow_native_episodes.rs"]
mod episodes;
#[path = "neko_flow_native_title.rs"]
mod menu;
#[path = "neko_flow_native_return.rs"]
mod returning;
#[path = "neko_flow_native_roll.rs"]
mod roll;
pub(crate) use chapter::Chapter;

#[derive(Clone)]
struct Plan {
    opening: [String; 2],
    chapter: Option<Card>,
}

#[derive(Clone)]
struct Card {
    images: [String; 3],
    scripts: [String; 3],
    episode: BTreeMap<String, Route>,
}

#[derive(Clone)]
pub(crate) enum Route {
    Select(choice::Branch),
    Gate(choice::Branch),
    Score([String; 2]),
    Compare(episodes::Split, [String; 2]),
    Optional(String, Box<Route>),
    Replay(choice::Branch),
    Finale,
    Return(Box<returning::Destination>, Box<Route>),
    Credits(roll::Assets, String),
    Decide(episodes::Test, Box<[Route; 2]>),
    Clear(usize, usize),
    Nonzero(u32, [String; 2]),
    Ending(String, choice::Branch),
    Fork(Box<[Route; 2]>),
    Episode(u32, [String; 3], String, episodes::Label),
    Conditional(u32, [String; 2]),
    Unconfirmed(usize),
    AssetError(String),
    Next(String),
    Card([String; 3], String),
    OuterScene(u32),
}

impl Route {
    pub(crate) fn read(fs: &dyn ClientStorage, entry: &str) -> Result<Option<Self>> {
        let mut found = None;
        for name in fs.list(Mount::Asset, "")? {
            if !name.to_ascii_lowercase().ends_with(".exe") {
                continue;
            }
            let Ok(bytes) = read(fs, &name) else { continue };
            let Ok(pe) = PeData::parse(&bytes) else {
                continue;
            };
            let Some(pair) = opening(&pe)? else { continue };
            if let Some(mut route) = Self::at_ref(entry, &pair) {
                if matches!(route, Self::Finale | Self::Clear(..))
                    && let Some(target) = returning::Destination::load(&pe, fs, &pair)
                {
                    route = Self::Return(Box::new(target), Box::new(route));
                }
                if let Self::Credits(assets, _) = &mut route
                    && let Err(e) = assets.resolve(fs)
                {
                    route = Self::AssetError(format!("Neko scene 4: {e:#}"));
                }
                if let Self::Fork(options) | Self::Decide(_, options) = &mut route {
                    for candidate in options.iter_mut() {
                        if let Self::Episode(_, _, _, label) = candidate
                            && let Err(e) = label.resolve(fs)
                        {
                            *candidate = Self::AssetError(format!("Neko chapter label: {e:#}"));
                        }
                    }
                }
                if let Self::Optional(_, fallback) = &mut route
                    && let Self::Episode(_, _, _, label) = fallback.as_mut()
                    && let Err(err) = label.resolve(fs)
                {
                    **fallback = Self::AssetError(format!("Neko chapter label: {err:#}"));
                }
                if let Self::Episode(_, _, _, label) = &mut route {
                    if let Err(err) = label.resolve(fs) {
                        route = Self::AssetError(format!("Neko chapter label: {err:#}"));
                    }
                }
                if let Self::Gate(branch) | Self::Ending(_, branch) | Self::Replay(branch) =
                    &mut route
                {
                    // A low score goes straight to case 84 without needing any layout.
                    branch.layout = choice::Layout::load(fs).ok();
                }
                if let Self::Select(branch) = &mut route {
                    // Load on the worker, but do not interrupt the preceding
                    // script if a menu dependency is absent.
                    match choice::Layout::load(fs) {
                        Ok(layout) => branch.layout = Some(layout),
                        Err(e) => {
                            route = Self::AssetError(format!("Neko scene 5 configuration: {e:#}"))
                        }
                    }
                }
                ensure!(found.is_none(), "ambiguous compiled ADVScript2 entry");
                found = Some(route);
            }
        }
        Ok(found)
    }

    #[cfg(test)]
    fn at(entry: &str, plan: Plan) -> Option<Self> {
        Self::at_ref(entry, &plan)
    }
    fn at_ref(entry: &str, plan: &Plan) -> Option<Self> {
        let [first, second] = &plan.opening;
        let entry = entry.strip_prefix("__neko/").unwrap_or(entry);
        if first.eq_ignore_ascii_case(second) {
            return None;
        }
        if entry.eq_ignore_ascii_case(first) {
            Some(Self::Next(second.clone()))
        } else if entry.eq_ignore_ascii_case(second) {
            Some(match &plan.chapter {
                Some(card) => Self::Card(card.images.clone(), card.scripts[0].clone()),
                None => Self::OuterScene(3),
            })
        } else {
            let card = plan.chapter.as_ref()?;
            if let Some(route) = card.episode.get(&entry.to_ascii_lowercase()) {
                return Some(route.clone());
            }
            let i = card
                .scripts
                .iter()
                .position(|path| entry.eq_ignore_ascii_case(path))?;
            Some(match card.scripts.get(i + 1) {
                Some(path) => Self::Next(path.clone()),
                None => Self::OuterScene(5),
            })
        }
    }

    pub(crate) fn finish(&self, s: &mut State) -> Result<Output> {
        match self {
            Self::Return(target, ending) => target.finish(s, ending),
            Self::Credits(assets, name) => {
                if let Some(output) = s.neko.chapter.credits(assets)? {
                    s.scene.dirty = true;
                    return Ok(output);
                }
                s.neko.actions.clear(false);
                s.neko.actions.clear(true);
                s.neko.fx.clear_scene();
                s.neko.sand = None;
                s.scene = Scene::default();
                s.scene.backdrop = Some([0, 0, 0, 255]);
                s.scene.dirty = true;
                Self::Next(name.clone()).finish(s)
            }
            Self::Finale => s.neko.chapter.finale(&mut s.scene),
            Self::Decide(condition, routes) => {
                routes[usize::from(!condition.met(&s.neko.chapter))].finish(s)
            }
            Self::Clear(slot, progress) => {
                let result = s.neko.chapter.finale(&mut s.scene)?;
                if matches!(result, Output::Frame) {
                    if *slot == 5 {
                        s.neko.chapter.extra_clear = true;
                    } else {
                        s.neko.chapter.clears[*slot] = true;
                    }
                    s.neko.chapter.progress[*progress] = true;
                }
                Ok(result)
            }
            Self::Compare(split, names) => {
                let index = split.choose(&mut s.neko.chapter.flags);
                Self::Next(names[index].clone()).finish(s)
            }
            Self::Optional(name, fallback) => {
                if s.neko.chapter.flags.get(&27).copied().unwrap_or_default() != 0 {
                    Self::Next(name.clone()).finish(s)
                } else {
                    fallback.finish(s)
                }
            }
            Self::Replay(branch) if !s.neko.chapter.has_clear() => {
                Self::Next(branch.scripts[1].clone()).finish(s)
            }
            Self::Score(names) => {
                let get = |id| s.neko.chapter.flags.get(&id).copied().unwrap_or_default();
                // 61F906: ties between groups take the lower-score arm.
                let first =
                    get(34) != 0 || get(401).max(get(402)) > get(404).max(get(405)).max(get(407));
                Self::Next(names[usize::from(!first)].clone()).finish(s)
            }
            Self::Nonzero(id, names) => {
                let zero = s.neko.chapter.flags.get(id).copied().unwrap_or_default() == 0;
                Self::Next(names[usize::from(zero)].clone()).finish(s)
            }
            Self::Ending(name, _)
                if s.neko.chapter.flags.get(&34).copied().unwrap_or_default() != 0 =>
            {
                Self::Next(name.clone()).finish(s)
            }
            Self::Ending(_, branch) if !s.neko.chapter.has_clear() => {
                Self::Next(branch.scripts[0].clone()).finish(s)
            }
            Self::Fork(options) => {
                let get = |id| s.neko.chapter.flags.get(&id).copied().unwrap_or_default();
                let second = get(406) > get(403).max(get(401));
                options[usize::from(second)].finish(s)
            }
            Self::Unconfirmed(case) => anyhow::bail!("unverified Neko compiled case {case}"),
            Self::Conditional(flag, names) => {
                let pass = s.neko.chapter.flags.get(flag) == Some(&1);
                Self::Next(names[usize::from(!pass)].clone()).finish(s)
            }
            Self::Episode(number, images, name, label) => {
                let resumed = s.neko.chapter.finished();
                let result = Self::Card(images.clone(), name.clone()).finish(s)?;
                if resumed {
                    s.neko.chapter.label = Some(label.clone());
                } else {
                    s.neko.chapter.flags.insert(199 + number, 1);
                }
                Ok(result)
            }
            Self::AssetError(message) => anyhow::bail!("{message}"),
            Self::Gate(branch)
                if s.neko.chapter.flags.get(&400).copied().unwrap_or_default() < 4 =>
            {
                branch.effects[1].apply(&mut s.neko.chapter.flags);
                Self::Next(branch.scripts[1].clone()).finish(s)
            }
            Self::Gate(branch)
            | Self::Select(branch)
            | Self::Ending(_, branch)
            | Self::Replay(branch) => {
                s.neko
                    .chapter
                    .select(branch, &mut s.neko.script, &mut s.pc, &mut s.scene)
            }
            // 61AC18 reenters 61D410 only on completion of the current
            // script. State 1 replaces it, with no new script call frame.
            Self::Card(images, _) if !s.neko.chapter.finished() => {
                s.neko.chapter.request()?;
                s.scene.dirty = true;
                Ok(Output::NekoChapter(images.clone()))
            }
            Self::Next(name) | Self::Card(_, name) => {
                if matches!(self, Self::Card(..)) {
                    s.neko.chapter.resume();
                    s.neko.actions.clear(false);
                    s.neko.actions.clear(true);
                    s.neko.fx.clear_scene();
                    s.neko.sand = None;
                    s.scene = Scene::default();
                    s.scene.backdrop = Some([0, 0, 0, 255]);
                    s.scene.dirty = true;
                }
                s.neko.script = Some(name.clone());
                s.pc = 0;
                Ok(Output::EnterScript)
            }
            // 61D546 changes the outer scene to 3. A script immediately
            // following this in .rdata is NOT an unconditional successor.
            Self::OuterScene(scene) => {
                anyhow::bail!("Neko compiled route requires outer scene {scene} after PlayScript")
            }
        }
    }
}

fn opening(pe: &PeData<'_>) -> Result<Option<Plan>> {
    let mut found = None;
    for section in pe
        .sections()
        .iter()
        .filter(|s| s.name.starts_with(b".text\0"))
    {
        let text = pe.rva_slice(section.rva, section.file_size as usize)?;
        let Some(base) = pe.image_base().checked_add(u64::from(section.rva)) else {
            continue;
        };
        let Ok(base) = u32::try_from(base) else {
            continue;
        };
        let read_string = |va: u32| {
            let data = pe.va_slice(va as u64, 260).ok()?;
            let end = data.iter().position(|&c| c == 0)?;
            sjis(&data[..end]).ok()
        };
        if let Some(pair) = dispatch(text, base, read_string)? {
            ensure!(found.is_none(), "ambiguous Neko chapter dispatch");
            found = Some(pair);
        }
    }
    Ok(found)
}

fn script_path(value: String) -> Option<String> {
    let path = value.replace('\\', "/");
    let lower = path.to_ascii_lowercase();
    if !lower.starts_with("scr/") || !lower.ends_with(".txt") {
        return None;
    }
    VfsPath::new(Mount::Asset, &path).ok()?;
    Some(path)
}

fn dispatch(
    text: &[u8],
    base: u32,
    string: impl Fn(u32) -> Option<String>,
) -> Result<Option<Plan>> {
    // 61D435: mov eax,[edi+60]; compare high case; ja out; jmp [eax*4+table].
    // Use the table, not adjacency of strings, addresses, or episode names.
    let mut result = None;
    for header in text.windows(38).filter(|s| {
        s[0] == 0x8b
            && s[1..4] == [0x47, 0x60, 0x3d]
            && s[8..10] == [0x0f, 0x8f]
            && s[14..16] == [0x0f, 0x84]
            && s[20] == 0x3d
            && s[25..27] == [0x0f, 0x87]
            && s[31..34] == [0xff, 0x24, 0x85]
    }) {
        let count = word(header, 21)?;
        if !(2..=4095).contains(&count) {
            continue;
        }
        let Some(table) = word(header, 34)?.checked_sub(base) else {
            continue;
        };
        let Some(table) = text
            .get(table as usize..)
            .and_then(|v| v.get(..(count as usize + 1) * 4))
        else {
            continue;
        };
        let Some(pair) = pair(text, base, table, &string) else {
            continue;
        };
        ensure!(result.is_none(), "ambiguous Neko opening switch");
        result = Some(pair);
    }
    Ok(result)
}

fn pair(
    text: &[u8],
    base: u32,
    table: &[u8],
    string: &impl Fn(u32) -> Option<String>,
) -> Option<Plan> {
    let offset = |i: usize| Some(word(table, i * 4).ok()?.checked_sub(base)? as usize);
    let a = offset(0)?;
    let b = offset(1)?;
    let c = offset(2)?;
    let block = |p: usize, n: usize| text.get(p..)?.get(..n);
    let call = |at: usize| {
        let bytes = block(at, 5)?;
        if bytes[0] != 0xe8 {
            return None;
        }
        (at + 5)
            .checked_add_signed(word(bytes, 1).ok()? as i32 as isize)
            .filter(|&to| to < text.len())
    };
    // 61D4B6 and 61D508 construct a string literal, pass it to the same
    // PlayScript helper and share the scene-2, zero-tick, ++state tail.
    let first = block(a, 0xad)?;
    let second = block(b, 0x3e)?;
    let third = block(c, 0x24)?;
    if first[..2] != [0x6a, 0]
        || first[0x5b..0x5c] != [0x68]
        || second[0] != 0x68
        || first[0x69] != 0x57
        || second[0x16] != 0x57
        || first[0x88..0x91] != [0xbb, 2, 0, 0, 0, 0x89, 0x5f, 0x68, 0x53]
        || first[0x9c..0xa0] != [0x6a, 0, 0x6a, 0]
        || first[0xa5..0xa9] != [0xff, 0x47, 0x60, 0xe9]
        || second[0x11..0x16] != [0xbb, 2, 0, 0, 0]
        || second[0x3c] != 0xeb
        || (b + 0x3e).checked_add_signed(second[0x3d] as i8 as isize)? != a + 0x8d
        || third[..8] != [0xb8, 3, 0, 0, 0, 0x89, 0x47, 0x68]
        || third[0x14..0x16] != [0x6a, 60]
        || third[0x21..0x24] != [0xff, 0x47, 0x60]
        || call(a + 0x94)? != call(c + 0xc)?
        || call(a + 0xa0)? != call(c + 0x1c)?
        || call(a + 0x64)? != call(b + 0xc)?
        || call(a + 0x83)? != call(b + 0x37)?
        || call(a + 0x75)? != call(b + 0x25)?
    {
        return None;
    }
    let helper = block(call(a + 0x75)?, 0x32)?;
    if helper[0xe..0x10] != [0x50, 0x68]
        || helper[0x29..0x2b] != [0x56, 0xe8]
        || helper[0x2f..0x32] != [0xc2, 4, 0]
        || string(word(helper, 0x10).ok()?)? != "PlayScript : %s"
    {
        return None;
    }
    let opening = [
        script_path(string(word(first, 0x5c).ok()?)?)?,
        script_path(string(word(second, 1).ok()?)?)?,
    ];
    let chapter = (|| {
        // 61D469 installs episode 1. 61D546 requests outer scene 3,
        // transition type 1 / 60 and sets scenario flag 200.
        if first[0xe..0x17] != [0xbd, 1, 0, 0, 0, 0x50, 0x89, 0x6f, 0x6c]
            || third[0x16..0x1c] != [0xbd, 1, 0, 0, 0, 0x55]
            || block(c + 0x2c, 5)? != [0x68, 200, 0, 0, 0]
            || block(c + 0x3b, 6)? != [0x89, 0xaf, 0xc8, 5, 0, 0]
        {
            return None;
        }
        let images = chapter::images(text, c, 1, string)?;
        // 61D598 / 61D5CD / 61D608 each call PlayScript, then jump
        // back to the actual destructor and ++state tail in case 0.
        let script = |i| {
            let p = offset(i)?;
            let (ctor, play, tail) = if i == 3 {
                (9, 0x1e, 0x30)
            } else {
                (12, 0x24, 0x36)
            };
            let b = block(p, tail + 5)?;
            if b[0] != 0x68
                || b[ctor + 5] != 0x57
                || call(p + ctor)? != call(a + 0x64)?
                || call(p + play)? != call(a + 0x75)?
                || b[tail - 2..=tail] != [0x8b, 0xce, 0xe9]
                || (p + tail + 5).checked_add_signed(word(b, tail + 1).ok()? as i32 as isize)?
                    != a + 0x83
            {
                return None;
            }
            script_path(string(word(b, 1).ok()?)?)
        };
        let scripts = [script(3)?, script(4)?, script(5)?];
        let mut seen = std::collections::BTreeSet::new();
        if !opening
            .iter()
            .chain(&scripts)
            .all(|s| seen.insert(s.to_ascii_lowercase()))
        {
            return None;
        }
        let choice = offset(6)?;
        if block(choice + 0x6e, 10)? != [0xc7, 0x47, 0x68, 5, 0, 0, 0, 0x6a, 5, 0xe9] {
            return None;
        }
        // Follow only table entries with a verified call, branch and
        // postdominating common tail. Later episodes use different tails.
        let episode = (|| {
            let mut routes = BTreeMap::new();
            let mut from = vec![scripts[2].clone()];
            for i in 6..=24 {
                if matches!(i, 7 | 10 | 14) {
                    continue;
                }
                let (route, dest) = if matches!(i, 6 | 9 | 13) {
                    let select = choice::branch(
                        text,
                        a,
                        offset(i)?,
                        offset(i + 1)?,
                        offset(i + 2)?,
                        &call,
                        string,
                    )?;
                    let dest = select.scripts.to_vec();
                    (Route::Select(select), dest)
                } else {
                    let path = script(i)?;
                    (Route::Next(path.clone()), vec![path])
                };
                for path in &dest {
                    if !seen.insert(path.to_ascii_lowercase()) {
                        return None;
                    }
                }
                for path in from {
                    routes.insert(path.to_ascii_lowercase(), route.clone());
                }
                from = dest;
            }
            let last = offset(25)?;
            if block(last, 15)?
                != [
                    0xb8, 3, 0, 0, 0, 0xc7, 0x47, 0x6c, 2, 0, 0, 0, 0x89, 0x47, 0x68,
                ]
            {
                return None;
            }
            episodes::Cases {
                text,
                a,
                c,
                offset: &offset,
                call: &call,
                string,
            }
            .extend(&mut routes, from, &mut seen);
            Some(routes)
        })()
        .unwrap_or_default();
        Some(Card {
            images,
            scripts,
            episode,
        })
    })();
    Some(Plan { opening, chapter })
}

#[cfg(test)]
mod tests {
    use super::*;
    fn inject(buf: &mut [u8], p: usize, val: u32) {
        buf[p..p + 4].copy_from_slice(&val.to_le_bytes());
    }
    // Nonadjacent data, table and bodies. Addresses are intentionally
    // unrelated to a real PE. These fields alone are not executable code.
    fn fixture() -> Vec<u8> {
        let mut text = vec![0; 1024];
        text[0..4].copy_from_slice(&[0x8b, 0x47, 0x60, 0x3d]);
        text[8..10].copy_from_slice(&[0x0f, 0x8f]);
        text[14..16].copy_from_slice(&[0x0f, 0x84]);
        text[20] = 0x3d;
        inject(&mut text, 21, 2);
        text[25..27].copy_from_slice(&[0x0f, 0x87]);
        text[31..34].copy_from_slice(&[0xff, 0x24, 0x85]);
        inject(&mut text, 34, 0x1040);
        let (a, b, c, helper) = (320usize, 500usize, 760usize, 128usize);
        for (i, p) in [a, b, c].into_iter().enumerate() {
            inject(&mut text, 64 + i * 4, 0x1000 + p as u32);
        }
        text[a] = 0x6a;
        text[a + 0x5b] = 0x68;
        inject(&mut text, a + 0x5c, 80);
        text[a + 0x69] = 0x57;
        text[a + 0x88..a + 0x91].copy_from_slice(&[0xbb, 2, 0, 0, 0, 0x89, 0x5f, 0x68, 0x53]);
        text[a + 0x9c..a + 0xa0].copy_from_slice(&[0x6a, 0, 0x6a, 0]);
        text[a + 0xa5..a + 0xa9].copy_from_slice(&[0xff, 0x47, 0x60, 0xe9]);
        text[b] = 0x68;
        inject(&mut text, b + 1, 14);
        text[b + 0x11..b + 0x17].copy_from_slice(&[0xbb, 2, 0, 0, 0, 0x57]);
        text[b + 0x3c] = 0xeb;
        text[b + 0x3d] = ((a + 0x8d) as isize - (b + 0x3e) as isize) as u8;
        text[c..c + 8].copy_from_slice(&[0xb8, 3, 0, 0, 0, 0x89, 0x47, 0x68]);
        text[c + 0x14..c + 0x16].copy_from_slice(&[0x6a, 60]);
        text[c + 0x21..c + 0x24].copy_from_slice(&[0xff, 0x47, 0x60]);
        for (p, q, target) in [
            (a + 0x94, c + 12, 945),
            (a + 0xa0, c + 0x1c, 944),
            (a + 0x64, b + 12, 943),
            (a + 0x83, b + 0x37, 942),
            (a + 0x75, b + 0x25, helper),
        ] {
            for at in [p, q] {
                text[at] = 0xe8;
                inject(
                    &mut text,
                    at + 1,
                    (target as u32).wrapping_sub((at + 5) as u32),
                );
            }
        }
        text[helper + 14..helper + 16].copy_from_slice(&[0x50, 0x68]);
        inject(&mut text, helper + 16, 23);
        text[helper + 0x29..helper + 0x2b].copy_from_slice(&[0x56, 0xe8]);
        text[helper + 0x2f..helper + 0x32].copy_from_slice(&[0xc2, 4, 0]);
        text
    }
    fn literal(va: u32) -> Option<String> {
        match va {
            80 => Some("scr\\chapter\\alpha.txt".into()),
            14 => Some("scr\\chapter\\other.txt".into()),
            23 => Some("PlayScript : %s".into()),
            _ => None,
        }
    }
    fn script() -> Result<Script> {
        Script::new(
            [
                NEKO_HEADER,
                &1u32.to_le_bytes(),
                &crate::tests::node(1, 99, 6, b""),
            ]
            .concat(),
        )
    }
    #[test]
    fn compiled_play_script_replaces_the_finished_script_and_stops_at_outer_scene() -> Result<()> {
        let names = dispatch(&fixture(), 0x1000, literal)?.unwrap();
        let mut script = script()?;
        script.native_route = Route::at("__neko/SCR/chapter/alpha.txt", names.clone());
        let mut s = State {
            pc: 1,
            ..Default::default()
        };
        assert!(matches!(script.step(&mut s)?, Output::Frame));
        assert_eq!(s.pc, 99);
        assert!(matches!(script.step(&mut s)?, Output::EnterScript));
        assert_eq!(s.neko.script.as_deref(), Some("scr/chapter/other.txt"));
        assert!(!s.halted && s.neko.stack.is_empty() && !s.neko.flow);
        assert_eq!(s.pc, 0);
        s.neko = serde_json::from_slice(&serde_json::to_vec(&s.neko)?)?;
        script.native_route = Route::at(s.neko.script.as_deref().unwrap(), names);
        s.pc = script.first;
        assert!(matches!(script.step(&mut s)?, Output::Frame));
        assert!(
            script
                .step(&mut s)
                .err()
                .unwrap()
                .to_string()
                .contains("outer scene 3")
        );
        Ok(())
    }
    #[test]
    fn compiled_route_never_overrides_a_caller_or_infers_from_the_file_name() -> Result<()> {
        let names = dispatch(&fixture(), 0x1000, literal)?.unwrap();
        assert!(Route::at("other/chapter/alpha.txt", names.clone()).is_none());
        let mut script = script()?;
        script.native_route = Route::at("scr/chapter/alpha.txt", names);
        let mut s = State {
            pc: 99,
            ..Default::default()
        };
        s.neko.stack.push((Some("flow/caller.txt".into()), 45));
        assert!(matches!(script.step(&mut s)?, Output::Switch));
        assert_eq!(s.neko.script.as_deref(), Some("flow/caller.txt"));
        assert_eq!(s.pc, 45);
        Ok(())
    }
    #[test]
    fn compiled_dispatch_rejects_changed_succession_unpaired_helper_and_bad_asset_paths()
    -> Result<()> {
        for off in [
            34,
            320 + 0xa5,
            500 + 0x26,
            500 + 0x3d,
            760 + 0x14,
            128 + 0x2a,
        ] {
            let mut data = fixture();
            data[off] ^= 1;
            assert!(dispatch(&data, 0x1000, literal)?.is_none());
        }
        assert!(dispatch(&fixture()[..775], 0x1000, literal)?.is_none());
        for invalid in ["scr/../other.txt", "flow/other.txt", "scr/other.exe"] {
            assert!(
                dispatch(&fixture(), 0x1000, |p| if p == 14 {
                    Some(invalid.into())
                } else {
                    literal(p)
                })?
                .is_none()
            );
        }
        Ok(())
    }
    #[test]
    #[ignore = "requires the local 2007 player"]
    fn mounted_compiled_opening() -> Result<()> {
        let exe = std::fs::read(std::env::var("NEKO_PLAYER_2007")?)?;
        let pe = PeData::parse(&exe)?;
        let pair = opening(&pe)?.context("missing native opening dispatch")?;
        assert_eq!(
            pair.opening,
            ["scr/00.EP01/se_000_000.txt", "scr/00.EP01/se_000_000a.txt"]
        );
        let card = pair
            .chapter
            .as_ref()
            .context("missing chapter card or continuation")?;
        assert_eq!(
            card.images,
            [
                "obj/m_000_000.bmp",
                "obj/m_000_001.bmp",
                "obj/m_000_002.bmp"
            ]
        );
        assert_eq!(
            card.scripts,
            [
                "scr/00.EP01/se_000_001.txt",
                "scr/00.EP01/se_000_002.txt",
                "scr/00.EP01/se_000_003.txt"
            ]
        );
        let mut script = script()?;
        script.native_route = Route::at("__neko/scr/00.EP01/se_000_000.txt", pair.clone());
        let mut s = State {
            pc: 99,
            ..Default::default()
        };
        assert!(matches!(script.step(&mut s)?, Output::EnterScript));
        assert_eq!(
            s.neko.script.as_deref(),
            Some("scr/00.EP01/se_000_000a.txt")
        );
        s.pc = 99;
        script.native_route = Route::at(s.neko.script.as_deref().unwrap(), pair.clone());
        let Output::NekoChapter(names) = script.step(&mut s)? else {
            panic!("missing scene 3")
        };
        assert_eq!(names, card.images);
        s.neko.chapter.bind(names, [[800, 600]; 3])?;
        for _ in 0..671 {
            assert!(!s.neko.chapter.tick(&mut s.scene, &InputFrame::default(), 0));
        }
        assert!(s.neko.chapter.tick(&mut s.scene, &InputFrame::default(), 0));
        for expected in &card.scripts {
            s.pc = 99;
            assert!(matches!(script.step(&mut s)?, Output::EnterScript));
            assert_eq!(s.neko.script.as_ref(), Some(expected));
            script.native_route = Route::at(expected, pair.clone());
        }
        assert!(matches!(script.native_route, Some(Route::Select(_))));
        for i in [3, 6, 10] {
            let entry = format!("scr/00.EP01/se_000_{i:03}.txt");
            let Some(Route::Select(branch)) = Route::at(&entry, pair.clone()) else {
                panic!("missing branch after {entry}")
            };
            for (slot, path) in branch.scripts.iter().enumerate() {
                assert_eq!(path, &format!("scr/00.EP01/se_000_{:03}.txt", i + slot + 1));
                let Some(Route::Next(join)) = Route::at(path, pair.clone()) else {
                    panic!("missing join")
                };
                assert_eq!(join, format!("scr/00.EP01/se_000_{:03}.txt", i + 3));
            }
        }
        assert!(matches!(
            Route::at("scr/00.EP01/se_000_022.txt", pair.clone()),
            Some(Route::Episode(2, ..))
        ));
        Ok(())
    }
}
