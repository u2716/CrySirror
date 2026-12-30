// SPDX-License-Identifier: MPL-2.0
//! Start.exe registers the SCR 5.1 handlers at 4D28C0. Operand offsets
//! are unaligned, including the dword in the nine-byte script switch.
use super::*;
use crysirror_core::service::PcmBus;
pub(super) const VOICE: u32 = 129;
#[derive(Default)]
pub(super) struct State {
    pub(super) skip_mode: bool,
    pub(super) auto_mode: bool,
    pub(super) auto_at: u64,
    pub(super) voices: std::collections::VecDeque<(String, String)>,
    pub(super) route_names: Vec<String>,
    pub(super) item_names: Vec<String>,
    pub(super) members: Vec<Vec<String>>,
    pub(super) mounted: std::collections::BTreeSet<String>,
    pub(super) values: BTreeMap<i32, i32>,
    pub(super) label: String,
    pub(super) messages: messages::Messages,
    pub(super) groups: Vec<Vec<usize>>,
    pub(super) pending: Option<usize>,
    pub(super) music: Option<i32>,
    pub(super) tracks: usize,
    pub(super) effects: std::collections::BTreeSet<u32>,
    pub(super) point: i32,
    pub(super) files: Vec<String>,
}
impl State {
    pub(super) fn new(route_names: Vec<String>) -> Self {
        let (item_names, route_names) = if route_names.len() >= 8 {
            (route_names[..8].to_vec(), route_names[8..].to_vec())
        } else {
            (vec![], route_names)
        };
        Self {
            item_names,
            route_names,
            ..Default::default()
        }
    }
    pub(super) fn set_profile(&mut self, prologue: u16) {
        self.values.insert(10, prologue.into());
    }
    pub(super) fn pending_effects(&self, audio: &PreparedAudioChannels) -> bool {
        audio.is_pending(VOICE)
            || (0..self.tracks).any(|i| audio.is_pending(160 + i as u32))
            || self.effects.iter().any(|&id| audio.is_pending(id))
    }
    pub(super) fn wait_result(&mut self, skipped: bool) {
        // 4BABD0 sets the named wait_skiped variable (slot 25).
        self.values.insert(25, i32::from(skipped));
    }
    pub(super) fn choose(&mut self, i: i32) {
        self.values.insert(0, i);
    }
    pub(super) fn get(&self, n: i32) -> i32 {
        self.values.get(&n).copied().unwrap_or_default()
    }
    fn arg(&self, n: i32, indirect: bool) -> i32 {
        if indirect { self.get(n) } else { n }
    }
    fn value(&mut self, op: u16, b: &[u8]) -> Result<()> {
        let l = long(b, 8)?;
        let r = long(b, 12)?;
        let x = if op == 1 && b[4] & 10 == 8 {
            0
        } else {
            self.arg(l, b[4] & 2 != 0)
        };
        let y = self.arg(r, b[4] & 32 != 0);
        let out = if op == 1 {
            match b[5] {
                0 => y,
                1 => x.wrapping_add(y),
                2 => x.wrapping_sub(y),
                3 => x.wrapping_mul(y),
                4 => x.checked_div(y).context("division")?,
                5 => x.checked_rem(y).context("remainder")?,
                6 => x & y,
                7 => x | y,
                8 => x ^ y,
                9 => !y,
                10 => x.wrapping_shl(y as u32),
                11 => x.wrapping_shr(y as u32),
                n => bail!("unknown arithmetic {n}"),
            }
        } else {
            i32::from(match b[5] {
                0 => x == y,
                1 => x != y,
                2 => x < y,
                3 => x <= y,
                4 => x > y,
                5 => x >= y,
                6 => x != 0 && y != 0,
                7 => x != 0 || y != 0,
                n => bail!("unknown comparison {n}"),
            })
        };
        self.values.insert(word(b, 6)? as i32, out);
        Ok(())
    }
}
pub(super) struct Directory {
    pub names: Vec<String>,
    pub groups: Vec<Vec<usize>>,
    pub members: Vec<Vec<String>>,
}
pub(super) fn directory(b: &[u8]) -> Result<Directory> {
    // First entry is empty. Validate both of the engine's fixed startup
    // paths before accepting a candidate directory inside the parameter block.
    let key: Vec<_> = "数値設定.scr"
        .encode_utf16()
        .flat_map(u16::to_le_bytes)
        .collect();
    let mut names = vec![];
    let mut members = vec![];
    let at = b
        .windows(key.len())
        .position(|w| w == key)
        .context("SCR parameter directory")?;
    let count_at = at.checked_sub(9).context("short SCR directory")?;
    let count = long(b, count_at)?;
    ensure!((5..=65536).contains(&count), "invalid SCR directory");
    let mut pos = count_at + 4;
    for _ in 0..count {
        let len = word(b, pos)? as usize;
        pos += 2;
        ensure!(len % 2 == 0 && len <= 4096, "invalid UTF16 length");
        let raw = b.get(pos..pos + len).context("short SCR filename")?;
        names.push(String::from_utf16(
            &raw.chunks_exact(2)
                .map(|w| u16::from_le_bytes([w[0], w[1]]))
                .collect::<Vec<_>>(),
        )?);
        pos += len;
        let extra = *b.get(pos).context("missing file type")?;
        pos += 1;
        let mut children = vec![];
        if extra != 0 {
            let parts = long(b, pos)?;
            ensure!((0..=4096).contains(&parts), "group size");
            pos += 4;
            for _ in 0..parts {
                let len = word(b, pos)? as usize;
                ensure!(len % 2 == 0 && len <= 4096, "invalid member name");
                pos += 2 + len;
                ensure!(pos <= b.len(), "truncated member");
                children.push(String::from_utf16(
                    &b[pos - len..pos]
                        .chunks_exact(2)
                        .map(|r| u16::from_le_bytes([r[0], r[1]]))
                        .collect::<Vec<_>>(),
                )?);
            }
        }
        members.push(children);
    }
    ensure!(
        names.first().is_some_and(String::is_empty)
            && names.get(4).is_some_and(|n| n == "スタート.scr"),
        "SCR name table"
    );
    let groups_count = long(b, pos)?;
    pos += 4;
    ensure!((0..=65536).contains(&groups_count), "asset groups");
    let mut groups = vec![];
    for _ in 0..groups_count {
        let n = *b.get(pos).context("short group")?;
        pos += 1;
        let mut group = vec![];
        for _ in 0..n {
            group.push(usize::try_from(long(b, pos)?)?);
            pos += 4;
        }
        groups.push(group);
    }
    Ok(Directory {
        names,
        groups,
        members,
    })
}
// 4C76E0 assigns offsets in the entire SCR file, including its header.
// Internally Script::fetch uses a body-relative PC in both dialects.
fn file_pc(offset: i32) -> Result<usize> {
    usize::try_from(offset)?
        .checked_sub(16)
        .context("SCR jump into header")
}

impl Player {
    pub(super) fn voice_tick(&mut self, h: &mut dyn HostServices) -> Result<bool> {
        if self.audio.is_pending(VOICE) || h.audio_playing(self.id, VOICE)? {
            return Ok(true);
        }
        if let Some((volume, file)) = self.modern.voices.pop_front() {
            self.play_asset(h, VOICE, &volume, &file, PcmBus::Voice, false)?;
            return Ok(true);
        }
        Ok(false)
    }
    pub(super) fn prepare_scene(
        &self,
        h: &mut dyn HostServices,
        rows: &[dialogue::Row],
        effect: i32,
    ) -> Result<Task<animation::Scene>> {
        let mut paths = vec![];

        for (slot, group, x, y, alpha) in rows.iter().copied() {
            if group == 0 {
                continue;
            }
            let keys = self
                .modern
                .groups
                .get((group - 1) as usize)
                .context("unknown layer group")?;
            for (part, &key) in keys.iter().enumerate() {
                // ID zero is the empty filename. Composite costumes
                // keep optional parts in place before later overlays.
                if key == 0 {
                    continue;
                }
                let file = self
                    .modern
                    .files
                    .get(key)
                    .context("invalid resource index")?;
                let children = &self.modern.members[key];
                let assets = if children.is_empty() {
                    std::slice::from_ref(file)
                } else {
                    children.as_slice()
                };
                for asset in assets {
                    let (stem, volume) = asset.rsplit_once('.').context("missing layer volume")?;
                    ensure!(
                        matches!(
                            volume,
                            "bgd"
                                | "sp00"
                                | "sp01"
                                | "vrm"
                                | "cg00"
                                | "cg01"
                                | "cg02"
                                | "cg03"
                                | "cg04"
                                | "cg05"
                        ),
                        "unsupported scene volume {volume}"
                    );
                    ensure!(paths.len() < 2048, "too many scene assets");
                    paths.push((
                        format!("__kaguya/{volume}/{stem}"),
                        x,
                        y,
                        alpha,
                        u16::from(slot) | ((part as u16) << 8),
                    ));
                }
            }
        }

        let storage = h.storage(self.id)?;
        let images = h.image_metadata(self.id)?;
        let id = self.id;
        self.pool.spawn(move |cancel| {
            let mut scene = animation::Scene {
                shake: effect,
                ..Default::default()
            };
            for (base, x, y, alpha, target) in paths {
                cancel.check()?;
                let mut found = false;
                for ext in ["bmp", "alp", "png"] {
                    let path = format!("{base}.{ext}");
                    if !storage.exists(&VfsPath::new(Mount::Asset, &path)?) {
                        continue;
                    }
                    let [w, h] = images.size(&path).with_context(|| path.clone())?;
                    scene.items.push((path, [x, y, w as i32, h as i32], alpha));
                    found = true;
                    break;
                }
                if !found {
                    let path = VfsPath::new(Mount::Asset, &format!("{base}.anm"))?;
                    let asset = storage
                        .open_asset(&path)
                        .with_context(|| format!("missing image {base}"))?;
                    scene.animation(
                        id,
                        asset,
                        format!("__kaguya_anim/{base}"),
                        [x, y],
                        alpha,
                        target,
                    )?;
                }
            }
            Ok(scene)
        })
    }

    pub(super) fn modern_step(
        &mut self,
        h: &mut dyn HostServices,
        _input: InputFrame,
        op: u16,
        b: &[u8],
    ) -> Result<bool> {
        match op {
            1 | 13 => self.modern.value(op, b)?,
            2 | 3 => {
                self.modern
                    .values
                    .insert(word(b, 4)? as i32, (op == 2) as i32);
            }
            0 => bail!("native SCR error handler"),
            4 => {
                // 4D0C30: Follow uses named registers, not the call stack.
                if self.modern.get(7) == 3 {
                    let i = self.modern.get(8);
                    let name = self
                        .modern
                        .files
                        .get(usize::try_from(i)?)
                        .context("follow return index")?
                        .clone();
                    self.modern.pending = Some(file_pc(self.modern.get(9))?);
                    self.modern.values.insert(7, 0);
                    self.load(h, name, false)?;
                } else {
                    self.wait = Wait::Halt;
                    return Ok(true);
                }
            }
            5 => {
                let n = self.modern.arg(word(b, 5)? as i32, b[4] & 2 != 0);
                self.modern.wait_result(false);
                // Start 4C8800 / 4BABD0: mode 2 counts down, mode 3
                // polls the mixer. In the observed v05.7 channel layout
                // wait target 2 is the first effect (script channel 5).
                let flags = b[4];
                // The dispatch tests these bits in priority order. They are
                // not mutually exclusive in the record format.
                let mode = [0x40, 0x80, 0x20, 0x10]
                    .into_iter()
                    .find(|bit| flags & bit != 0)
                    .unwrap_or(0);
                self.wait = match (mode, n) {
                    (0x40, _) => Wait::Dialogue,
                    (0x10 | 0x20, _) => {
                        let limit = if flags & 0x20 == 0 {
                            Some(word(b, 7)?)
                        } else {
                            None
                        };
                        let ticks = self
                            .stage
                            .wait_ticks(u16::try_from(n)?, limit, h.now_ms())?;
                        Wait::Animation(h.now_ms().saturating_add((ticks * 1000).div_ceil(60)))
                    }
                    (0, _) => Wait::Delay(n.try_into()?),
                    (0x80, 0) => Wait::Audio(0),
                    (0x80, 1) => Wait::Tracks,
                    (0x80, 2..=124) => Wait::Audio(4 + n as u32),

                    _ => bail!("invalid SCR audio wait target {n}"),
                };
                return Ok(true);
            }
            6 => {
                let layer = long(b, 4)?;
                let effect = long(b, 8)?;
                let flags = *b.get(12).context("transition flags")?;
                ensure!(
                    (-1..=1).contains(&effect),
                    "unknown SCR scene motion {effect}"
                );
                let positions = match flags & 15 {
                    0 => None,
                    1 => {
                        self.modern.values.insert(2, long(b, 13)? as u16 as i32);
                        None
                    }
                    2 | 4 => {
                        let file = self.modern.arg(long(b, 13)?, flags & 2 != 0);
                        ensure!(
                            self.modern.files.get(usize::try_from(file)?).is_some(),
                            "effect file index"
                        );
                        self.modern.values.insert(2, file);
                        None
                    }
                    8 => Some(&b[13..]),
                    _ => bail!("conflicting scene arguments {flags}"),
                };
                let rows = self
                    .frames
                    .last()
                    .context("script")?
                    .script
                    .scene(layer, positions)?;
                self.wait = Wait::Scene(self.prepare_scene(h, &rows, effect)?);
                self.ui.rows = rows;
                self.stage.clear(-2)?;
            }
            7 => {
                self.start_message(h, long(b, 4)?)?;
                return Ok(true);
            }
            8 => {
                self.modern.skip_mode = false;
                self.modern.auto_mode = false;
                let n = *b.get(5).context("choice count")? as usize;
                ensure!((1..=12).contains(&n), "choice count {n}");
                let mut items = vec![];
                for i in 0..n {
                    items.push(self.modern.messages.choice(long(b, 6 + 4 * i)?)?)
                }
                self.stage.menu(&items, 0)?;
                self.wait = Wait::Choice(items, 0);
                return Ok(true);
            }
            // 4CCB50 uses a signed byte for the native channel and an
            // unaligned signed file ID. Reserve host channel zero for BGM.
            9 => {
                let file = long(b, 5)?;
                let slot = b[4] as i8;
                if slot < 0 {
                    ensure!(file < 0, "negative effect channel with a file");
                    for channel in std::mem::take(&mut self.modern.effects) {
                        self.audio.stop(h, channel, 0.)?;
                    }
                } else {
                    let channel = 1 + slot as u32;
                    if file < 0 {
                        self.audio.stop(h, channel, 0.)?;
                        self.modern.effects.remove(&channel);
                    } else {
                        let name = self
                            .modern
                            .files
                            .get(file as usize)
                            .context("sound effect index")?;
                        let stem = name
                            .strip_suffix(".sed")
                            .context("expected SED sound effect")?;
                        self.play_asset(
                            h,
                            channel,
                            "sed",
                            &format!("{stem}.ogg"),
                            PcmBus::Sfx,
                            false,
                        )?;
                        self.modern.effects.insert(channel);
                    }
                }
            }
            10 => {
                let id = long(b, 4)?;
                if id < 0 {
                    self.audio.stop(h, 0, 0.)?;
                    self.modern.music = None
                } else if self.modern.music != Some(id) {
                    let name = self.modern.files.get(id as usize).context("music index")?;
                    let stem = name.strip_suffix(".bgm").context("music format")?;
                    self.sound(h, 0, format!("{stem}.ogg"), true)?;
                    self.modern.music = Some(id);
                }
            }
            25 => self.modern.point = long(b, 4)?,
            11 => self.jump(file_pc(long(b, 4)?)? as i32)?,
            12 | 16 | 26 => {
                let n = long(b, 5)?;
                ensure!(matches!(b[4] & 7, 2 | 4), "script switch flags {}", b[4]);
                if b[4] & 16 != 0 {
                    let pos = self.modern.arg(long(b, 9)?, b[4] & 64 != 0);
                    self.modern.pending = if pos == -1 { None } else { Some(file_pc(pos)?) };
                }
                let index = self.modern.arg(n, b[4] & 2 != 0);
                let name = self
                    .modern
                    .files
                    .get(index as usize)
                    .with_context(|| format!("SCR file index {index}"))?
                    .clone();
                if op == 26 {
                    let frame = self.frames.last().context("follow origin")?;
                    let i = self
                        .modern
                        .files
                        .iter()
                        .position(|n| *n == frame.script.name)
                        .context("follow file")?;
                    self.modern.values.insert(8, i.try_into()?);
                    self.modern.values.insert(9, i32::try_from(frame.pc + 16)?);
                    self.modern.values.insert(7, 3);
                }
                self.load(h, name, op == 16)?;
            }
            14 | 15 => {
                let target = long(b, 7)?;
                let n = self.modern.arg(word(b, 5)? as i32, b[4] & 2 != 0);
                if (op == 14) == (n != 0) {
                    self.jump(file_pc(target)? as i32)?
                }
            }
            17 => self.ret()?,
            18 => {
                let pc = file_pc(long(b, 4)?)?;
                let f = self.frames.last_mut().context("missing script")?;
                ensure!(f.returns.len() < 1024, "local SCR depth");
                f.script.fetch(pc)?;
                f.returns.push(f.pc);
                f.pc = pc;
            }
            19 => {
                let f = self.frames.last_mut().context("missing script")?;
                f.pc = f.returns.pop().context("local SCR return without call")?;
            }
            20 => {
                let arg = word(b, 5)?;
                let selector = if b[4] & 2 != 0 {
                    self.modern.get(arg.into())
                } else {
                    ensure!(b[4] & 1 != 0, "program selector flags");
                    arg.into()
                };
                return self.program(h, selector);
            }
            21 => {
                let len = *b.get(4).context("missing label length")? as usize;
                self.modern.label = script::sjis(b.get(5..5 + len).context("label")?)?;
            }
            22 => {
                // Scene registration at 4CB820 terminates replay playback.
                let scene = word(b, 4)?;
                if self.modern.get(5) != 0 {
                    self.wait = Wait::Halt;
                    return Ok(true);
                }
                if self.profile.scenes.insert(scene) {
                    self.persist(h)?;
                }
            }
            23 | 24 => {
                let show = op == 23 && self.modern.get(5) == 0;
                self.modern.values.insert(1, if show { 0 } else { -1 });
                if op == 24 {
                    self.modern.values.insert(32, -1);
                }
                self.stage.date = show.then(|| {
                    format!(
                        "{}/{}  {}",
                        self.modern.get(27),
                        self.modern.get(28),
                        self.modern.get(30)
                    )
                });
                self.stage.dirty = true;
            }
            27 => {
                // 4CAE20 replaces a synchronized set of tracks, zero stops it.
                let n = *b.get(4).context("track count")? as usize;
                ensure!(n <= 32 && b.len() == 5 + 4 * n, "bad track list");
                let mut tracks = vec![];
                for i in 0..n {
                    let id = long(b, 5 + 4 * i)?;
                    let file = self
                        .modern
                        .files
                        .get(usize::try_from(id)?)
                        .context("track index")?;
                    let (stem, volume) = file.rsplit_once('.').context("track volume")?;
                    ensure!(
                        matches!(volume, "bgm" | "sed") || volume.starts_with("voice"),
                        "unknown track volume {volume}"
                    );
                    tracks.push((volume.to_owned(), format!("{stem}.ogg")));
                }
                for i in 0..self.modern.tracks {
                    self.audio.stop(h, 160 + i as u32, 0.)?;
                }
                self.modern.tracks = tracks.len();
                for (i, (v, name)) in tracks.into_iter().enumerate() {
                    let bus = match v.as_str() {
                        "bgm" => PcmBus::Music,
                        "sed" => PcmBus::Sfx,
                        _ => PcmBus::Voice,
                    };
                    self.play_asset(h, 160 + i as u32, &v, &name, bus, false)?;
                }
            }
            28 => {} // 4C75C0 accepts 1..=28, handler 4E4120 returns zero.
            _ => bail!("invalid SCR 5.1 operation {op}"),
        }
        Ok(false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn modern_offsets_include_the_header() {
        assert_eq!(file_pc(16).unwrap(), 0);
        assert_eq!(file_pc(157).unwrap(), 141);
        assert_eq!(file_pc(256).unwrap(), 240);
        assert!(file_pc(15).is_err());
        assert!(file_pc(-1).is_err());
    }
    #[test]
    fn value_and_comparison_subcommands() {
        let mut state = State::default();
        let mut b = [0u8; 16];
        b[6] = 42;
        b[8] = 6;
        b[12] = 2;
        for (i, n) in [2, 8, 4, 12, 3, 0, 2, 6, 4, -3, 24, 1]
            .into_iter()
            .enumerate()
        {
            b[5] = i as u8;
            state.value(1, &b).unwrap();
            assert_eq!(state.get(42), n);
        }
        for (i, n) in [0, 1, 0, 0, 1, 1, 1, 1].into_iter().enumerate() {
            b[5] = i as u8;
            state.value(13, &b).unwrap();
            assert_eq!(state.get(42), n);
        }
        b[5] = 255;
        assert!(state.value(1, &b).is_err());
    }
    #[test]
    fn reads_unaligned_scene_rows_and_rejects_bad_offsets() {
        let mut b =
            b"[SCR-Ver5.1]\x04\0\0\0\x04\0\x04\0[SAVE]\0\0\0\0[LAYER]\x01\0\0\0\0\0\0\0".to_vec();
        b.extend([1, 14, 0, 1, 0, 0, 0, 6, 0xfe, 0xff, 3, 0, 0, 255, 0]);
        let s = Script::parse("test.scr".into(), b.clone()).unwrap();
        assert_eq!(s.scene(0, None).unwrap(), [(6, 1, -2, 3, 255)]);
        assert!(s.scene(1, None).is_err());
        assert_eq!(
            s.scene(0, Some(&[1, 6, 0, 1, 0xf8, 0xff])).unwrap(),
            [(6, 1, 256, -8, 255)]
        );
        assert!(s.scene(0, Some(&[1, 0, 0, 1, 0xf8, 0xff])).is_err());
        assert!(s.scene(0, Some(&[1, 6])).is_err());
        b.pop();
        assert!(
            Script::parse("test.scr".into(), b)
                .unwrap()
                .scene(0, None)
                .is_err()
        );
    }
}
