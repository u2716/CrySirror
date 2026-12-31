// SPDX-License-Identifier: MPL-2.0
//! AGE save slots inside the client's Save mount. CrySirror owns the DAT
//! payload (not an original AGE file). Keep it apart from retail saves even
//! if a user has mounted the original save directory. STH is ordinary BMP.
use super::*;
use chrono::{Datelike, Local, Timelike};
use crysirror_core::Error;
use crysirror_image::bmp_encode::{BmpDepth, encode_bmp};

const HEADER: usize = 0x124;
const LIMIT: usize = 64 << 20;
const BODY: &[u8] = b"CrySirror-AGE-1\0";

pub(crate) struct Job {
    pub(crate) op: u32,
    pub(crate) status: u32,
    pub(crate) file: i32,
    pub(crate) other: i32,
    pub(crate) keys: [u32; 7],
    pub(crate) replace: bool,
}
pub(crate) enum Completed {
    Status(u32, i32),
    Saved(u32),
    Confirm(Job),
    Metadata(u32, [u32; 7], [i32; 7]),
    Thumbnail(u32, u32, agf::Bitmap),
    Load(Box<Load>),
}

pub(crate) struct Capture {
    seconds: u32,
    frames: VecDeque<Coordinate>,
    payload: Vec<u8>,
}

#[derive(Serialize, Deserialize)]
struct Banks {
    ints: BTreeMap<u32, i32>,
    floats: BTreeMap<u32, u32>,
    strings: BTreeMap<u32, String>,
}

// Only resource selectors go to disk, never leases, decoded pixels, device
// handles, or the selected save menu's live surface table.
#[derive(Serialize, Deserialize)]
struct Payload<G, H> {
    banks: Banks,
    bgm: u32,
    sounds: BTreeMap<u32, u32>,
    reload: BTreeMap<u32, u32>,
    graphics: G,
    history: H,
}
type Saved = Payload<objects::Registry, history::History>;

// The sound block is selected by engine revision, not SAVEVERSION.
// 4.72 445840 / 440a20 / 52e7d0: 32 native SFX selectors in all
// three layouts (4.60B: 10). The stored keys are *native* ordinals.
// The host reserves 11..14 for BGM and voice even on the newer builds.
fn sound_count(dir: &Catalog) -> u32 {
    match dir.save_header.get(..7) {
        Some(b"S4IC472" | b"S4IC482" | b"S4IC485" | b"S5IC502") => 32,
        _ => 10,
    }
}

fn sound_channels(count: u32) -> impl Iterator<Item = u32> {
    (0..count).map(music::channels::sample)
}

pub(crate) struct Load {
    status: u32,
    seconds: u32,
    frames: VecDeque<Coordinate>,
    data: Saved,
    sound_count: u32,
    pub(crate) full: bool,
    pub(crate) restore_scene: bool,
    clear_records: bool,
    release_models: bool,
    pub(crate) release: bool,
    callback: Option<u32>,
}

fn number(slot: i32, ext: &str) -> Result<VfsPath> {
    let prefix = if slot < 0 { "-" } else { "" };
    Ok(VfsPath::new(
        Mount::Save,
        &format!("age-SAVE{prefix}{:02}.{ext}", slot.unsigned_abs()),
    )?)
}

fn path(op: u32, file: i32, dir: &Catalog) -> Result<VfsPath> {
    if (0xaa..=0xac).contains(&op) {
        // The old operations take a catalog id, never an arbitrary pathname.
        let name = dir.member_name(file as u32)?;
        ensure!(
            !name.is_empty() && !name.contains(['/', '\\', ':']),
            "invalid AGE save name"
        );
        return Ok(VfsPath::new(
            Mount::Save,
            &format!("age-named-{}", name.to_ascii_uppercase()),
        )?);
    }
    number(
        file,
        if matches!(op, 0x1ae | 0x1af) {
            "STH"
        } else {
            "DAT"
        },
    )
}

fn bytes(fs: &dyn ClientStorage, path: &VfsPath) -> Result<Vec<u8>> {
    match fs.open_read(path) {
        Ok(file) => read_all(&*file, LIMIT as u64),
        Err(Error::Unsupported(_)) => {
            let bytes = fs.read(path)?;
            ensure!(bytes.len() <= LIMIT, "AGE slot limit");
            Ok(bytes)
        }
        Err(e) => Err(e.into()),
    }
}

// None = cannot open (1), Some(short) = bad fixed header (2). Listing pages
// must not decode the payload or require an intact history tail.
fn read_header(fs: &dyn ClientStorage, path: &VfsPath) -> Option<Vec<u8>> {
    match fs.open_read(path) {
        Ok(file) => {
            let mut out = vec![0; HEADER];
            if read_exact_at(&*file, 0, &mut out).is_err() {
                out.clear();
            }
            Some(out)
        }
        Err(Error::Unsupported(_)) => {
            let mut all = fs.read(path).ok()?;
            all.truncate(HEADER);
            Some(all)
        }
        Err(_) => None,
    }
}

fn pair(fs: &dyn ClientStorage, src: i32, dst: Option<i32>) -> i32 {
    let member = |ext: &str| -> Result<()> {
        let from = number(src, ext)?;
        if let Some(to) = dst {
            ensure!(src != to, "same AGE slot");
            fs.write_atomic(&number(to, ext)?, &bytes(fs, &from)?)?;
        } else {
            // Some stores treat removal of a missing path as success.
            match fs.open_read(&from) {
                Ok(_) => (),
                Err(Error::Unsupported(_)) => {
                    fs.read(&from)?;
                }
                Err(e) => return Err(e.into()),
            }
            fs.remove(&from)?;
        }
        Ok(())
    };
    let dat = member("DAT");
    let sth = member("STH");
    if sth.is_err() {
        2
    } else {
        i32::from(dat.is_err())
    }
}

fn version(dir: &Catalog) -> Result<u32> {
    let value = dir.setting_number("SAVEVERSION")?;
    Ok(if value == 0 && dir.save_header.starts_with(b"S3IC087") {
        100
    } else {
        value
    })
}
fn prefix(dir: &Catalog) -> Result<[u32; 3]> {
    let v = version(dir)?;
    let h = &dir.save_header;
    let at = if v == 100 { 0x114 } else { 0xf0 };
    Ok([
        word(h, at)?,
        if v == 100 || (v >= 300 && v % 100 >= 20) {
            word(h, at + 4)?
        } else {
            0
        },
        word(h, at + 8)?,
    ])
}
fn game_id(header: &[u8]) -> Result<&[u8]> {
    let field = header.get(8..0xf0).context("short AGE game ID")?;
    Ok(&field[..field
        .iter()
        .position(|&v| v == 0)
        .context("unterminated AGE game ID")?])
}

fn make_header(dir: &Catalog, seconds: u32) -> Result<Vec<u8>> {
    let src = &dir.save_header;
    let id = game_id(src)?;
    let mut out = vec![0u8; HEADER];
    // Distinct magic prevents accidental acceptance of a CrySirror payload
    // by a retail player. The time and version fields retain AGE's offsets.
    out[..4].copy_from_slice(if src.starts_with(b"S3") {
        b"C3SD"
    } else {
        b"C4SD"
    });
    out[4..8].copy_from_slice(b"CRYS");
    out[8..8 + id.len()].copy_from_slice(id);
    let t = Local::now();
    for (i, field) in [
        t.year() as u32,
        t.month(),
        t.weekday().num_days_from_sunday(),
        t.day(),
        t.hour(),
        t.minute(),
        t.second(),
        t.timestamp_subsec_millis(),
    ]
    .iter()
    .enumerate()
    {
        let p = 0x108 + 2 * i;
        out[p..p + 2].copy_from_slice(&(*field as u16).to_le_bytes());
    }
    let v = version(dir)?;
    out[0x118..0x11c].copy_from_slice(&seconds.to_le_bytes());
    out[0x11c..0x120].copy_from_slice(&(v / 100).to_le_bytes());
    out[0x120..HEADER].copy_from_slice(&(v % 100).to_le_bytes());
    Ok(out)
}

fn metadata(dir: &Catalog, h: &[u8], check_version: bool) -> Result<[i32; 7]> {
    let magic = if dir.save_header.starts_with(b"S3") {
        b"C3SD"
    } else {
        b"C4SD"
    };
    ensure!(
        h.len() >= HEADER && h.starts_with(magic) && game_id(h)? == game_id(&dir.save_header)?,
        "incompatible AGE save"
    );
    if check_version {
        let v = version(dir)?;
        ensure!(
            word(h, 0x11c)? == v / 100 && word(h, 0x120)? == v % 100,
            "incompatible AGE save version"
        );
    }
    let field = |i| u16::from_le_bytes([h[i], h[i + 1]]) as i32;
    Ok([
        field(0x108),
        field(0x10a),
        field(0x10e),
        field(0x110),
        field(0x112),
        field(0x114),
        word(h, 0x118)? as i32,
    ])
}

fn thumbnail(image: &agf::Bitmap, header: &[u8]) -> Result<Vec<u8>> {
    ensure!(image.valid(), "invalid AGE thumbnail source");
    let [w, h] = image.size;
    let d3dx = header.starts_with(b"S4IC413");
    let bgra = d3dx || header.starts_with(b"S4IC482") || header.starts_with(b"S4IC485");
    let mut bmp = encode_bmp(
        w,
        h,
        &image.rgba,
        if bgra {
            BmpDepth::Bgra32
        } else {
            BmpDepth::Bgr24
        },
    )?;
    if bgra {
        for a in bmp[54..].chunks_exact_mut(4) {
            a[3] = 255;
        }
    }
    if d3dx {
        bmp[38..42].copy_from_slice(&2834u32.to_le_bytes());
        bmp[42..46].copy_from_slice(&2834u32.to_le_bytes());
        bmp.extend([0; 2]);
    }
    let size = bmp.len() as u32 - if d3dx { 0 } else { 14 };
    bmp[2..6].copy_from_slice(&size.to_le_bytes());
    Ok(bmp)
}

fn decode_thumbnail(data: &[u8]) -> Result<agf::Bitmap> {
    let img = crysirror_image::decode_standard(data)?;
    let image = agf::Bitmap {
        size: [img.width, img.height],
        rgba: img.rgba.into(),
    };
    ensure!(image.valid(), "invalid AGE thumbnail");
    Ok(image)
}

struct Bounded(Vec<u8>);
impl std::io::Write for Bounded {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        if bytes.len() > LIMIT - self.0.len() {
            return Err(std::io::Error::other("AGE slot budget"));
        }
        self.0.extend_from_slice(bytes);
        Ok(bytes.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl Capture {
    fn new(s: &State, dir: &Catalog) -> Result<Self> {
        let [ni, nf, ns] = prefix(dir)?;
        let banks = Banks {
            ints: s
                .ints
                .range(..ni.min(LOCAL))
                .map(|(&k, &v)| (k, v))
                .collect(),
            floats: s
                .floats
                .range(..nf.min(LOCAL))
                .map(|(&k, &v)| (k, v))
                .collect(),
            strings: s
                .strings
                .range(..ns.min(LOCAL))
                .map(|(&k, v)| (k, v.clone()))
                .collect(),
        };
        let reload = s
            .age
            .page_sources
            .iter()
            .filter_map(|(&slot, &resource)| {
                let flag = s.age.persistence.get(&slot).copied().unwrap_or(0);
                (flag & 1 != 0 && (resource as i32) >= 0).then_some((slot, resource))
            })
            .collect();
        let data = Payload {
            banks,
            bgm: s.age.music.retained,
            sounds: (0..sound_count(dir))
                .filter_map(|n| {
                    let id = *s.age.sounds.get(&music::channels::sample(n))?;
                    ((id as i32) > 0).then_some((n, id))
                })
                .collect(),
            reload,
            graphics: &s.age.graphics,
            history: &s.age.history,
        };
        let mut encoded = Bounded(Vec::new());
        serde_json::to_writer(&mut encoded, &data)?;
        let frames = if version(dir)? == 100 {
            VecDeque::new()
        } else {
            Coordinate::capture(s)?
        };
        Ok(Self {
            seconds: s.age.saves.play_seconds(),
            frames,
            payload: encoded.0,
        })
    }

    fn encode(mut self, dir: &Catalog, fs: &dyn ClientStorage) -> Result<Vec<u8>> {
        for frame in &mut self.frames {
            if frame.call.is_some() || !frame.returns.is_empty() {
                frame.relativize(&Script::load(fs, dir, frame.module)?)?;
            }
        }
        let mut out = make_header(dir, self.seconds)?;
        out.extend_from_slice(BODY);
        let stack = serde_json::to_vec(&self.frames)?;
        out.extend_from_slice(&(stack.len() as u32).to_le_bytes());
        out.extend(stack);
        ensure!(out.len() + self.payload.len() <= LIMIT, "AGE save size");
        out.append(&mut self.payload);
        Ok(out)
    }
}

impl Load {
    fn decode(dir: &Catalog, bytes: &[u8], job: &Job) -> Result<Self> {
        let seconds = metadata(dir, bytes, true)?[6] as u32;
        let content = bytes[HEADER..]
            .strip_prefix(BODY)
            .context("unrecognized AGE slot encoding")?;
        let n = word(content, 0)? as usize;
        ensure!(
            n <= content.len() - 4 && n <= 512 * 1024,
            "invalid AGE frame list"
        );
        let frames: VecDeque<Coordinate> = serde_json::from_slice(&content[4..4 + n])?;
        let mut data: Saved = serde_json::from_slice(&content[4 + n..])?;
        let sound_count = sound_count(dir);
        let [ni, nf, ns] = prefix(dir)?;
        let check = |len: usize, last: Option<&u32>, end: u32| {
            len <= 262144 && last.is_none_or(|&k| k < end.min(LOCAL))
        };
        ensure!(
            check(
                data.banks.ints.len(),
                data.banks.ints.keys().next_back(),
                ni
            ) && check(
                data.banks.floats.len(),
                data.banks.floats.keys().next_back(),
                nf
            ) && check(
                data.banks.strings.len(),
                data.banks.strings.keys().next_back(),
                ns
            ) && data.banks.strings.values().all(|v| v.len() <= 65536 * 3)
                && data.sounds.keys().all(|&k| k < sound_count)
                && data.reload.keys().all(|&k| k < 1000),
            "invalid AGE saved state"
        );
        let display = Display {
            graphics: std::mem::take(&mut data.graphics),
            history: std::mem::take(&mut data.history),
            ..Default::default()
        };
        ensure!(display.valid_graphics(), "invalid AGE graphics or history");
        data.graphics = display.graphics;
        data.history = display.history;
        let v = version(dir)?;
        let full = job.op == 0x1a1 || (job.op == 0xab && v >= 200);
        if full {
            ensure!(
                !frames.is_empty()
                    && frames.len() <= 65
                    && frames.iter().enumerate().all(|(i, f)| {
                        f.depth == i
                            && f.returns.len() <= 256
                            && f.call.is_some() == (i + 1 < frames.len())
                            && dir.member_name(f.module).is_ok()
                    }),
                "invalid AGE frame chain"
            );
            ensure!(
                frames.back().unwrap().boundary.is_some(),
                "missing AGE terminal T1"
            );
        }
        let restore_scene =
            full || (job.op == 0x19f && v >= 300 && !dir.save_header.starts_with(b"S4IC415"));
        let clear_records = restore_scene && dir.setting_number("CREATEOBJECT")? & 2 != 0;
        let release = clear_records && dir.setting_number("AUTOFREETEX")? & 2 != 0;
        let release_models = release || (clear_records && dir.save_header.starts_with(b"S4IC450"));
        Ok(Self {
            status: job.status,
            seconds,
            frames,
            data,
            sound_count,
            full,
            restore_scene,
            clear_records,
            release_models,
            release,
            callback: if full { dir.callback_load() } else { None },
        })
    }
    pub(crate) fn reloaded_sfx(&self) -> impl Iterator<Item = u32> {
        sound_channels(self.sound_count)
    }
    pub(crate) fn reloads(&self) -> impl Iterator<Item = u32> + '_ {
        self.data.reload.keys().copied()
    }
    pub(crate) fn apply(self, s: &mut State) -> Result<()> {
        let Self {
            seconds,
            frames,
            full,
            restore_scene,
            clear_records,
            release_models,
            status,
            callback,
            data,
            sound_count,
            ..
        } = self;
        if full {
            Frame::take(s);
            s.frames.clear();
            s.age.window = None;
            s.age.save_depth = None;
            s.age.marker = None;
            s.age.pending_read.clear();
            s.menu = Default::default();
            s.scene.waiting = false;
            s.scene.revealing = None;
            s.scene.delay = 0;
            s.scene.choosing = false;
            s.scene.choices.clear();
            s.age.history = data.history;
        }
        fn replace<T>(live: &mut BTreeMap<u32, T>, mut saved: BTreeMap<u32, T>) {
            saved.append(&mut live.split_off(&LOCAL));
            *live = saved;
        }
        replace(&mut s.ints, data.banks.ints);
        replace(&mut s.floats, data.banks.floats);
        replace(&mut s.strings, data.banks.strings);
        if restore_scene {
            if clear_records {
                s.age.d2d.clear();
                s.age.live.objects.clear();
            }
            if release_models {
                s.age.live.release_all();
            }
            s.age.graphics = data.graphics;
            s.age.commands.clear();
            // Clear every former SFX slot, including those omitted from
            // the sparse payload. Never displace a resident voice.
            for ch in sound_channels(sound_count) {
                s.age.sounds.remove(&ch);
            }
            for (n, id) in data.sounds {
                if (id as i32) > 0 {
                    s.age.sounds.insert(music::channels::sample(n), id);
                }
            }
            s.age.music = Default::default();
            s.age.music.retained = data.bgm;
            s.age.sources.extend(data.reload);
            s.scene.dirty = true;
        }
        s.age.saves.clock.pending = seconds;
        if full {
            s.age.saves.resume = frames;
            s.age.saves.callback = callback.is_some();
            if let Some(module) = callback {
                s.module = module;
                s.pc = 0;
            } else {
                start_frame(s)?;
            }
        } else {
            s.put(status, 0)?;
        }
        Ok(())
    }
}

impl Job {
    pub(super) fn new(op: u32, status: u32, file: i32) -> Self {
        Self {
            op,
            status,
            file,
            other: 0,
            keys: [0; 7],
            replace: false,
        }
    }
    pub(crate) fn capture(&self, s: &State, dir: &Catalog) -> Result<Option<Capture>> {
        matches!(self.op, 0xaa | 0x19e)
            .then(|| Capture::new(s, dir))
            .transpose()
    }
    pub(crate) fn execute(
        self,
        fs: &dyn ClientStorage,
        dir: &Catalog,
        capture: Option<Capture>,
        image: Option<agf::Bitmap>,
    ) -> Result<Completed> {
        let Self {
            status,
            op,
            file,
            other,
            ..
        } = self;
        let fail = |code| Completed::Status(status, code);
        let path = path(op, file, dir)?;
        Ok(match op {
            0xaa | 0x19e => {
                if op == 0x19e
                    && !self.replace
                    && let Some(h) = read_header(fs, &path)
                    && metadata(dir, &h, true).is_err()
                {
                    return Ok(Completed::Confirm(self));
                }
                let data = match capture.context("missing AGE snapshot")?.encode(dir, fs) {
                    Ok(data) => data,
                    Err(e) => {
                        eprintln!("AGE {op:#x} could not serialize slot {file}: {e:#}");
                        return Ok(fail(if op == 0xaa { 4 } else { 1 }));
                    }
                };
                if fs.write_atomic(&path, &data).is_ok() {
                    Completed::Saved(status)
                } else {
                    fail(1)
                }
            }
            0xab | 0x19f | 0x1a1 => {
                let Ok(data) = bytes(fs, &path) else {
                    return Ok(fail(1));
                };
                match Load::decode(dir, &data, &self) {
                    Ok(load) => Completed::Load(Box::new(load)),
                    Err(e) if op == 0xab => {
                        eprintln!("AGE incompatible named save: {e:#}");
                        fail(6)
                    }
                    Err(e) => return Err(e.context("invalid AGE numbered save")),
                }
            }
            0xac | 0x1a0 => match read_header(fs, &path) {
                None => fail(1),
                Some(h) => match metadata(dir, &h, op == 0x1a0) {
                    Ok(values) => Completed::Metadata(status, self.keys, values),
                    Err(_) => fail(2),
                },
            },
            0x354 => {
                // SYS4472 455a40 tests PathFileExistsA, not a successful
                // header read. A directory of this name counts as well.
                let present = match fs.metadata(Mount::Save, path.relative()) {
                    Ok(info) => info.is_some(),
                    Err(Error::Unsupported(_)) => fs
                        .list(Mount::Save, "")?
                        .iter()
                        .any(|n| n.eq_ignore_ascii_case(path.relative())),
                    Err(_) => false,
                };
                Completed::Status(status, i32::from(present))
            }
            0x1ab | 0x1ac => fail(pair(fs, file, (op == 0x1ac).then_some(other))),
            0x1ae => {
                // Native opens/truncates STH before attempting the codec.
                if fs.write_atomic(&path, &[]).is_err() {
                    return Ok(fail(1));
                }
                let Some(img) = image else { return Ok(fail(2)) };
                let Ok(bmp) = thumbnail(&img, &dir.save_header) else {
                    return Ok(fail(2));
                };
                fail(if fs.write_atomic(&path, &bmp).is_ok() {
                    0
                } else {
                    2
                })
            }
            0x1af => {
                let Ok(data) = bytes(fs, &path) else {
                    return Ok(fail(1));
                };
                ensure!((0..4096).contains(&other), "invalid AGE thumbnail target");
                match decode_thumbnail(&data) {
                    Ok(img) => Completed::Thumbnail(status, other as u32, img),
                    // SYS3 3.30D 41a8e1 skips the error assignment on a
                    // non-picture. It does not install replacement pixels.
                    Err(_) if dir.save_header.starts_with(b"S3IC") => Completed::Status(status, 0),
                    Err(_) => fail(2),
                }
            }
            _ => bail!("invalid AGE storage operation {op:#x}"),
        })
    }
}
