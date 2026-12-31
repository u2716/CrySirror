// SPDX-License-Identifier: MPL-2.0
//! A filter with an empty destination surface and a single ANM1 source.
//! Full-surface copies can sample a crop directly, without allocating
//! a new texture or opening the sheet again for each frame.
use super::*;

#[derive(Default)]
pub(in crate::pajamas) struct Sheets(pub(in crate::pajamas) BTreeMap<String, Vec<u8>>);

// LYRSADV 436f90: ten independent bindings at picture+99c.
// Keep the names across saves and copies, never host resource handles.
#[derive(Default, Clone, Serialize, Deserialize)]
pub(super) struct Programs {
    pub(super) names: [Option<String>; 10],
    pub(super) active: Option<usize>,
}
impl Programs {
    pub(super) fn valid(&self) -> bool {
        self.names
            .iter()
            .flatten()
            .all(|v| !v.is_empty() && v.len() <= 512)
            && self
                .active
                .is_none_or(|i| self.names.get(i).is_some_and(Option::is_some))
    }
}

#[derive(Clone, Serialize, Deserialize)]
pub(super) struct Animation {
    pub(super) screen: bool,
    frames: Vec<([i32; 4], u32)>,
    next: usize,
    wait: u32,
    gated: bool,
    // Remaining 22 commands at each frame boundary, including the end.
    #[serde(default)]
    clear_children: BTreeMap<usize, u32>,
    // Before this field existed, all accepted programs terminated with 19.
    #[serde(default)]
    stop_at_end: bool,
}
impl Animation {
    pub(super) fn valid(&self) -> bool {
        !self.frames.is_empty()
            && self.frames.len() <= 1024
            && self.next <= self.frames.len()
            && self.clear_children.iter().all(|(&at, &count)| {
                (self.next..=self.frames.len()).contains(&at) && (1..=16384).contains(&count)
            })
            && self.frames.iter().all(|&([u, v, w, h], ticks)| {
                (1..=16384).contains(&w)
                    && (1..=16384).contains(&h)
                    && (0..=16384 - w).contains(&u)
                    && (0..=16384 - h).contains(&v)
                    && ticks > 0
            })
    }
    pub(super) fn parse(data: &[u8], size: [i32; 2], screen: bool) -> Result<(String, Self)> {
        ensure!(
            data.starts_with(b"ANM1") && word(data, 4)? == 1,
            "expected single-source PJADV ANM1 filter"
        );
        let (start, end) = (word(data, 8)? as usize, word(data, 12)? as usize);
        ensure!(
            start >= 48 && start <= end && end <= data.len() && end - start <= 65536,
            "invalid ANM1 filter bounds"
        );
        let source = sjis(&data[17..48])?;
        let mut p = start;
        let mut read = || -> Result<u32> {
            let n = word(&data[..end], p)?;
            p += 4;
            Ok(n)
        };
        let mut frames = Vec::new();
        let mut clear_children = BTreeMap::new();
        let mut op = read()?;
        // 41F6FC enters 10004 until the visibility mask matches 5.
        let gated = op == 27;
        if gated {
            op = read()?;
        }
        loop {
            // 41F1BA stops the interpreter. 41F608 releases the owner.
            if matches!(op, 0 | 19) {
                break;
            }
            if op == 22 {
                ensure!(
                    !frames.is_empty(),
                    "ANM1 child clear before first surface copy"
                );
                *clear_children.entry(frames.len()).or_insert(0u32) += 1;
                op = read()?;
                continue;
            }
            ensure!(op == 24, "unsupported ANM1 filter instruction {op}");
            // 41F64F -> 4345B0. A partial blit would need a retained
            // destination. Reject it instead of presenting a partial sprite.
            ensure!(
                read()? == u32::from(data[16]) && read()? == 0 && read()? == 0,
                "invalid ANM1 filter source or destination"
            );
            let (w, h) = (read()? as i32, read()? as i32);
            ensure!([w, h] == size, "partial ANM1 destination");
            let (u, v) = (read()? as i32, read()? as i32);
            ensure!(read()? == 5, "missing ANM1 filter delay");
            // 41F226 divides the signed duration by 17. The same tick
            // executes both the copy and the first delay step (420110).
            let ticks = ((read()? as i32) / 17).max(1) as u32;
            frames.push(([u, v, w, h], ticks));
            op = read()?;
        }
        let state = Self {
            screen,
            frames,
            next: 0,
            wait: 0,
            gated,
            clear_children,
            stop_at_end: op == 0,
        };
        ensure!(
            state.valid() && !source.is_empty(),
            "invalid ANM1 filter frames"
        );
        Ok((source, state))
    }
}
impl Settings {
    pub(in crate::pajamas) fn tick_sheets(&mut self, scene: &mut Scene) -> bool {
        let mut dirty = false;
        let mut releases = Vec::new();
        let pictures = &mut self.picture_ops;
        for (&slot, anim) in &mut pictures.sheets {
            // An explicit stop unlinks the cursor but keeps the blit and
            // bindings. It can never subsequently fall through to opcode 19.
            if pictures
                .programs
                .get(&slot)
                .is_some_and(|p| p.active.is_none())
            {
                continue;
            }
            let Some(sprite) = scene.sprites.get_mut(&slot) else {
                continue;
            };
            let Some([w, h]) = sprite.size else { continue };
            if anim.gated {
                if pictures.hidden.contains(&slot) {
                    continue;
                }
                anim.gated = false;
                // 41ED1E clears an existing wait, resuming on the following tick.
                continue;
            }
            if anim.wait > 0 {
                anim.wait -= 1;
                continue;
            }
            if let Some(count) = anim.clear_children.get_mut(&anim.next) {
                // 41F61A / 42033F resets the cursor state after the
                // removal. 420270 prevents a second dispatch this pass.
                *count -= 1;
                if *count == 0 {
                    anim.clear_children.remove(&anim.next);
                }
                releases.push((slot, false));
                continue;
            }
            let Some(&([u, v, r, b], ticks)) = anim.frames.get(anim.next) else {
                if anim.stop_at_end {
                    if let Some(p) = pictures.programs.get_mut(&slot) {
                        p.active = None;
                    }
                } else {
                    releases.push((slot, true));
                }
                continue;
            };
            if u >= 0 && v >= 0 && u <= w - r && v <= h - b {
                sprite.crop = Some([u, v, r, b]);
                dirty = true;
            }
            anim.next += 1;
            anim.wait = ticks.saturating_sub(1);
        }
        // Native 43A98D immediately excludes a marked owner from lookup
        // and drawing. Sweep after this traversal so children can share
        // the parent's source texture without invalidating the iterator.
        for (slot, owner) in releases {
            if owner {
                self.release_picture(scene, slot);
                dirty = true;
            } else {
                dirty |= self.release_children(scene, slot);
            }
        }
        dirty
    }
}
impl Script {
    pub(crate) fn load_sheets(&mut self, fs: &dyn ClientStorage, roots: &[String]) -> Result<()> {
        let mut needed = self
            .defs
            .values()
            .filter(|body| {
                let kind = field(body, "type").unwrap_or("normal");
                if field(body, "src").is_some() {
                    kind.eq_ignore_ascii_case("normal")
                        && field(body, "anime").is_some_and(|a| a.to_ascii_lowercase().ends_with(".anm"))
                } else {
                    kind.eq_ignore_ascii_case("filter")
                }
            })
            .filter_map(|body| field(body, "anime").map(str::to_ascii_lowercase))
            .collect::<BTreeSet<_>>();
        // 413ac2 reads the raw file index, even when slot and track
        // are runtime expressions. Keep the existing worker and budget.
        for (i, &start) in self.starts.iter().enumerate() {
            if start {
                self.need_menu_program(i * 4, &mut needed)?;
            }
            if start
                && word(&self.code, i * 4)? == 0x04050104
                && let Ok(name) = self.file(word(&self.code, i * 4 + 12)?)
            {
                needed.insert(name.to_ascii_lowercase());
            }
        }
        let mut budget = 0usize;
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
                let asset = fs.open_asset(&VfsPath::new(Mount::Asset, &path)?)?;
                let data = read_all(asset.as_ref(), 65536)?;
                budget += data.len();
                ensure!(budget <= 8 << 20, "PJADV filter program budget exceeded");
                self.anim_sheets.0.insert(key, data);
            }
        }
        Ok(())
    }
    pub(in crate::pajamas) fn sheet(
        &self,
        s: &mut State,
        slot: i32,
        body: &str,
    ) -> Result<Option<Output>> {
        let show = field(body, "show") != Some("0");
        s.pj.picture_ops.visibility(slot, show);
        if field(body, "src").is_some()
            || !field(body, "type").is_some_and(|v| v.eq_ignore_ascii_case("filter"))
        {
            return Ok(None);
        }
        let Some(anim) = field(body, "anime") else {
            return Ok(None);
        };
        let data = self
            .anim_sheets
            .0
            .get(&anim.to_ascii_lowercase())
            .with_context(|| format!("missing PJADV animation {anim}"))?;
        let number = |k: &str| -> Result<i32> {
            Ok(field(body, k)
                .with_context(|| format!("missing filter {k}"))?
                .parse()?)
        };
        let size = [number("xsize")?, number("ysize")?];
        let screen = field(body, "layer").is_some_and(|v| v.eq_ignore_ascii_case("l_screen"));
        let (source, mut animation) = Animation::parse(data, size, screen)?;
        animation.gated &= !show;
        let sp = s
            .scene
            .sprites
            .get_mut(&slot)
            .context("filter without sprite")?;
        sp.crop = Some(animation.frames[0].0);
        let scale = field(body, "scale").unwrap_or("100").parse::<i32>()?;
        ensure!(scale.unsigned_abs() <= 65536, "invalid filter scale");
        s.pj.transforms.insert(
            slot,
            [
                field(body, "xcenter").unwrap_or("0").parse()?,
                field(body, "ycenter").unwrap_or("0").parse()?,
                0,
                scale,
            ],
        );
        let programs = s.pj.picture_ops.programs.entry(slot).or_default();
        programs.names[0] = Some(anim.to_ascii_lowercase());
        programs.active = Some(0);
        s.pj.picture_ops.sheets.insert(slot, animation);
        Ok(Some(Output::Picture(slot, source)))
    }
}

impl Settings {
    pub(crate) fn validate_sheet(&self, slot: i32, [w, h]: [i32; 2]) -> Result<()> {
        if let Some(anim) = self.picture_ops.sheets.get(&slot) {
            ensure!(
                anim.frames
                    .iter()
                    .all(|&([u, v, r, b], _)| u as i64 + r as i64 <= w as i64
                        && v as i64 + b as i64 <= h as i64),
                "PJADV filter rectangle exceeds texture"
            );
        }
        Ok(())
    }
}

impl Pictures {
    // 4201e0 discards the interpreter, not the destination pixels.
    fn stop_sheet(&mut self, slot: i32, track: usize) {
        if let Some(programs) = self.programs.get_mut(&slot)
            && (track >= 10 || programs.active == Some(track))
        {
            programs.active = None;
            if let Some(a) = self.sheets.get_mut(&slot) {
                a.gated = false;
                a.wait = 0;
                a.next = a.frames.len();
                a.clear_children.clear();
            }
        }
    }
}

impl Script {
    fn dynamic_sheet(&self, s: &State, slot: i32, name: &str) -> Result<(String, Animation)> {
        let sprite = s
            .scene
            .sprites
            .get(&slot)
            .context("PJADV program requires a sized destination")?;
        let size = sprite
            .crop
            .map(|[_, _, w, h]| [w, h])
            .or(sprite.size)
            .context("PJADV missing destination dimensions")?;
        let bytes = self
            .anim_sheets
            .0
            .get(name)
            .with_context(|| format!("missing PJADV program {name}"))?;
        let screen = s.pj.picture_ops.sheets.get(&slot).is_some_and(|a| a.screen);
        Animation::parse(bytes, size, screen)
    }
    pub(in crate::pajamas) fn program_step(
        &self,
        s: &mut State,
        op: u32,
        pos: usize,
    ) -> Result<Output> {
        let arg = |i: usize| word(&self.code, pos + i * 4);
        let slot = s.pj.planes.slot(value(s, arg(1)?)?);
        let track = value(s, arg(2)?)? as u32 as usize;
        let exists = s.scene.pictures.contains_key(&slot) || s.scene.sprites.contains_key(&slot);
        match op {
            0x04050104 => {
                // 413aa4: binding does not run the program or touch the image.
                let name = self.file(arg(3)?)?.to_ascii_lowercase();
                ensure!(track < 10, "invalid PJADV animation track");
                if exists {
                    self.dynamic_sheet(s, slot, &name)?;
                    s.pj.picture_ops.stop_sheet(slot, track);
                    s.pj.picture_ops.programs.entry(slot).or_default().names[track] = Some(name);
                }
            }
            0x04050203 => {
                // 413a23 reads three operands despite the low byte. Mode
                // controls transform cleanup at 42021d. Full-surface blits
                // change no transform channels.
                let _mode = value(s, arg(3)?)?;
                ensure!(exists, "missing PJADV animation target");
                let programs = s.pj.picture_ops.programs.get(&slot);
                let chosen = if track == u32::MAX as usize {
                    // 436e00 starts all bound programs. This renderer can
                    // replace one destination with one full-frame sheet.
                    let mut matches = programs
                        .into_iter()
                        .flat_map(|p| p.names.iter().enumerate())
                        .filter_map(|(i, n)| n.as_ref().map(|name| (i, name)));
                    let first = matches.next();
                    ensure!(matches.next().is_none(), "simultaneous PJADV ANM1 tracks");
                    first
                } else {
                    ensure!(track < 10, "invalid PJADV animation track");
                    programs
                        .and_then(|p| p.names[track].as_ref())
                        .map(|name| (track, name))
                };
                let Some((index, name)) = chosen else {
                    // 436e70 first stops *all* tracks, even when the
                    // requested slot does not have a program.
                    s.pj.picture_ops.stop_sheet(slot, 10);
                    return Ok(Output::Continue);
                };
                let (source, mut animation) = self.dynamic_sheet(s, slot, name)?;
                animation.gated &= s.pj.picture_ops.hidden.contains(&slot);
                s.pj.picture_ops.programs.get_mut(&slot).unwrap().active = Some(index);
                s.scene.sprites.get_mut(&slot).unwrap().crop = Some(animation.frames[0].0);
                s.pj.picture_ops.sheets.insert(slot, animation);
                s.scene.dirty = true;
                return Ok(Output::Picture(slot, source));
            }
            // 436f60 treats unsigned indices >= 10 as stop-all.
            0x04050303 => s.pj.picture_ops.stop_sheet(slot, track),
            _ => unreachable!(),
        }
        Ok(Output::Continue)
    }
}

#[cfg(test)]
mod program_tests {
    use super::*;
    fn fixture(words: &[u32]) -> Result<(Script, State)> {
        let mut code = PJ_HEADER.to_vec();
        code.resize(32, 0);
        code.extend(words.iter().flat_map(|w| w.to_le_bytes()));
        let mut names = b"PJADV_FL0001".to_vec();
        names.extend(1u32.to_le_bytes());
        names.extend(b"Test.anm");
        names.resize(48, 0);
        let mut script = Script::new(code, vec![], names)?;
        let mut sheet = b"ANM1".to_vec();
        for v in [1u32, 48, 0] {
            sheet.extend(v.to_le_bytes());
        }
        sheet.push(0);
        sheet.extend(b"atlas.epa");
        sheet.resize(48, 0);
        for v in [
            24u32, 0, 0, 0, 8, 4, 0, 0, 5, 17, 24, 0, 0, 0, 8, 4, 0, 4, 5, 17, 19,
        ] {
            sheet.extend(v.to_le_bytes());
        }
        let n = sheet.len() as u32;
        sheet[12..16].copy_from_slice(&n.to_le_bytes());
        script.anim_sheets.0.insert("test.anm".into(), sheet);
        let mut state = State::default();
        state.pc = 32;
        state.scene.set_sprite(2, 40, 50);
        state.scene.sprites.get_mut(&2).unwrap().size = Some([8, 4]);
        state.scene.pictures.insert(2, "old.epa".into());
        Ok((script, state))
    }
    #[test]
    fn binding_stopping_and_restarting_preserve_the_last_blit() -> Result<()> {
        let (p, mut s) = fixture(&[
            0x04050104, 2, 3, 1, 0x04050203, 2, 3, 0, 0x04050303, 2, 4, 0x04050303, 2, 3,
            0x04050203, 2, 0x0fffffff, 2, 0x04050303, 2, 10,
        ])?;
        p.step(&mut s)?;
        assert_eq!(s.scene.pictures[&2], "old.epa");
        assert!(s.scene.sprites[&2].crop.is_none());
        assert!(matches!(p.step(&mut s)?,Output::Picture(2,ref name) if name=="atlas.epa"));
        assert_eq!(s.pc, 64);
        s.scene.pictures.insert(2, "atlas.epa".into());
        s.scene.sprites.get_mut(&2).unwrap().size = Some([8, 8]);
        assert!(s.pj.tick_sheets(&mut s.scene));
        p.step(&mut s)?;
        assert!(s.pj.tick_sheets(&mut s.scene));
        assert_eq!(s.scene.sprites[&2].crop, Some([0, 4, 8, 4]));
        p.step(&mut s)?;
        assert!(!s.pj.tick_sheets(&mut s.scene));
        assert_eq!(s.scene.sprites[&2].crop, Some([0, 4, 8, 4]));
        s.pj.picture_ops = serde_json::from_slice(&serde_json::to_vec(&s.pj.picture_ops)?)?;
        assert!(matches!(p.step(&mut s)?, Output::Picture(2, _)));
        assert_eq!(s.scene.sprites[&2].crop, Some([0, 0, 8, 4]));
        p.step(&mut s)?;
        assert!(!s.pj.tick_sheets(&mut s.scene));
        assert_eq!(s.scene.sprites[&2].pose[..2], [40, 50]);
        assert_eq!(s.pc as usize, p.code.len());
        Ok(())
    }
    #[test]
    fn clear_children_yields_then_owner_release_drops_all_bindings() -> Result<()> {
        let slot = crate::pj_buttons::Groups::key(2, 0)?;
        let (mut p, mut s) = fixture(&[
            0x04050104,
            slot as u32,
            0,
            1,
            0x04050104,
            slot as u32,
            9,
            1,
            0x04050203,
            slot as u32,
            9,
            0,
        ])?;
        let sheet = p.anim_sheets.0.get_mut("test.anm").unwrap();
        sheet.splice(88..88, 22u32.to_le_bytes());
        let n = sheet.len() as u32;
        sheet[12..16].copy_from_slice(&n.to_le_bytes());
        s.pj.groups.register(slot, [0, 0, 8, 4], 32, None)?;
        s.scene.set_sprite(slot, 10, 20);
        s.scene.sprites.get_mut(&slot).unwrap().size = Some([8, 4]);
        s.pj.groups
            .entries
            .get_mut(&slot)
            .unwrap()
            .children
            .push(8192);
        s.scene.set_sprite(8192, 10, 20);
        s.scene.pictures.insert(8192, "child.epa".into());
        s.pj.alpha.insert(8192, 10);
        p.step(&mut s)?;
        p.step(&mut s)?;
        assert!(matches!(p.step(&mut s)?, Output::Picture(k, _) if k == slot));
        s.scene.pictures.insert(slot, "atlas.epa".into());
        s.scene.sprites.get_mut(&slot).unwrap().size = Some([8, 8]);
        assert!(s.pj.tick_sheets(&mut s.scene));
        assert!(s.scene.sprites.contains_key(&8192));
        let mut s: State = serde_json::from_slice(&serde_json::to_vec(&s)?)?;
        assert!(s.pj.tick_sheets(&mut s.scene));
        assert!(!s.scene.pictures.contains_key(&8192));
        assert!(!s.pj.alpha.contains_key(&8192));
        assert!(s.pj.groups.entries[&slot].children.is_empty());
        assert_eq!(s.scene.sprites[&slot].crop, Some([0, 0, 8, 4]));
        assert_eq!(s.pj.picture_ops.programs[&slot].active, Some(9));
        assert!(s.pj.tick_sheets(&mut s.scene));
        assert_eq!(s.scene.sprites[&slot].crop, Some([0, 4, 8, 4]));
        assert!(s.pj.tick_sheets(&mut s.scene));
        assert!(!s.scene.sprites.contains_key(&slot));
        assert!(!s.pj.groups.entries.contains_key(&slot));
        assert!(!s.pj.picture_ops.programs.contains_key(&slot));
        assert_eq!(s.scene.pictures[&2], "old.epa");
        Ok(())
    }

    #[test]
    fn natural_stop_keeps_last_copy_and_can_restart() -> Result<()> {
        let (mut p, mut s) = fixture(&[
            0x04050104, 2, 0, 1, 0x04050203, 2, 0, 0, 0x04050203, 2, 0, 0,
        ])?;
        let sheet = p.anim_sheets.0.get_mut("test.anm").unwrap();
        let terminal = sheet.len() - 4;
        sheet[terminal..].copy_from_slice(&0u32.to_le_bytes());
        p.step(&mut s)?;
        p.step(&mut s)?;
        s.scene.sprites.get_mut(&2).unwrap().size = Some([8, 8]);
        assert!(s.pj.tick_sheets(&mut s.scene));
        assert!(s.pj.tick_sheets(&mut s.scene));
        assert!(!s.pj.tick_sheets(&mut s.scene));
        assert_eq!(s.pj.picture_ops.programs[&2].active, None);
        assert_eq!(s.scene.sprites[&2].crop, Some([0, 4, 8, 4]));
        assert!(matches!(p.step(&mut s)?, Output::Picture(2, _)));
        assert_eq!(s.scene.sprites[&2].crop, Some([0, 0, 8, 4]));
        Ok(())
    }

    #[test]
    fn invalid_indices_and_multiple_active_sources_are_not_silently_reduced() -> Result<()> {
        let (p, mut s) = fixture(&[0x04050104, 2, 10, 1])?;
        assert!(p.step(&mut s).is_err());
        let (p, mut s) = fixture(&[
            0x04050104, 2, 0, 1, 0x04050104, 2, 9, 1, 0x04050203, 2, 0x0fffffff, 0,
        ])?;
        p.step(&mut s)?;
        p.step(&mut s)?;
        assert!(p.step(&mut s).is_err());
        assert_eq!(s.scene.pictures[&2], "old.epa");
        assert!(s.scene.sprites[&2].crop.is_none());
        Ok(())
    }
}
