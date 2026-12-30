// SPDX-License-Identifier: MPL-2.0
//! MAIMIKO 4155C0 / 414FB0. Regular slots, excluding the global and history
//! files .000 and .201. The active PC is a replay line, a caller PC points to
//! the call itself. Resources are resolved anew before installing the stack.
use super::*;
use crysirror_core::service::ClientStorage;
use encoding_rs::SHIFT_JIS;

pub const PREV: [i32; 4] = [180, 45, 66, 36];
pub const NEXT: [i32; 4] = [554, 45, 66, 36];
pub const ACCEPT: [i32; 4] = [386, 500, 110, 40];
pub const CANCEL: [i32; 4] = [506, 500, 114, 40];
const SIZE: usize = 3400;
const BANKS: [(&str, usize); 4] = [("$tmp", 256), ("$glo", 256), ("$map", 100), ("$ssf", 200)];
pub(crate) fn put(s: &str, b: &mut [u8]) -> Result<()> {
    let (v, _, bad) = SHIFT_JIS.encode(s);
    ensure!(
        !bad && !v.contains(&0) && v.len() < b.len(),
        "invalid slot field"
    );
    b[..v.len()].copy_from_slice(&v);
    Ok(())
}
pub(crate) fn field(b: &[u8]) -> Result<&[u8]> {
    Ok(&b[..b
        .iter()
        .position(|&x| x == 0)
        .context("missing slot string terminator")?])
}
fn word(b: &[u8]) -> u32 {
    u32::from_le_bytes(b[..4].try_into().unwrap())
}
pub struct Loaded {
    frames: Vec<Frame>,
    vars: Vars,
    section: String,
    stage: Stage,
    music: Vec<u8>,
    full_page: bool,
}
pub struct Picker {
    pub save: bool,
    pub replay: bool,
    pub selected: u16,
    pub overwrite: bool,
    pub empty: bool,
}
impl Picker {
    pub fn new(save: bool, replay: bool) -> Self {
        Self {
            save,
            replay,
            selected: 1,
            overwrite: false,
            empty: false,
        }
    }
    fn resume(&self) -> Wait {
        if self.replay { Wait::Key } else { Wait::Run }
    }
    pub fn handle(&mut self, input: InputFrame) -> Option<bool> {
        let b = input.buttons_pressed;
        let clicked = |rect| b & buttons::MOUSE_LEFT != 0 && stage::message::hit(input, rect);
        if b & (buttons::MOUSE_RIGHT | buttons::ESCAPE) != 0 || clicked(CANCEL) {
            return Some(false);
        }
        let delta = if b & buttons::UP != 0 {
            -1
        } else if b & buttons::DOWN != 0 {
            1
        } else if b & (buttons::LEFT | buttons::PAGE_UP) != 0 || clicked(PREV) {
            -10
        } else if b & (buttons::RIGHT | buttons::PAGE_DOWN) != 0 || clicked(NEXT) {
            10
        } else {
            0
        };
        if delta != 0 {
            self.selected = ((self.selected as i32 - 1 + delta).rem_euclid(200) + 1) as u16;
            self.overwrite = false;
            self.empty = false;
        }
        if b & buttons::MOUSE_LEFT != 0
            && (180..620).contains(&input.pointer_x)
            && (90..490).contains(&input.pointer_y)
        {
            let n = (self.selected - 1) / 10 * 10 + 1 + ((input.pointer_y - 90) / 40) as u16;
            if self.selected != n {
                self.overwrite = false;
                self.empty = false;
            }
            self.selected = n;
            return Some(true);
        }
        (b & (buttons::ENTER | buttons::SPACE) != 0 || clicked(ACCEPT)).then_some(true)
    }
}
impl Stage {
    fn encode_layers(&self, out: &mut [u8]) -> Result<()> {
        for (i, row) in out.as_chunks_mut::<116>().0.iter_mut().enumerate() {
            let Some(layer) = self.layers.get(&(i as u32 + 1)) else {
                continue;
            };
            // The capture is a transient presenter resource, never a PAC name.
            if i == 10
                && self
                    .captured
                    .as_deref()
                    .is_some_and(|path| layer["paint"]["asset"] == path)
            {
                continue;
            }
            let name = layer["paint"]["asset"]
                .as_str()
                .and_then(|s| s.rsplit('/').next())
                .context("not an image layer")?;
            put(name, &mut row[..32])?;
            row[32] = 1;
            row[33] = u8::from(i == 11);
            let [x, y, w, h]: [i32; 4] = serde_json::from_value(layer["rect"].clone())?;
            let (sx, sy) = if i == 11 {
                (1., 1.)
            } else {
                (w as f32 / 800., h as f32 / 600.)
            };
            for (off, n) in [
                (36, x as f32),
                (40, if i == 11 { 2. } else { y as f32 }),
                (72, 1.),
                (80, sx),
                (84, sy),
                (96, sx),
                (100, sy),
            ] {
                row[off..off + 4].copy_from_slice(&n.to_le_bytes());
            }
            for (off, n) in [(44, x), (48, y), (60, x), (64, y)] {
                row[off..off + 4].copy_from_slice(&n.to_le_bytes());
            }
        }
        Ok(())
    }
    fn decode_layers(&mut self, data: &[u8]) -> Result<()> {
        for (i, row) in data.as_chunks::<116>().0.iter().enumerate() {
            if row[32] == 0 {
                continue;
            }
            ensure!(row[32] == 1, "invalid saved plane");
            let f = |at: usize| f32::from_bits(word(&row[at..]));
            let rect = if i == 11 {
                [0, 42, 160, 40]
            } else {
                let (x, y, sx, sy) = (f(36), f(40), f(80), f(84));
                ensure!(
                    x.abs() <= 32768.
                        && y.abs() <= 32768.
                        && sx > 0.
                        && sx <= 40.
                        && sy > 0.
                        && sy <= 40.,
                    "invalid saved transform"
                );
                [
                    x as i32,
                    y as i32,
                    (sx * 800.).round() as i32,
                    (sy * 600.).round() as i32,
                ]
            };
            self.image(i as u32 + 1, &key(field(&row[..32])?)?, rect);
        }
        Ok(())
    }
}
impl Player {
    fn encode_slot(&self, slot: u16, replay: bool) -> Result<Vec<u8>> {
        let (current, stack) = self.frames.split_last().context("empty stack")?;
        ensure!(stack.len() <= 19, "slot call depth");
        let mut out = vec![0; SIZE];
        put(&format!("{slot:3}: --/-- --:-- "), &mut out[..18])?;
        put(&self.section, &mut out[17..81])?;
        put(&self.vars.read(b"$glo008")?.to_string(), &mut out[250..256])?;
        let mut offset = 256;
        for (bank, n) in BANKS {
            for i in 0..n {
                out[offset + i] = *self.vars.0.get(&(bank.into(), i)).unwrap_or(&0);
            }
            offset += n;
        }
        put(&current.program.name, &mut out[1068..1132])?;
        let pc = current
            .pc
            .checked_sub(usize::from(replay))
            .context("bad slot PC")?;
        out[1132..1136].copy_from_slice(&(pc as u32).to_le_bytes());
        for (row, f) in out[1136..1936]
            .as_chunks_mut::<40>()
            .0
            .iter_mut()
            .zip(stack)
        {
            put(&f.program.name, &mut row[..32])?;
            row[32..34].copy_from_slice(&(f.script_id as u16).to_le_bytes());
            row[36..].copy_from_slice(
                &(f.pc.checked_sub(1).context("bad return PC")? as u32).to_le_bytes(),
            );
        }
        out[1936..1940].copy_from_slice(&(stack.len() as u32).to_le_bytes());
        self.stage.encode_layers(&mut out[1940..3332])?;
        if let Some(name) = &self.music {
            put(name, &mut out[3332..3364])?;
        }
        out[3365] = if self.window.page.is_some() { 2 } else { 1 };
        Ok(out)
    }
    pub fn open_picker(&mut self, save: bool, replay: bool) {
        let p = Picker::new(save, replay);
        self.stage.picker(&p);
        self.wait = Wait::Slots(p);
    }
    pub fn pick(&mut self, h: &mut dyn HostServices, input: InputFrame) -> Result<()> {
        let Wait::Slots(p) = &mut self.wait else {
            unreachable!()
        };
        let choice = p.handle(input);
        let resume = p.resume();
        let slot = p.selected;
        let replay = p.replay;
        let save = p.save;
        let overwrite = p.overwrite;
        if choice.is_none() {
            self.stage.picker(p);
            return Ok(());
        }
        self.stage.close_picker();
        if choice == Some(false) {
            self.wait = resume;
            return Ok(());
        }
        self.slot_io(h, slot, save, replay, overwrite)
    }
    pub fn slot_io(
        &mut self,
        h: &mut dyn HostServices,
        slot: u16,
        save: bool,
        replay: bool,
        overwrite: bool,
    ) -> Result<()> {
        let store = h.storage(self.id)?;
        let path = VfsPath::new(Mount::Save, &format!("save/savedata.{slot:03}"))?;
        let root = self.stage.root.clone();
        let bytes = if save {
            Some((self.encode_slot(slot, replay)?, self.global_bytes()?))
        } else {
            None
        };
        self.wait = Wait::SlotIo(self.pool.spawn(move |cancel| {
            cancel.check()?;
            let exists = store.metadata(Mount::Save, path.relative())?.is_some();
            if !save && !exists && slot == 900 {
                return Ok(WaitResult::QuickEmpty);
            }
            if (save && exists && !overwrite) || (!save && !exists) {
                return Ok(WaitResult::Retry(Picker {
                    save,
                    replay,
                    selected: slot,
                    overwrite: save,
                    empty: !save,
                }));
            }
            if let Some((data, global_data)) = bytes {
                cancel.check()?;
                store.write_atomic(&global::path()?, &global_data)?;
                store.write_atomic(&path, &data)?;
                Ok(WaitResult::Written(replay))
            } else {
                let read = store.open_read(&path)?;
                let data =
                    crysirror_resource::io::read_all_checked(read.as_ref(), SIZE as u64, &|| {
                        cancel.check()
                    })?;
                let loaded = decode(&data, root, store.as_ref(), &|| cancel.check())?;
                cancel.check()?;
                Ok(WaitResult::Read(Box::new(loaded)))
            }
        })?);
        Ok(())
    }
    pub fn slot_ready(&mut self, h: &mut dyn HostServices, result: WaitResult) -> Result<()> {
        self.wait = match result {
            WaitResult::QuickEmpty => {
                let d = dialog::Dialog::QuickEmpty;
                self.stage.dialog(&d, &self.levels, &self.vars);
                Wait::Dialog(d)
            }
            WaitResult::Written(true) => Wait::Key,
            WaitResult::Written(false) => Wait::Run,
            WaitResult::Retry(p) => {
                self.stage.picker(&p);
                Wait::Slots(p)
            }
            WaitResult::Read(mut state) => {
                for channel in 0..4 {
                    self.audio.stop(h, channel, 0.)?;
                }
                self.music = None;
                if !state.music.is_empty() {
                    self.sound(h, "mus", &state.music, 0, 0)?;
                }
                self.replays.clear();
                self.window = Default::default();
                self.window.page = state.full_page.then(stage::message::Page::default);
                self.stage.variant = None;
                self.sequence = None;
                self.frames = state.frames;
                self.script_id = self.frames.last().unwrap().script_id;
                self.section = state.section;
                self.vars
                    .0
                    .retain(|(bank, _), _| !BANKS.iter().any(|(n, _)| n == bank));
                self.vars.0.append(&mut state.vars.0);
                self.stage.layers = state.stage.layers;
                self.stage.seen.append(&mut state.stage.seen);
                self.lock = false;
                self.skip = false;
                self.end_mode = false;
                self.end_allowed = false;
                Wait::Run
            }
        };
        Ok(())
    }
}
pub enum WaitResult {
    QuickEmpty,
    Retry(Picker),
    Written(bool),
    Read(Box<Loaded>),
}

fn decode(
    data: &[u8],
    root: String,
    store: &dyn ClientStorage,
    check: &dyn Fn() -> Result<()>,
) -> Result<Loaded> {
    ensure!(data.len() == SIZE, "invalid regular slot size");
    let section = text(field(&data[17..250])?)?;
    let mut vars = Vars::default();
    let mut off = 256;
    for (bank, n) in BANKS {
        for (i, &v) in data[off..off + n].iter().enumerate() {
            if v != 0 {
                vars.0.insert((bank.into(), i), v);
            }
        }
        off += n;
    }
    let mut frames = vec![];
    let count = word(&data[1936..]) as usize;
    ensure!(count <= 19, "bad slot depth");
    let mut remaining = 32u64 << 20;
    for i in 0..=count {
        check()?;
        let (name, pc, id) = if i == count {
            (
                field(&data[1068..1132])?,
                word(&data[1132..]) as usize,
                None,
            )
        } else {
            let row = &data[1136 + 40 * i..];
            (
                field(&row[..32])?,
                (word(&row[36..]) as usize)
                    .checked_add(1)
                    .context("slot PC overflow")?,
                Some(u16::from_le_bytes([row[32], row[33]]) as i32),
            )
        };
        let name = key(name)?;
        let path = VfsPath::new(Mount::Asset, &format!("{root}/srp/{name}"))?;
        let reader = store.open_asset(&path)?;
        let bytes = crysirror_resource::io::read_all_checked(
            reader.as_ref(),
            remaining.min(8 << 20),
            check,
        )?;
        remaining -= bytes.len() as u64;
        let program = Arc::new(Script::parse(name, &bytes)?);
        ensure!(pc < program.lines.len(), "saved PC out of range");
        let script_id = id
            .or_else(|| {
                program.lines[0]
                    .strip_prefix(&[0xa0])
                    .and_then(|b| number(b, 10).ok())
            })
            .unwrap_or(0);
        frames.push(Frame {
            program,
            pc,
            script_id,
        });
    }
    let mut stage = Stage::new(root);
    stage.decode_layers(&data[1940..3332])?;
    Ok(Loaded {
        frames,
        vars,
        stage,
        section,
        music: field(&data[3332..3364])?.to_vec(),
        full_page: data[3365] == 2,
    })
}
