// SPDX-License-Identifier: MPL-2.0
//! Stuff scene records. Only values and relative byte offsets cross the file boundary.
use super::*;
use crysirror_core::service::{CivilTime, ClientStorage};
use crysirror_resource::lzf;
use encoding_rs::{Encoding, GBK, SHIFT_JIS};

#[derive(Clone, Copy)]
pub(super) struct Layout {
    size: usize,
    vars: usize,
    audio: usize,
    handlers: usize,
    ui: usize,
    sys: usize,
    compact: bool,
}
impl Layout {
    // Dialog 104 stores the history layout before globals and voice cut
    // after the read bitmap and the two slot selection words.
    fn extra_fields(&self) -> impl Iterator<Item = (i32, usize)> {
        let wide = self.sys == 630152;
        let end = if wide { 28 } else { 26 };
        let tail = self.sys - if wide { 16 } else { 8 };
        let compact = self.compact;
        (24..end).map(move |id| {
            (
                id,
                match (compact, id) {
                    (true, 24) => 724,
                    (true, 25) => 266976,
                    _ => tail + 4 * (id as usize - 24),
                },
            )
        })
    }

    // 409D90 (compact), 447230 (standard), 4576D0 (wide).
    pub fn new(compact: bool, wide: bool) -> Self {
        if compact {
            Self {
                size: 0x894c0,
                vars: 0x870bc,
                audio: 0x831b0,
                handlers: 0x880bc,
                ui: 0,
                sys: 266980,
                compact,
            }
        } else if wide {
            Self {
                size: 0xa7e58,
                vars: 0x92bb4,
                audio: 0x8e1f0,
                handlers: 0x93ce4,
                ui: 0x95520,
                sys: 630152,
                compact,
            }
        } else {
            Self {
                size: 0xa74f8,
                vars: 0x92254,
                audio: 0x8e1f0,
                handlers: 0x93384,
                ui: 0x94bc0,
                sys: 255144,
                compact,
            }
        }
    }
    // 447230/4576D0 store five arrays of eight integers immediately
    // before the shared 256- or 310-entry layer mask and the local variable bank.
    fn tracks(self) -> usize {
        self.mask() - 160
    }
    fn mask(self) -> usize {
        self.vars - self.sprites().2 * 4
    }
    fn page(self) -> usize {
        self.ui + 0x1a8
    }
    fn thumbnail(self) -> (usize, [u32; 2]) {
        (
            self.audio + if self.compact { 512 } else { 640 },
            if self.sys == 630152 {
                [100, 56]
            } else {
                [80, 60]
            },
        )
    }
    fn script(self) -> usize {
        if self.compact { 0x88 } else { 0xd4 }
    }
    fn pc(self) -> usize {
        if self.compact { 0xa0 } else { 0x144 }
    }
    fn text(self) -> usize {
        if self.compact { 0xa8 } else { 0x2188 }
    }
    fn sprites(self) -> (usize, usize, usize) {
        if self.compact {
            (0x1a8, 1760, 256)
        } else {
            (0x2288, 1768, 310)
        }
    }
}
fn get(b: &[u8], i: usize) -> i32 {
    i32::from_le_bytes(b[i..i + 4].try_into().unwrap())
}
fn put(b: &mut [u8], i: usize, v: i32) {
    b[i..i + 4].copy_from_slice(&v.to_le_bytes())
}
fn text(b: &[u8], i: usize, n: usize, enc: &'static Encoding) -> String {
    enc.decode(&b[i..i + n].split(|&v| v == 0).next().unwrap())
        .0
        .into_owned()
}
fn string(b: &mut [u8], i: usize, n: usize, s: &str, enc: &'static Encoding) {
    let mut end = s.len();
    let bytes = loop {
        let bytes = enc.encode(&s[..end]).0;
        if bytes.len() < n {
            break bytes;
        }
        end = end.min(n) - 1;
        while !s.is_char_boundary(end) {
            end -= 1
        }
    };
    b[i..i + bytes.len()].copy_from_slice(&bytes);
}
fn path(slot: i32) -> Result<VfsPath> {
    ensure!((0..=110).contains(&slot), "invalid save slot");
    Ok(VfsPath::new(Mount::Save, &format!("scene{slot:03}.dat"))?)
}
fn read(store: &dyn ClientStorage, p: &VfsPath, size: usize) -> Result<Option<Vec<u8>>> {
    if !store.exists(p) {
        return Ok(None);
    }
    let packed = crysirror_resource::io::read_all(&*store.open_read(p)?, (size * 2) as u64)?;
    Ok(Some(lzf::decode(&packed, size)?))
}
#[derive(Default)]
pub(super) struct Saves {
    pub system: Vec<u8>,
    pub dirty: bool,
    pub line: i32,
    pub chapter: i32,
    pub raw: String,
    pub page_text: Vec<(i32, String, Option<String>)>,
    pub pending: Option<Request>,
    pub confirm: Option<i32>,
    pub names: [String; 2],
    pub seen_only: bool,
    pub compact: bool,
    pub offset: i32,
    pub last_slot: Option<i32>,
}
pub(super) enum Request {
    Page,
    Write(i32, bool),
    Load(i32),
    Flush,
    Export(String, String, Vec<u8>),
}
pub(super) enum Answer {
    Page(Vec<(i32, Vec<u8>)>, Vec<stage::Decoded>),
    Loaded(Vec<u8>),
    Done,
}
impl Saves {
    pub fn boot(store: &dyn ClientStorage, layout: Layout) -> Result<Vec<u8>> {
        Ok(
            read(store, &VfsPath::new(Mount::Save, "system.dat")?, layout.sys)?
                .unwrap_or_else(|| vec![0; layout.sys]),
        )
    }
    pub fn mark(&mut self, id: i32) -> bool {
        self.line = id;
        // 4137E0: 256 chapters of 8192 MSB-first flags in the compact profile.
        // Limit the last chapter explicitly so the settings tail is never read as flags.
        let (start, chapters, stride) = if self.compact {
            (4824, 256, 1024)
        } else {
            (
                5128,
                if self.system.len() == 630152 {
                    500
                } else {
                    200
                },
                1250,
            )
        };
        if !(0..stride * 8).contains(&id) || !(0..chapters).contains(&self.chapter) {
            return false;
        }
        let i = (start + self.chapter * stride + id / 8) as usize;
        let Some(b) = self.system.get_mut(i) else {
            return false;
        };
        let mask = 128 >> (id & 7);
        let old = *b & mask != 0;
        *b |= mask;
        self.dirty |= !old;
        old
    }
}
const SYSTEM_FIELDS: [usize; 24] = [
    0,
    1,
    2,
    usize::MAX,
    3,
    4,
    5,
    38,
    39,
    107,
    40,
    108,
    41,
    109,
    42,
    110,
    42,
    110,
    175,
    176,
    177,
    178,
    179,
    180,
];
impl Vm {
    fn layout(&self) -> Layout {
        Layout::new(self.save.compact, self.stage.wide)
    }
    // 413530/413650 store a 266980-byte LZF block. Compact has one
    // extra system word before the global bank and a shorter bank.
    fn global_layout(&self) -> (usize, usize) {
        if self.save.compact {
            (728, 1024)
        } else {
            (724, 1100)
        }
    }
    fn encoding(&self) -> &'static Encoding {
        if self.gbk { GBK } else { SHIFT_JIS }
    }
    pub(super) fn saved_font(&self) -> String {
        if self.save.system.len() < 152 {
            return String::new();
        }
        text(&self.save.system, 24, 128, self.encoding())
    }
    pub(super) fn remember_font(&mut self) {
        let enc = self.encoding();
        if let Some(name) = self.stage.fonts.first()
            && let Some(buf) = self.save.system.get_mut(24..152)
        {
            buf.fill(0);
            string(buf, 0, 128, name, enc);
        }
    }
    pub(super) fn system_in(&mut self, bytes: Vec<u8>) {
        if bytes.is_empty() {
            return;
        }
        let mut bytes = bytes;
        if bytes.iter().all(|v| *v == 0) {
            for i in 39..107 {
                put(&mut bytes, 4 * i, 1)
            }
            for i in 107..175 {
                put(&mut bytes, 4 * i, 10)
            }
        }
        for (id, &base) in SYSTEM_FIELDS.iter().enumerate() {
            if id == 3 {
                continue;
            }
            for index in if id == 16 || id == 17 { 1..=64 } else { 0..=0 } {
                self.settings
                    .insert((id as i32, index), get(&bytes, 4 * (base + index as usize)));
            }
        }
        let (start, count) = self.global_layout();
        for i in 1..=count {
            let v = get(&bytes, start + (i - 1) * 4);
            if v != 0 {
                self.vars.insert((2, i as i32), v);
            }
        }
        for (id, offset) in self.layout().extra_fields() {
            self.settings.insert((id, 0), get(&bytes, offset));
        }
        self.save.system = bytes;
    }
    fn system_out(&mut self) -> Vec<u8> {
        let (start, count) = self.global_layout();
        let layout = self.layout();
        let b = &mut self.save.system;
        if b.is_empty() {
            return Vec::new();
        }
        for (&(id, index), &v) in &self.settings {
            if let Some(&base) = SYSTEM_FIELDS.get(id as usize)
                && base != usize::MAX
                && (0..=64).contains(&index)
            {
                put(b, 4 * (base + index as usize), v)
            }
        }
        for i in 1..=count {
            put(
                b,
                start + (i - 1) * 4,
                self.vars.get(&(2, i as i32)).copied().unwrap_or(0),
            )
        }
        for (id, offset) in layout.extra_fields() {
            if let Some(&value) = self.settings.get(&(id, 0)) {
                put(b, offset, value)
            }
        }
        self.save.dirty = false;
        b.clone()
    }
    fn scene(&self) -> Result<Vec<u8>> {
        let l = self.layout();
        let enc = self.encoding();
        let old = self.previous_screen.as_ref().filter(|s| s.mode == 2);
        let (frames, sprites, handlers) = old
            .map_or((&self.frames, &self.stage.sprites, &self.handlers), |s| {
                (&s.frames, &s.sprites, &s.handlers)
            });
        let frame = frames.first().context("scene has no running scenario")?;
        let wait = old
            .map(|s| s.wait)
            .or_else(|| self.suspended.first().map(|s| s.1))
            .unwrap_or(self.wait);
        let at_choice = matches!(wait, Wait::Input);
        let mut b = vec![0; l.size];
        let base = if l.compact { 4 } else { 8 };
        put(&mut b, base, self.save.chapter);
        for (j, s) in self.save.names.iter().enumerate() {
            string(
                &mut b,
                base + 4 + j * if l.compact { 64 } else { 100 },
                64,
                s,
                enc,
            )
        }
        string(
            &mut b,
            l.script(),
            if l.compact { 24 } else { 100 },
            &frame.script.name.replace('/', "\\"),
            enc,
        );
        put(&mut b, l.pc(), frame.pc as i32);
        let layers = l.sprites().2;
        {
            let tracks = old.map_or(&self.tracks, |screen| &screen.tracks);
            for (&id, track) in tracks {
                ensure!((1..=8).contains(&id), "invalid macro track");
                let off = l.tracks() + (id as usize - 1) * 4;
                // Native layout contains one shared mask. The last active track wins.
                for sprite in 1..=layers as i32 {
                    put(
                        &mut b,
                        l.mask() + 4 * (sprite as usize - 1),
                        i32::from(track.blocked.contains(&sprite)),
                    );
                }
                for (index, v) in [
                    1,
                    track.flags[0],
                    track.flags[1],
                    track.label - 1,
                    track.frame.pc as i32,
                ]
                .into_iter()
                .enumerate()
                {
                    put(&mut b, off + 32 * index, v);
                }
            }
        }
        if !l.compact {
            // The page contains up to 50 entries. Each has ten 50-byte
            // voice names, a voice count, a line number and 1000 text bytes.
            let page = l.page();
            let lines = if at_choice {
                &[][..]
            } else {
                &self.save.page_text[..]
            };
            ensure!(lines.len() <= 50, "invalid MSC page size");
            put(&mut b, page, lines.len() as i32);
            for (i, (line, raw, voice)) in lines.iter().enumerate() {
                if let Some(name) = voice {
                    string(
                        &mut b,
                        page + 4 + i * 500,
                        50,
                        &name.replace('/', "\\"),
                        enc,
                    );
                }
                put(&mut b, page + 25204 + 4 * i, *line);
                string(&mut b, page + 25404 + 1000 * i, 1000, raw, enc);
            }
            put(&mut b, 0x138, 1);
            put(&mut b, 0x2154, frame.stack.len() as i32);
            for (j, &pc) in frame.stack.iter().enumerate() {
                put(&mut b, 0x2158 + 4 * j, pc as i32)
            }
            if let Some(name) = self.routes.get(&2) {
                string(&mut b, l.ui, 100, &name.replace('/', "\\"), enc)
            }
        }
        for (&(id, event), f) in handlers {
            if (1..=layers as i32).contains(&id) && (0..=2).contains(&event) {
                let p = l.handlers + 4 * (id as usize - 1);
                put(&mut b, p, 1);
                put(&mut b, p + 4 * layers * (event as usize + 1), f.pc as i32);
            }
        }
        put(&mut b, l.audio - 4, self.stage.tone);
        if !l.compact {
            put(&mut b, l.size - 8, i32::from(self.stage.alignment[0]));
            put(&mut b, l.size - 4, i32::from(self.stage.alignment[1]));
        }
        put(&mut b, l.text() - 4, self.save.line);
        if !at_choice {
            string(&mut b, l.text(), 256, &self.save.raw, enc);
        }
        let (at, stride, max) = l.sprites();
        for (&id, s) in sprites {
            if !(1..=max as i32).contains(&id) || s.asset.is_empty() {
                continue;
            }
            let off = at + stride * (id as usize - 1);
            let block = &mut b[off..off + stride];
            put(block, 0, 1);
            for j in [1044, 1112, 1120, 1132, 1140, 1160, 1176, 1200, 1216] {
                put(block, j, 1)
            }
            string(block, 1048, 64, &s.asset.replace('/', "\\"), enc);
            put(block, 1116, s.frame);
            put(block, 1136, i32::from(s.visible));
            for (j, k) in [1124, 1128, 1144, 1148, 1152, 1156].into_iter().enumerate() {
                put(block, k, s.values[if j < 2 { j } else { j + 4 }] as i32)
            }
            for (j, k) in [(2, 1184), (3, 1192), (4, 1168), (5, 1208), (10, 1224)] {
                let val = if j == 10 {
                    s.values[j] * 0.01
                } else {
                    s.values[j]
                };
                block[k..k + 8].copy_from_slice(&(val as f64).to_le_bytes())
            }
            if !l.compact {
                put(block, 1760, 1);
                put(block, 1764, s.blend)
            }
        }
        for (&(bank, index), &value) in &self.vars {
            if bank == 1 && (1..=if l.compact { 1024 } else { 1100 }).contains(&index) {
                put(&mut b, l.vars + 4 * (index as usize - 1), value)
            }
        }
        for (&ch, name) in &self.audio_paths {
            if ch > 9 {
                continue;
            }
            let n = if ch <= 1 { ch + 1 } else { ch + 2 } as usize;
            let a = l.audio + if l.compact { 384 } else { 512 };
            string(&mut b, l.audio + 32 * n, 32, &name.replace('/', "\\"), enc);
            put(&mut b, a + 4 * n, 1);
            put(
                &mut b,
                a + 64 + 4 * n,
                i32::from(self.loops.get(&ch) == Some(&true)),
            );
        }
        Ok(b)
    }
    fn restore_scene(&mut self, b: &[u8]) -> Result<Vec<(u32, String, bool)>> {
        let l = self.layout();
        let enc = self.encoding();
        ensure!(b.len() == l.size, "scene version mismatch");
        let name = self.asset_key(&text(b, l.script(), if l.compact { 24 } else { 100 }, enc));
        let script = self
            .scripts
            .get(&name)
            .context("save refers to missing scenario")?
            .clone();
        let pc = get(b, l.pc()) as usize;
        let mut stack = vec![];
        if !l.compact {
            let depth = get(b, 0x2154);
            ensure!((0..=8).contains(&depth), "bad saved return depth");
            for j in 0..depth as usize {
                stack.push(get(b, 0x2158 + 4 * j) as usize)
            }
        }
        let mut targets = stack.clone();
        targets.push(pc);
        targets.sort_unstable();
        let mut at = 0;
        for target in targets {
            while at < target {
                at = script.op(at)?.next
            }
            ensure!(at == target, "save PC is inside an instruction");
            script.op(at)?;
        }
        let stop = script.op(pc)?;
        let at_choice = (stop.group, stop.id) == (0, 6);
        let mut handlers = BTreeMap::new();
        let mut sprites = BTreeMap::new();
        let (start, stride, count) = l.sprites();
        let ui = if l.compact {
            Some(&script)
        } else {
            self.scripts.get(&self.asset_key(&text(b, l.ui, 100, enc)))
        };
        for idx in 0..count {
            let id = idx as i32 + 1;
            let block = &b[start + idx * stride..start + (idx + 1) * stride];
            if get(block, 0) != 1 {
                continue;
            }
            let mut s = stage::Sprite::default();
            s.asset = self.asset_key(&text(block, 1048, 64, enc));
            s.visible = get(block, 1136) != 0;
            s.frame = get(block, 1116).max(1);
            if !l.compact {
                s.blend = get(block, 1764)
            }
            for (j, k) in [1124, 1128, 1144, 1148, 1152, 1156].into_iter().enumerate() {
                s.values[if j < 2 { j } else { j + 4 }] = get(block, k) as f32
            }
            for (j, k) in [(2, 1184), (3, 1192), (4, 1168), (5, 1208), (10, 1224)] {
                let v = f64::from_le_bytes(block[k..k + 8].try_into()?) as f32;
                ensure!(v.is_finite() && v.abs() < 1e8, "invalid saved transform");
                s.values[j] = if j == 10 { v * 100. } else { v }
            }
            sprites.insert(id, s);
            if get(b, l.handlers + 4 * idx) == 1 {
                for kind in 0..=2 {
                    let at = get(b, l.handlers + 4 * idx + (kind + 1) * count * 4) as usize;
                    if at == 0 {
                        continue;
                    }
                    if let Some(owner) = ui
                        .into_iter()
                        .chain(std::iter::once(&script))
                        .find(|s| s.local.values().any(|&v| v == at))
                    {
                        handlers.insert(
                            (id, kind as i32),
                            Frame {
                                script: owner.clone(),
                                pc: at,
                                inline: false,
                                stack: vec![],
                            },
                        );
                    }
                }
            }
        }
        let mut restart = vec![];
        for ch in 0..10 {
            let i = if ch <= 1 { ch + 1 } else { ch + 2 };
            let a = l.audio + if l.compact { 384 } else { 512 };
            let src = text(b, l.audio + 32 * i, 32, enc);
            if get(b, a + 4 * i) != 0 && !src.is_empty() && (ch == 0 || get(b, a + 64 + 4 * i) != 0)
            {
                restart.push((ch as u32, src, get(b, a + 64 + 4 * i) != 0))
            }
        }
        let mut tracks = BTreeMap::new();
        let mut page_text = Vec::new();
        {
            for i in 0..8 {
                let offset = l.tracks() + i * 4;
                if get(b, offset) == 0 {
                    continue;
                }
                let label = get(b, offset + 96)
                    .checked_add(1)
                    .context("invalid saved macro label")?;
                let mut frame = self
                    .exports
                    .get(&label)
                    .with_context(|| format!("missing saved macro export {label}"))?
                    .clone();
                let target = usize::try_from(get(b, offset + 128))?;
                let mut at = 0;
                while at < target {
                    at = frame.script.op(at)?.next
                }
                ensure!(at == target, "macro PC is inside an instruction");
                frame.script.op(target)?;
                frame.pc = target;
                tracks.insert(
                    i as i32 + 1,
                    Track {
                        frame,
                        wait: Wait::Run,
                        label,
                        flags: [get(b, offset + 32), get(b, offset + 64)],
                        blocked: (1..=count as i32)
                            .filter(|id| get(b, l.mask() + 4 * (*id as usize - 1)) != 0)
                            .collect(),
                    },
                );
            }
        }
        if !l.compact {
            let page = l.page();
            let count = get(b, page);
            ensure!((0..=50).contains(&count), "bad saved page size");
            for i in 0..count as usize {
                let name = key(&text(b, page + 4 + i * 500, 50, enc));
                let raw = text(b, page + 25404 + 1000 * i, 1000, enc);
                page_text.push((
                    get(b, page + 25204 + 4 * i),
                    raw,
                    (!name.is_empty()).then_some(name),
                ));
            }
        }
        self.dialog = false;
        self.state = 2;
        self.frames = vec![Frame {
            script,
            pc,
            inline: false,
            stack,
        }];
        self.handlers = handlers;
        self.stage.sprites = sprites;
        self.stage.tone = get(b, l.audio - 4);
        if !l.compact {
            self.stage.alignment = [get(b, l.size - 8) == 1, get(b, l.size - 4) == 1]
        }
        self.previous_screen = None;
        self.suspended.clear();
        self.tracks = tracks;
        self.cues.clear();
        self.stage.font_position = None;
        self.stage.previews.clear();
        self.stage.overlay.clear();
        self.stage.transition = None;
        self.pending_voices.clear();
        self.history.clear();
        self.parts.clear();
        self.hover = None;
        self.focus = None;
        self.read_ahead = false;
        self.skip = false;
        self.auto = false;
        self.hidden = false;
        self.stage.hide_text = false;
        self.vars.retain(|&(bank, _), _| bank != 1);
        for i in 0..if l.compact { 1024 } else { 1100 } {
            let v = get(b, l.vars + 4 * i);
            if v != 0 {
                self.vars.insert((1, i as i32 + 1), v);
            }
        }
        let base = if l.compact { 4 } else { 8 };
        self.save.chapter = get(b, base);
        self.save.line = get(b, l.text() - 4);
        self.save.names = std::array::from_fn(|j| {
            text(b, base + 4 + j * if l.compact { 64 } else { 100 }, 64, enc)
        });
        self.save.raw = text(b, l.text(), 256, enc);
        self.stage.speaker.clear();
        self.stage.clear_message();
        self.story_voice = None;
        self.save.seen_only = false;
        self.save.confirm = None;
        self.history_scroll = 0;
        if !l.compact {
            self.bands.entry(55).or_default()[0] = i32::from(!page_text.is_empty());
        }
        let has_page = !page_text.is_empty();
        if !has_page && !self.save.raw.is_empty() {
            page_text.push((self.save.line, self.save.raw.clone(), None));
        }
        for (_, raw, voice) in &page_text {
            let mut phrase = raw.as_str();
            self.stage.speaker.clear();
            if let Some(d) = self.strings.get(&(9, 0))
                && !d[1].is_empty()
                && let Some((who, line)) =
                    phrase.strip_prefix(&d[0]).and_then(|s| s.split_once(&d[1]))
            {
                self.stage.speaker = who.to_string();
                phrase = line;
            }
            if !self.stage.text.is_empty() {
                self.stage.text.push('\n')
            }
            let at = self.stage.text.len();
            for mut part in self.message_parts(phrase) {
                self.stage.append_part(&mut part)
            }
            self.history.push((
                self.stage.speaker.clone(),
                self.stage.text[at..].into(),
                voice.clone(),
            ));
        }
        self.wait = if at_choice && page_text.is_empty() {
            Wait::Input
        } else if page_text.is_empty() {
            Wait::Run
        } else {
            Wait::Message
        };
        self.save.page_text = if has_page { page_text } else { vec![] };
        Ok(restart)
    }
    pub fn slots(&mut self, rows: Vec<(i32, Vec<u8>)>, client: ClientId) {
        let enc = self.encoding();
        let layout = self.layout();
        self.stage.previews.clear();
        self.stage.overlay.clear();
        for row in 1..=10 {
            let num = self.page * 10 + row;
            if let Some([_, _, x, y, ..]) = self.slot_layout.get(&(6, row)).copied() {
                let label = match num {
                    1..=100 => format!("DATASLOT-{num:03}"),
                    101 => "QUICKSAVE".into(),
                    106..=110 => format!("AUTOSAVE-{:03}", num - 105),
                    _ => "DATASLOT ---".into(),
                };
                let size = self.slot_layout.get(&(14, 6)).map_or(14, |a| a[1]);
                self.stage.overlay.push((label, x, y, size));
            }
        }
        if let Some(id) = self.slot_layout.get(&(15, 0)).map(|a| a[0])
            && let Some(marker) = self.stage.sprites.get_mut(&id)
        {
            marker.visible = false;
            if let Some(n) = self.save.last_slot
                && n / 10 == self.page
                && let Some([_, _, x, y, ..]) = self.slot_layout.get(&(5, n % 10 + 1)).copied()
            {
                marker.visible = true;
                marker.values[0] = x as f32;
                marker.values[1] = y as f32;
            }
        }
        for (row, b) in rows {
            let t = if layout.compact {
                get(&b, 0) as i64
            } else {
                i64::from_le_bytes(b[..8].try_into().unwrap())
            };
            let date = CivilTime::from_unix_ms(client, t.saturating_mul(1000), self.save.offset)
                .map(|t| {
                    format!(
                        "{:04}/{:02}/{:02} {:02}:{:02}",
                        t.year, t.month, t.day, t.hour, t.minute
                    )
                })
                .unwrap_or_default();
            let fields = [
                date,
                text(&b, if layout.compact { 8 } else { 12 }, 64, enc),
                text(&b, if layout.compact { 72 } else { 112 }, 64, enc),
                text(&b, layout.text(), 256, enc),
            ];
            for (kind, value) in (1..=4).zip(fields) {
                if let Some([_, _, x, y, ..]) = self.slot_layout.get(&(kind, row)).copied() {
                    let [_, size, _, width, lines, ..] = self
                        .slot_layout
                        .get(&(14, kind as i32))
                        .copied()
                        .unwrap_or([0, 14, 0, 0, 0, 0, 0, 0]);
                    let label = message::parts(&value, width)
                        .into_iter()
                        .map(|p| p.text)
                        .collect::<String>();
                    self.stage.overlay.push((
                        label
                            .lines()
                            .take(lines.max(1) as usize)
                            .collect::<Vec<_>>()
                            .join("\n"),
                        x,
                        y,
                        size.clamp(8, 128),
                    ));
                }
            }
        }
    }
}
impl Player {
    pub(super) fn start_save(&mut self, h: &mut dyn HostServices, request: Request) -> Result<()> {
        let store = h.storage(self.id)?;
        let v = &mut self.vm;
        let l = v.layout();
        let page = v.page;
        if let Request::Write(n, false) = &request
            && *n < 100
        {
            v.save.last_slot = Some(*n)
        }
        let scene = matches!(request, Request::Write(..))
            .then(|| v.scene())
            .transpose()?;
        let sys = v.save.dirty.then(|| v.system_out());
        let preview = v.stage.backdrop.clone();
        let (dib, dims) = l.thumbnail();
        let id = self.id;
        let generation = v.steps;
        self.saving = Some(self.pool.spawn(move |cancel| {
            cancel.check()?;
            let save_page = || -> Result<Answer> {
                let mut rows = vec![];
                let mut previews = vec![];
                for i in 0..10 {
                    cancel.check()?;
                    if let Some(b) = read(&*store, &path(10 * page + i)?, l.size)? {
                        if get(&b, dib) == 40
                            && get(&b, dib + 4) == dims[0] as i32
                            && get(&b, dib + 8) == dims[1] as i32
                            && get(&b, dib + 12) == 0x180001
                        {
                            let len = 54 + (dims[0] * dims[1] * 3) as usize;
                            let mut bmp = vec![0; len];
                            bmp[..2].copy_from_slice(b"BM");
                            put(&mut bmp, 2, len as i32);
                            put(&mut bmp, 10, 54);
                            bmp[14..54].copy_from_slice(&b[dib..dib + 40]);
                            bmp[54..].copy_from_slice(&b[dib + 44..dib + len - 10]);
                            let img = crysirror_image::cbg::decode_image(&bmp)?;
                            previews.push((
                                (format!("@thumb/{generation}"), i + 1),
                                crysirror_core::image_processing::RgbaImage::new(
                                    id,
                                    dims,
                                    img.rgba.into(),
                                )?,
                                dims,
                            ))
                        }
                        rows.push((i + 1, b))
                    }
                }
                Ok(Answer::Page(rows, previews))
            };
            if let Some(data) = sys
                && !data.is_empty()
            {
                let p = VfsPath::new(Mount::Save, "system.dat")?;
                store.write_atomic(&p, &lzf::encode(&data))?;
            }
            Ok(match request {
                Request::Page => save_page()?,
                Request::Write(slot, rotate) => {
                    let mut b = scene.context("empty scene")?;
                    let stamp = std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)?
                        .as_secs()
                        .to_le_bytes();
                    b[..if l.compact { 4 } else { 8 }]
                        .copy_from_slice(&stamp[..if l.compact { 4 } else { 8 }]);
                    if let Some(img) = preview {
                        let bmp = crysirror_image::bmp_encode::encode_box_average_bmp(
                            img.size(),
                            &img.rgba(),
                            dims,
                            &|| cancel.check(),
                        )?;
                        b[dib..dib + 40].copy_from_slice(&bmp[14..54]);
                        b[dib + 44..dib + bmp.len() - 10].copy_from_slice(&bmp[54..]);
                    }
                    let packed = lzf::encode(&b);
                    if rotate {
                        for i in (slot..110).rev() {
                            let source = path(i)?;
                            if store.exists(&source) {
                                let old = crysirror_resource::io::read_all(
                                    &*store.open_read(&source)?,
                                    (2 * l.size) as u64,
                                )?;
                                store.write_atomic(&path(i + 1)?, &old)?
                            }
                        }
                    }
                    store.write_atomic(&path(slot)?, &packed)?;
                    if slot < 100 {
                        save_page()?
                    } else {
                        Answer::Done
                    }
                }
                Request::Load(slot) => match read(&*store, &path(slot)?, l.size)? {
                    Some(b) => Answer::Loaded(b),
                    None => Answer::Done,
                },
                Request::Flush => Answer::Done,
                Request::Export(src, dest, meta) => {
                    let data = crysirror_resource::io::read_all_checked(
                        &*store.open_asset(&VfsPath::new(Mount::Asset, &src)?)?,
                        64 << 20,
                        &|| cancel.check(),
                    )?;
                    store.write_atomic(&VfsPath::new(Mount::Save, &dest)?, &data)?;
                    store.write_atomic(
                        &VfsPath::new(Mount::Save, &format!("{dest}.json"))?,
                        &meta,
                    )?;
                    Answer::Done
                }
            })
        })?);
        Ok(())
    }
    pub(super) fn complete_save(&mut self, h: &mut dyn HostServices, answer: Answer) -> Result<()> {
        match answer {
            Answer::Done => {}
            Answer::Page(rows, previews) => {
                self.vm.slots(rows, self.id);
                for (key, _, _) in &previews {
                    if let Some([_, _, x, y, ..]) = self.vm.slot_layout.get(&(0, key.1)).copied() {
                        self.vm.stage.previews.push((key.clone(), x, y))
                    }
                }
                self.vm.stage.install(h, self.id, previews)?;
            }
            Answer::Loaded(b) => {
                let v = &mut self.vm;
                let restart = v.restore_scene(&b)?;
                for ch in 0..=10 {
                    if v.audio_paths.remove(&ch).is_some() {
                        self.audio.stop(h, ch, 0.)?
                    }
                }
                for (ch, src, repeating) in restart {
                    let mut a = [0; 8];
                    a[1] = repeating as i32;
                    let n = match ch {
                        0 => 0,
                        1 => 2,
                        _ => {
                            a[0] = ch as i32 - 1;
                            v.strings.insert((64, a[0]), vec![src.clone()]);
                            5
                        }
                    };
                    v.sound(n, a, src, &self.config, &mut self.audio, h)?;
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn scene_fields_round_trip_and_bad_pc_is_rejected() -> Result<()> {
        for (compact, wide) in [(true, false), (false, false), (false, true)] {
            let mut vm = Vm::default();
            vm.save.compact = compact;
            vm.stage.wide = wide;
            let name = "scenario/test.msc";
            let script = Script::read(
                name.into(),
                vec![0, 0, 14, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 49, 0, 6],
                compact,
            )?;
            vm.scripts.insert(name.into(), script);
            vm.enter(name)?;
            vm.frames[0].pc = 2;
            if !compact {
                vm.frames[0].stack.push(0)
            }
            vm.vars.insert((1, 77), -125);
            vm.vars.insert((2, 23), 15);
            vm.stage.sprites.entry(310).or_default().asset = "test.mgr".into();
            let image = vm.stage.sprites.entry(1).or_default();
            image.asset = "test.mgr".into();
            image.values[0] = 34.;
            vm.save.raw = "first_nsecond".to_string();
            vm.audio_paths.insert(0, "bgm.ogg".into());
            vm.loops.insert(0, true);
            let l = vm.layout();
            let mut bytes = lzf::decode(&lzf::encode(&vm.scene()?), l.size)?;
            vm.frames.clear();
            vm.stage.sprites.clear();
            vm.vars.remove(&(1, 77));
            let resume = vm.restore_scene(&bytes)?;
            assert_eq!(resume, [(0, "bgm.ogg".into(), true)]);
            assert_eq!(vm.frames[0].pc, 2);
            if !compact {
                assert_eq!(vm.frames[0].stack, [0])
            }
            assert_eq!(vm.stage.text, "firstsecond");
            assert_eq!(vm.stage.sprites[&1].values[0], 34.);
            assert_eq!(vm.vars[&(1, 77)], -125);
            assert_eq!(vm.vars[&(2, 23)], 15);
            if !compact {
                vm.save.page_text = vec![
                    (1, "<空,そら>".into(), Some("voice/a.ogg".into())),
                    (2, "next".into(), None),
                ];
                vm.exports.insert(12, vm.frames[0].clone());
                vm.tracks.insert(
                    8,
                    Track {
                        frame: vm.frames[0].clone(),
                        wait: Wait::Run,
                        label: 12,
                        flags: [5, 7],
                        blocked: [44].into_iter().collect(),
                    },
                );
                let mut page = vm.scene()?;
                vm.tracks.clear();
                vm.save.page_text.clear();
                vm.restore_scene(&page)?;
                assert_eq!(vm.stage.text, "空\nnext");
                assert_eq!(vm.stage.ruby[0].reading, "そら");
                assert_eq!(vm.history[0].2.as_deref(), Some("voice/a.ogg"));
                assert_eq!(vm.tracks[&8].frame.pc, 2);
                assert_eq!(vm.tracks[&8].flags, [5, 7]);
                assert!(vm.tracks[&8].blocked.contains(&44));
                put(&mut page, l.page(), 51);
                assert!(vm.restore_scene(&page).is_err());
                put(&mut page, l.page(), 0);
                put(&mut page, l.tracks() + 28 + 128, 1);
                assert!(vm.restore_scene(&page).is_err());
            }
            put(&mut bytes, l.pc(), 1);
            assert!(vm.restore_scene(&bytes).is_err());
            assert_eq!(vm.frames[0].pc, 2);
        }
        Ok(())
    }
    #[test]
    fn choosing_a_story_branch_moves_the_saved_pc_in_the_owner() -> Result<()> {
        let mut vm = Vm::default();
        vm.stage.wide = true;
        let name = "scenario/choice.msc";
        // Empty directories, then a stop at PC 0 and branch at PC 2.
        let script = Script::read(
            name.into(),
            vec![0, 0, 14, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 6, 0, 49, 0, 6],
            false,
        )?;
        vm.scripts.insert(name.into(), script);
        vm.enter(name)?;
        vm.state = 2;
        vm.wait = Wait::Input;
        let mut branch = vm.frames[0].clone();
        branch.pc = 2;
        vm.handlers.insert((170, 2), branch);
        vm.stage.sprites.entry(170).or_default().asset = "button.mgr".into();
        vm.input(InputFrame {
            buttons_pressed: buttons::DOWN,
            ..Default::default()
        })?;
        vm.input(InputFrame {
            buttons_pressed: buttons::ENTER,
            ..Default::default()
        })?;
        assert_eq!(vm.frames.len(), 1);
        assert!(matches!(vm.wait, Wait::Run));
        assert_eq!(get(&vm.scene()?, vm.layout().pc()), 2);
        Ok(())
    }
    #[test]
    fn saving_from_an_input_callback_preserves_stop_and_discards_stale_lines() -> Result<()> {
        let mut vm = Vm::default();
        vm.stage.wide = true;
        let name = "scenario/choice.msc";
        let script = Script::read(
            name.into(),
            vec![0, 0, 14, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 49, 0, 6],
            false,
        )?;
        vm.scripts.insert(name.into(), script);
        vm.enter(name)?;
        vm.frames[0].pc = 2;
        vm.suspended.push((1, Wait::Input));
        vm.enter(name)?;
        vm.save.raw = "old".into();
        vm.save.page_text.push((1, "old".into(), None));
        let bytes = vm.scene()?;
        vm.restore_scene(&bytes)?;
        assert_eq!(vm.frames.len(), 1);
        assert_eq!(vm.frames[0].pc, 2);
        assert!(matches!(vm.wait, Wait::Input));
        assert!(vm.stage.text.is_empty());
        Ok(())
    }
    #[test]
    fn compact_system_offsets_and_bitmap_limits() {
        let mut vm = Vm::default();
        vm.save.compact = true;
        let mut source = vec![0; 266980];
        source[266968..].fill(0xc7);
        put(&mut source, 724, 1);
        put(&mut source, 728, 477);
        put(&mut source, 4820, -33);
        vm.system_in(source);
        assert_eq!(vm.vars[&(2, 1)], 477);
        assert_eq!(vm.vars[&(2, 1024)], -33);
        assert_eq!(vm.settings[&(24, 0)], 1);
        vm.save.mark(0);
        vm.save.chapter = 255;
        assert!(!vm.save.mark(8191));
        assert!(vm.save.mark(8191));
        assert!(!vm.save.mark(8192));
        vm.save.chapter = 256;
        assert!(!vm.save.mark(0));
        let b = vm.system_out();
        assert_eq!(b[4824], 128);
        assert_eq!(b[266967], 1);
        assert_eq!(get(&b, 4820), -33);
        assert_eq!(&b[266968..], &[0xc7; 12]);
    }
    #[test]
    fn compact_dialog_persists_font_mouse_voice_and_opacity() {
        let mut vm = Vm::default();
        vm.save.compact = true;
        vm.system_in(vec![0; 266980]);
        vm.stage.fonts = vec!["ＭＳ ゴシック".into()];
        vm.remember_font();
        for (id, value) in [(19, 2), (20, 37), (22, 1), (23, 2), (24, 1), (25, 1)] {
            vm.settings.insert((id, 0), value);
        }
        let bytes = vm.system_out();
        for (offset, value) in [
            (704, 2),
            (708, 37),
            (716, 1),
            (720, 2),
            (724, 1),
            (266976, 1),
        ] {
            assert_eq!(get(&bytes, offset), value)
        }
        let mut restored = Vm::default();
        restored.save.compact = true;
        restored.system_in(bytes);
        restored.refresh_options();
        assert_eq!(restored.stage.transparency, 37);
        assert_eq!(restored.saved_font(), "ＭＳ ゴシック");
        assert_eq!(restored.settings, vm.settings);
    }
    #[test]
    fn compact_scene_retains_last_button_and_track() -> Result<()> {
        let mut vm = Vm::default();
        vm.save.compact = true;
        let name = "scenario/t.msc";
        let script = Script::read(
            name.into(),
            vec![
                0, 0, 21, 0, 0, 0, 7, 0, 0, 0, 0, 1, 0, 2, 0, 0, 0, 0, 0, 0, 0, 0, 49, 0, 6,
            ],
            true,
        )?;
        vm.scripts.insert(name.into(), script);
        vm.enter(name)?;
        let f = vm.frames[0].label(1)?;
        vm.handlers.insert((256, 2), f.clone());
        vm.exports.insert(5, f.clone());
        vm.stage.sprites.entry(256).or_default().asset = "ui.mgr".into();
        vm.tracks.insert(
            8,
            Track {
                frame: f,
                wait: Wait::Run,
                label: 5,
                flags: [0, 1],
                blocked: [256].into_iter().collect(),
            },
        );
        let b = vm.scene()?;
        assert_eq!(get(&b, 0x890b8), 2);
        assert_eq!(get(&b, 0x870bc - 4), 1);
        vm.handlers.clear();
        vm.tracks.clear();
        vm.restore_scene(&b)?;
        assert!(vm.tracks[&8].blocked.contains(&256));
        assert_eq!(vm.handlers[&(256, 2)].pc, 2);
        Ok(())
    }
    #[test]
    fn read_bitmap_and_global_bank_survive_reopen() {
        for wide in [false, true] {
            let mut vm = Vm::default();
            vm.stage.wide = wide;
            vm.system_in(vec![0; vm.layout().sys]);
            vm.save.chapter = if wide { 499 } else { 199 };
            assert!(!vm.save.mark(9999));
            assert!(vm.save.mark(9999));
            assert!(!vm.save.mark(10000));
            vm.vars.insert((2, 1100), 456);
            vm.settings.insert((17, 7), 5);
            let bytes = vm.system_out();
            let mut other = Vm::default();
            other.system_in(bytes);
            other.save.chapter = vm.save.chapter;
            assert!(other.save.mark(9999));
            assert_eq!(other.vars[&(2, 1100)], 456);
            assert_eq!(other.settings[&(17, 7)], 5);
        }
    }
}
