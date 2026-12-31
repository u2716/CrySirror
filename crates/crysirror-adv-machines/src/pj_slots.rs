// SPDX-License-Identifier: MPL-2.0
//! PJADV 0103. The host save namespace holds adapter records, never retail
//! .sav files. The independent THUM surfaces use the existing pj_thumb codec.
use super::*;
use crysirror_core::Error;
#[path = "pj_system.rs"]
mod system;
pub(crate) use system::Flush;

const LIMIT: u64 = 128 << 20;
const RET: u32 = 0x40000000;
const PREFIX: &str = "pj-v1-";

// 469530 maps any unsigned value above 999 to qsave, outside save???.sav.
fn path(id: i32) -> Result<VfsPath> {
    let name = if (0..1000).contains(&id) {
        format!("{PREFIX}{id:03}.json")
    } else {
        format!("{PREFIX}quick.json")
    };
    Ok(VfsPath::new(Mount::Save, &name)?)
}

fn read(fs: &dyn ClientStorage, key: &VfsPath) -> Result<Option<Vec<u8>>> {
    let data = match fs.open_read(key) {
        Ok(src) => read_all(src.as_ref(), LIMIT)?,
        Err(Error::Unsupported(_)) => match fs.read(key) {
            Ok(data) => data,
            Err(Error::NotFound) => return Ok(None),
            Err(e) => return Err(e.into()),
        },
        Err(Error::NotFound) => return Ok(None),
        Err(e) => return Err(e.into()),
    };
    ensure!(data.len() as u64 <= LIMIT, "oversized PJ record");
    Ok(Some(data))
}

fn modified(fs: &dyn ClientStorage, key: &VfsPath) -> Result<Option<i64>> {
    match fs.metadata(Mount::Save, key.relative()) {
        Ok(m) => Ok(m.filter(|v| !v.is_directory).and_then(|v| v.modified_ms)),
        Err(Error::NotFound) => Ok(None),
        Err(e) => Err(e.into()),
    }
}

// 4697d0 searches the whole numbered bank. 469a10 compares FILETIME
// strictly and uses an inclusive lower bound and exclusive upper bound.
fn latest(fs: &dyn ClientStorage, lo: i32, hi: i32) -> Result<i32> {
    let mut best = None;
    for name in fs.list(Mount::Save, "")? {
        let Some(number) = name
            .strip_prefix(PREFIX)
            .and_then(|n| n.strip_suffix(".json"))
        else {
            continue;
        };
        if number.len() != 3 || !number.bytes().all(|b| b.is_ascii_digit()) {
            continue;
        }
        let id: i32 = number.parse()?;
        if (lo..hi).contains(&id)
            && let Some(t) = modified(fs, &path(id)?)?
            && best.is_none_or(|(prev, _)| t > prev)
        {
            best = Some((t, id));
        }
    }
    Ok(best.map_or(-1, |(_, id)| id))
}

// The slot list only needs two fields. Skip the serialized picture and
// audio state instead of allocating every checkpoint once per menu column.
#[derive(Deserialize)]
struct Caption {
    chapter: String,
    controls: SceneFields,
}

#[derive(Deserialize)]
struct SceneFields {
    scene: [i32; 7],
}

fn local_stamp(fs: &dyn ClientStorage, id: i32) -> Result<Option<[i32; 6]>> {
    Ok(modified(fs, &path(id)?)?
        .and_then(chrono::DateTime::from_timestamp_millis)
        .map(|t| calendar(t.with_timezone(&chrono::Local).naive_local())))
}

// 040917 4373a0/4374d0 use double-byte digits even when the text handle
// also supports ASCII. Never translate digits inside a chapter title.
fn wide(text: String) -> String {
    text.chars()
        .map(|ch| match ch {
            '0'..='9' | '-' => char::from_u32(ch as u32 + 0xfee0).unwrap(),
            _ => ch,
        })
        .collect()
}

// 4068b8 uses variable-width numbers from the saved scene, not the
// calendar of the file's write time. Cases 0 and 1 fall through.
fn scene_date([y, m, d, ..]: [i32; 7], mode: i32) -> String {
    wide(match mode {
        0 => format!("{y}年{m}月{d}日"),
        1 => format!("{m}月{d}日"),
        2 => format!("{d}日"),
        3 => format!("{d}日目"),
        10 => format!("{y}／{m}／{d}"),
        11 => format!("{m}／{d}"),
        12 => d.to_string(),
        _ => String::new(),
    })
}

// 406e19. Later builds explicitly take the remainder for the two-digit
// year (110331 408579/40862c). Do not emulate an out-of-table digit.
fn file_date([y, m, d, ..]: [i32; 6], mode: i32) -> String {
    wide(match mode {
        0 => format!("{y:04}年{m:02}月{d:02}日"),
        1 => format!("{:02}年{m:02}月{d:02}日", y % 100),
        2 => format!("{m:02}月{d:02}日"),
        10 => format!("{y:04}／{m:02}／{d:02}"),
        11 => format!("{:02}／{m:02}／{d:02}", y % 100),
        12 => format!("{m:02}／{d:02}"),
        _ => String::new(),
    })
}

// 406a76 (file) and 4070b5 (scenario) have different switch tables.
// The latter also accepts hour-only, designator-only and time-of-day.
fn clock_text([h, m, s]: [i32; 3], mode: i32, scenario: bool) -> String {
    if scenario && mode == 40 {
        // 4074a3, table 40bacc. The third scene time field doubles
        // as a period enum. 6..9, like other unhandled cases, draw nothing.
        return match s {
            0 => "早朝",
            1 => "朝",
            2 => "昼",
            3 => "夕方",
            4 => "夜",
            5 => "深夜",
            10 => "午前",
            11 => "午後",
            _ => "",
        }
        .into();
    }
    if !(0..=33).contains(&mode) || mode % 10 > if scenario { 3 } else { 1 } {
        return String::new();
    }
    // The switches have holes at 3 and 23. 13 and 33 are prefix-only.
    let pm = h >= 12;
    let prefix = match mode / 10 {
        1 => {
            if pm {
                "午後"
            } else {
                "午前"
            }
        }
        3 => {
            if pm {
                "ＰＭ"
            } else {
                "ＡＭ"
            }
        }
        _ => "",
    };
    if mode % 10 == 3 {
        return prefix.into();
    }
    // 406b24 and 40718f subtract 12, including noon (00).
    let hour = if pm && !prefix.is_empty() {
        h.wrapping_sub(12)
    } else {
        h
    };
    let suffix = mode < 20;
    wide(match (suffix, mode % 10) {
        (true, 0) => format!("{prefix}{hour:02}時{m:02}分{s:02}秒"),
        (true, 1) => format!("{prefix}{hour:02}時{m:02}分"),
        (true, 2) => format!("{prefix}{hour:02}時"),
        (false, 0) => format!("{prefix}{hour:02}：{m:02}：{s:02}"),
        (false, 1) => format!("{prefix}{hour:02}：{m:02}"),
        (false, 2) => format!("{prefix}{hour:02}"),
        _ => String::new(),
    })
}

fn caption(fs: &dyn ClientStorage, id: i32, op: u32, mode: i32) -> Result<String> {
    if matches!(op, 0x01030706 | 0x01030806) {
        let Some(stamp) = local_stamp(fs, id)? else {
            return Ok(String::new());
        };
        return Ok(if op == 0x01030706 {
            file_date(stamp, mode)
        } else {
            clock_text([stamp[3], stamp[4], stamp[5]], mode, false)
        });
    }
    let Some(data) = read(fs, &path(id)?)? else {
        return Ok(String::new());
    };
    let record: Caption = serde_json::from_slice(&data)?;
    let v = record.controls.scene;
    Ok(match op {
        0x01030505 => record.chapter,
        0x01030606 => scene_date(v, mode),
        // 4075ec and 4075ff contain identical targets. Out-of-range
        // weekday values still reach the common suffix at 4076a4.
        0x01030b06 if matches!(mode, 0 | 1) => {
            let day = ["日", "月", "火", "水", "木", "金", "土"]
                .get(v[3] as usize)
                .copied()
                .unwrap_or("");
            format!("{day}曜")
        }
        0x01030b06 => String::new(),
        0x01030c06 => clock_text([v[4], v[5], v[6]], mode, true),
        _ => bail!("unknown PJ slot caption {op:#x}"),
    })
}

pub(crate) enum Request {
    Rewind(Box<Checkpoint>, u32),
    ReadSystem,
    WriteSystem(Box<system::Record>),
    Write(i32, Box<Checkpoint>),
    Load(i32, u32),
    Exists(i32),
    Latest(i32, i32),
    Copy(i32, i32),
    Remove(VfsPath),
    Field(i32, usize),
    Date(i32, usize),
    Preview(i32, [i32; 6]),
    Caption {
        id: i32,
        handle: i32,
        op: u32,
        mode: i32,
    },
    Bank(i32),
    Thumb(i32, i32, i32, i32),
}

pub(crate) enum Completed {
    System(Box<system::Record>),
    NoChange,
    Result(i32),
    Restore(Box<Checkpoint>, u32),
    Text(i32, [i32; 6]),
    Label(i32, String),
    Cells(std::collections::BTreeMap<u32, i32>),
    Surface(i32, crate::agf::Bitmap, i32, i32),
}

fn load(fs: &dyn ClientStorage, id: i32) -> Result<Option<Box<Checkpoint>>> {
    let Some(raw) = read(fs, &path(id)?)? else {
        return Ok(None);
    };
    let record: Box<Checkpoint> = serde_json::from_slice(&raw)?;
    ensure!(
        record.valid()
            && record.controls.valid_choice_scene(&record.visual)
            && (0..=512).contains(&record.font_size)
            && (-512..=512).contains(&record.spacing)
            && record.controls.objects.len() <= 4096
            && record
                .controls
                .objects
                .values()
                .all(|v| VfsPath::new(Mount::Asset, v).is_ok()),
        "invalid PJ slot {id}"
    );
    Ok(Some(record))
}

impl Request {
    // Invoked only on the player's task pool. No paths from the script.
    pub(crate) fn run(self, fs: &dyn ClientStorage) -> Result<Completed> {
        use Completed::*;
        Ok(match self {
            Self::Rewind(record, hook) => Restore(record, hook),
            Self::ReadSystem => system::read_system(fs)?.map_or(NoChange, System),
            Self::WriteSystem(record) => {
                record.write(fs)?;
                NoChange
            }
            Self::Write(id, record) => {
                let data = serde_json::to_vec(&record)?;
                ensure!(data.len() as u64 <= LIMIT, "oversized PJ checkpoint");
                fs.write_atomic(&path(id)?, &data)?;
                NoChange // 40a46e discards the writer's return value
            }
            Self::Load(id, hook) => Restore(load(fs, id)?.context("missing PJ save")?, hook),
            Self::Exists(id) => Result(i32::from(fs.exists(&path(id)?))),
            Self::Latest(lo, hi) => Result(latest(fs, lo, hi)?),
            Self::Copy(src, dst) => {
                let from = path(src)?;
                let to = path(dst)?;
                let copied = from != to
                    && fs.exists(&from)
                    && match fs.copy_file(&from, &to, false) {
                        Ok(()) => true,
                        Err(Error::Unsupported(_)) => {
                            read(fs, &from)?.is_some_and(|v| fs.write_atomic(&to, &v).is_ok())
                        }
                        Err(_) => false,
                    };
                Result(i32::from(copied))
            }
            Self::Remove(key) => Result(i32::from(fs.remove(&key).is_ok())),
            // 40c094 etc. only store the DWORD when the record exists.
            Self::Field(id, i) => load(fs, id)?.map_or(NoChange, |c| Result(c.controls.scene[i])),
            Self::Preview(id, params) => load(fs, id)?.map_or(NoChange, |c| Text(c.label, params)),
            Self::Bank(id) => load(fs, id)?.map_or(NoChange, |c| Cells(c.cells)),
            Self::Thumb(handle, id, x, y) => crate::pj_thumb::load(fs, id, false, [0, 0])?
                .map_or(Result(0), |image| Surface(handle, image, x, y)),
            Self::Date(id, i) => Result(local_stamp(fs, id)?.map_or(0, |t| t[i])),
            Self::Caption {
                id,
                handle,
                op,
                mode,
            } => {
                let text = caption(fs, id, op, mode)?;
                if text.is_empty() {
                    NoChange
                } else {
                    Label(handle, text)
                }
            }
        })
    }
}

impl Script {
    // 402400 searches the original instruction stream in order. The
    // checkpoint number is not a byte offset. Re-enter the marker itself.
    pub(super) fn resume_marker(&self, label: i32) -> Result<u32> {
        for (i, start) in self.starts.iter().enumerate() {
            if !start {
                continue;
            }
            let pos = i * 4;
            let off = match word(&self.code, pos)? {
                0x01030d02 => 4,
                0x80000307 => 16,
                _ => continue,
            };
            if word(&self.code, pos + off)? == label as u32 {
                return Ok(pos as u32);
            }
        }
        bail!("missing PJ resume marker {label}")
    }

    pub(super) fn slot_step(&self, s: &mut State, op: u32, pos: usize) -> Result<Output> {
        let raw = |i: usize| word(&self.code, pos + 4 * i);
        let arg = |i| value(s, raw(i)?);
        let selector = ((op >> 8) & 255) as usize;
        let req = match op {
            0x01001c01..=0x01002201 => {
                s.put(RET, s.pj.scene[selector - 0x1c])?;
                return Ok(Output::Continue);
            }
            0x01031001 => self.write_system(s)?,
            0x01030002 => {
                let mut c = s
                    .pj_checkpoint
                    .clone()
                    .context("PJ save before any checkpoint")?;
                // 46965f/46966b patch play time immediately before writing.
                c.controls.play_time = s.pj.play_time.clone();
                Request::Write(arg(1)?, c)
            }
            0x01030102 => Request::Load(arg(1)?, 0),
            0x01030202 => Request::Exists(arg(1)?),
            0x01030301 => Request::Latest(0, 1000),
            0x01030405 => {
                let slot = arg(1)?;
                ensure!(
                    (1..=65535).contains(&slot),
                    "unsupported thumbnail handle {slot}"
                );
                let x = arg(3)?;
                let y = arg(4)?;
                ensure!(
                    x.unsigned_abs() <= 65536 && y.unsigned_abs() <= 65536,
                    "invalid thumbnail position"
                );
                Request::Thumb(slot, arg(2)?, x, y)
            }
            0x01030505 | 0x01030606 | 0x01030706 | 0x01030806 | 0x01030b06 | 0x01030c06 => {
                let (id, handle, x, y) = (arg(1)?, arg(2)?, arg(3)?, arg(4)?);
                let mode = if op == 0x01030505 { 0 } else { arg(5)? };
                // 040917 4066a0/4066bd: look up and position the cursor
                // before probing the file. A miss neither erases nor prints.
                let Some(b) = s.pj.ui.boxes.get(&handle) else {
                    return Ok(Output::Continue);
                };
                s.pj.ui.formats.entry(handle).or_default().locate(b, x, y);
                Request::Caption {
                    id,
                    handle,
                    op,
                    mode,
                }
            }
            0x01030a02 => Request::Bank(arg(1)?),
            0x01030e08 => Request::Preview(
                arg(1)?,
                [arg(2)?, arg(3)?, arg(4)?, arg(5)?, arg(6)?, arg(7)?],
            ),
            0x01030f03 => Request::Load(arg(1)?, raw(2)?),
            0x01031303 => Request::Copy(arg(1)?, arg(2)?),
            0x01031402 => Request::Remove(path(arg(1)?)?),
            0x01031503 => Request::Latest(arg(1)?, arg(2)?),
            0x01031702 => Request::Remove(crate::pj_thumb::path(arg(1)?)?),
            0x01032002..=0x01032602 => Request::Field(arg(1)?, selector - 0x20),
            0x01033002..=0x01033202 => Request::Date(arg(1)?, selector - 0x30),
            0x01033402..=0x01033602 => Request::Date(arg(1)?, selector - 0x31),
            _ => bail!("unknown slot opcode {op:#x}"),
        };
        Ok(Output::PjSlot(req))
    }
}

impl Completed {
    pub(crate) fn apply(self, p: &Script, s: &mut State) -> Result<bool> {
        match self {
            Self::System(record) => record.apply(p, s)?,
            Self::NoChange => (),
            Self::Result(n) => s.put(RET, n)?,
            Self::Label(handle, text) => {
                if let Some(b) = s.pj.ui.boxes.get(&handle) {
                    s.pj.ui.formats.entry(handle).or_default().write(b, &text);
                    s.scene.dirty = true;
                }
            }
            Self::Text(label, args) => {
                let at = p.resume_marker(label)? as usize;
                if word(&p.code, at)? == 0x80000307 {
                    for (i, xyz) in args.chunks_exact(3).enumerate() {
                        let id = xyz[0];
                        let offset = word(&p.code, at + 8 + 4 * i)?;
                        if offset != 0
                            && let Some(b) = s.pj.ui.boxes.get(&id)
                        {
                            let text = p.text(offset)?;
                            let format = s.pj.ui.formats.entry(id).or_default();
                            format.locate(b, xyz[1], xyz[2]);
                            format.write(b, &text);
                            s.scene.dirty = true;
                        }
                    }
                }
            }
            // 40b2ff -> 469e48 copies only the 0x1f40-byte bank.
            Self::Cells(cells) => {
                let local = 0x10000000..0x10000000 + 2000;
                let mut ints = s.ints.clone();
                ints.retain(|k, _| !local.contains(k));
                ints.extend(cells.into_iter().filter(|(k, _)| local.contains(k)));
                ensure!(ints.len() <= 262144, "PJ slot variable budget");
                s.ints = ints;
            }
            // 40a668 loads THUM, 40a6a3 sets x and y on success.
            Self::Surface(slot, image, x, y) => {
                let size = image.size.map(|n| n as i32);
                s.pj.thumbnails.set(slot, image)?;
                s.pj.planes.forget(slot);
                s.scene.remove(slot);
                s.scene.set_sprite(slot, x, y);
                s.scene.sprites.get_mut(&slot).unwrap().size = Some(size);
                s.put(RET, slot)?;
            }
            Self::Restore(c, hook) => {
                let marker = p.resume_marker(c.label)?;
                let mut stack = c.returns.clone();
                for &ret in &stack {
                    if ret as usize != p.code.len() {
                        p.target(ret)?;
                    }
                }
                let pc = if hook != 0 && stack.len() < 255 {
                    stack.push(marker);
                    p.target(hook)?
                } else {
                    marker
                };
                // Keep the system cells and out-of-range cells untouched.
                let transient = if p.voice_capacity == 64 { 2000 } else { 256 };
                let mut ints = s.ints.clone();
                ints.retain(|&k, _| {
                    !((0x10000000..0x10000000 + 2000).contains(&k)
                        || (0x30000000..0x30000000 + transient).contains(&k)
                        || k == RET)
                });
                ints.extend(c.cells.iter().map(|(&k, &v)| (k, v)));
                ensure!(ints.len() <= 262144, "PJ restore variable budget");
                let mut controls = c.controls.clone();
                system::keep_preferences(p, &s.pj, &mut controls);
                controls.read_choices = std::mem::take(&mut s.pj.read_choices);
                controls.read_lines = std::mem::take(&mut s.pj.read_lines);
                controls.read_files = std::mem::take(&mut s.pj.read_files);
                s.ints = ints;
                s.returns = stack;
                s.pc = pc;
                s.pj = controls;
                s.chapter = c.chapter.clone();
                s.color = c.color;
                s.size = c.font_size;
                s.spacing = c.spacing;
                s.scene = c.visual.clone();
                s.scene.dirty = true;
                s.menu = Default::default();
                s.halted = false;
                s.pj_checkpoint = Some(c);
                return Ok(true);
            }
        }
        Ok(false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crysirror_core::{Result as IoResult, service::StorageMetadata};
    use std::{collections::BTreeMap, sync::Mutex};

    #[derive(Default)]
    struct Fs(Mutex<BTreeMap<VfsPath, Vec<u8>>>);
    impl ClientStorage for Fs {
        fn read(&self, p: &VfsPath) -> IoResult<Vec<u8>> {
            assert_eq!(p.mount(), Mount::Save);
            self.0
                .lock()
                .unwrap()
                .get(p)
                .cloned()
                .ok_or(Error::NotFound)
        }
        fn write_atomic(&self, p: &VfsPath, data: &[u8]) -> IoResult<()> {
            assert_eq!(p.mount(), Mount::Save);
            self.0.lock().unwrap().insert(p.clone(), data.to_owned());
            Ok(())
        }
        fn remove(&self, p: &VfsPath) -> IoResult<()> {
            assert_eq!(p.mount(), Mount::Save);
            self.0.lock().unwrap().remove(p).ok_or(Error::NotFound)?;
            Ok(())
        }
        fn list(&self, m: Mount, dir: &str) -> IoResult<Vec<String>> {
            assert_eq!(m, Mount::Save);
            assert_eq!(dir, "");
            Ok(self
                .0
                .lock()
                .unwrap()
                .keys()
                .map(|p| p.relative().to_owned())
                .collect())
        }
        fn metadata(&self, m: Mount, name: &str) -> IoResult<Option<StorageMetadata>> {
            assert_eq!(m, Mount::Save);
            Ok(self
                .0
                .lock()
                .unwrap()
                .contains_key(&VfsPath::new(m, name)?)
                .then_some(StorageMetadata {
                    created_ms: None,
                    accessed_ms: None,
                    size: None,
                    is_directory: false,
                    modified_ms: Some(if name.ends_with("001.json") {
                        1_700_000_000_000
                    } else {
                        1_600_000_000_000
                    }),
                }))
        }
    }
    fn script(ops: &[u32]) -> (Script, State) {
        let mut code = PJ_HEADER.to_vec();
        code.resize(32, 0);
        code.extend(ops.iter().flat_map(|n| n.to_le_bytes()));
        (
            Script::new(code, b"PJADV_TF0001\0\0\0\0Ann\0Hello\0".to_vec(), vec![]).unwrap(),
            State {
                pc: 32,
                ..Default::default()
            },
        )
    }
    fn complete(p: &Script, s: &mut State, fs: &Fs) -> Result<bool> {
        let Output::PjSlot(req) = p.step(s)? else {
            bail!("expected slot request")
        };
        req.run(fs)?.apply(p, s)
    }
    #[test]
    fn pj_slots_resume_by_marker_after_fresh_vm_and_optional_hook() {
        let (p, mut s) = script(&[
            0x01030d02, 789, 0x01030002, 2, 0x01030102, 2, 0x01030f03, 2, 68, 0x01000401,
        ]);
        let fs = Fs::default();
        s.scene.message = "chapter".into();
        s.put(0x10000001, 7).unwrap();
        s.put(0x20000002, 4).unwrap();
        s.put(RET, 9).unwrap();
        p.step(&mut s).unwrap();
        s.scene.message.clear();
        s.put(0x10000001, 44).unwrap();
        s.pj.play_time.tick(1500);
        let Output::PjSlot(req) = p.step(&mut s).unwrap() else {
            panic!()
        };
        assert!(fs.0.lock().unwrap().is_empty());
        req.run(&fs).unwrap().apply(&p, &mut s).unwrap();
        assert_eq!(s.ints[&RET], 9);
        for (start, want, returns) in [(48, 32, vec![]), (56, 68, vec![32])] {
            let mut dst = State {
                pc: start,
                ..Default::default()
            };
            dst.put(0x10000005, 4).unwrap();
            dst.put(0x20000002, 88).unwrap();
            dst.pj.read_lines.insert(99);
            assert!(complete(&p, &mut dst, &fs).unwrap());
            assert_eq!(dst.pc, want);
            assert_eq!(dst.returns, returns);
            assert_eq!(dst.scene.message, "chapter");
            assert_eq!(dst.ints[&0x10000001], 7);
            assert!(!dst.ints.contains_key(&0x10000005));
            assert_eq!(dst.ints[&0x20000002], 88);
            assert!(dst.pj.read_lines.contains(&99));
            assert_eq!(dst.pj.play_time.ms, 1500);
        }
    }
    #[test]
    fn pj_slots_seven_saved_fields_are_independent_of_live_scene_and_missing_preserves_result() {
        let mut ops = vec![
            0x01000e04, 31, 32, 33, 0x01001502, 34, 0x01001604, 35, 36, 37, 0x01030d02, 1,
            0x01030002, 3,
        ];
        for i in 0..7 {
            ops.extend([0x01032002 + 256 * i, 3]);
        }
        ops.extend([0x01032002, 5]);
        let (p, mut s) = script(&ops);
        let fs = Fs::default();
        for _ in 0..4 {
            p.step(&mut s).unwrap();
        }
        complete(&p, &mut s, &fs).unwrap();
        s.pj.scene = [0; 7];
        for expected in [31, 32, 33, 34, 35, 36, 37, 37] {
            complete(&p, &mut s, &fs).unwrap();
            assert_eq!(s.ints[&RET], expected);
        }
    }
    #[test]
    fn pj_slots_timestamp_range_and_quick_fallback() {
        let mut ops = vec![0x01030301, 0x01031503, 2, 4, 0x01031503, 0, 1];
        for op in [
            0x01033002, 0x01033102, 0x01033202, 0x01033402, 0x01033502, 0x01033602,
        ] {
            ops.extend([op, 1]);
        }
        ops.extend([0x01033002, 4]);
        let (p, mut s) = script(&ops);
        let fs = Fs::default();
        assert_eq!(path(-1).unwrap(), path(1000).unwrap());
        assert_ne!(path(999).unwrap(), path(1000).unwrap());
        for id in [1, 3, -1] {
            fs.write_atomic(&path(id).unwrap(), b"x").unwrap();
        }
        let stamp = chrono::DateTime::from_timestamp_millis(1_700_000_000_000).unwrap();
        let date = calendar(stamp.with_timezone(&chrono::Local).naive_local());
        for n in [1, 3, -1].into_iter().chain(date).chain([0]) {
            complete(&p, &mut s, &fs).unwrap();
            assert_eq!(s.ints[&RET], n);
        }
    }
    #[test]
    fn pj_slots_copy_delete_and_thum_delete_are_separate() {
        let (p, mut s) = script(&[
            0x01031303, 1, 2, 0x01030202, 2, 0x01031402, 2, 0x01030202, 2, 0x01031702, 2,
            0x01031702, 2,
        ]);
        let fs = Fs::default();
        let thumb = crate::pj_thumb::path(2).unwrap();
        fs.write_atomic(&path(1).unwrap(), b"record").unwrap();
        fs.write_atomic(&thumb, b"thumb").unwrap();
        for (i, n) in [1, 1, 1, 0, 1, 0].into_iter().enumerate() {
            complete(&p, &mut s, &fs).unwrap();
            assert_eq!(s.ints[&RET], n);
            if i == 0 {
                assert_eq!(fs.read(&path(2).unwrap()).unwrap(), b"record");
            }
            assert_eq!(fs.exists(&thumb), i < 4);
            assert!(fs.exists(&path(1).unwrap()));
        }
    }
    #[test]
    fn pj_slots_dialogue_preview_uses_saved_marker_not_current_text() {
        let (p, mut s) = script(&[
            0x80000307, 0, 16, 20, 901, 0, 0, 0x01030002, 9, 0x01030e08, 9, 1, 0, 0, 2, 0, 0,
        ]);
        let fs = Fs::default();
        p.step(&mut s).unwrap();
        assert_eq!(s.pj_checkpoint.as_ref().unwrap().label, 901);
        complete(&p, &mut s, &fs).unwrap();
        s.scene.message = "other".into();
        for i in [1, 2] {
            s.pj.ui
                .boxes
                .insert(i, [0, 0, 180, 25, 20, 20, 22, 0xffffff, 0]);
        }
        complete(&p, &mut s, &fs).unwrap();
        let mut layers = s.scene.layers([800, 600]);
        s.pj.decorate(&s.scene, &mut layers);
        for (id, ch) in [(150001, "A"), (150002, "H")] {
            assert_eq!(layers[&id]["paint"]["glyphs"][0]["character"], ch);
        }
        assert_eq!(s.scene.message, "other");
    }
    #[test]
    fn pj_slots_invalid_resume_never_publishes_partial_state() {
        let (p, mut s) = script(&[0x01030d02, 3]);
        let checkpoint = Checkpoint::capture(&s, 4, false);
        s.scene.message = "retain".into();
        s.put(RET, 77).unwrap();
        assert!(
            Completed::Restore(Box::new(checkpoint), 0)
                .apply(&p, &mut s)
                .is_err()
        );
        assert_eq!(s.scene.message, "retain");
        assert_eq!(s.ints[&RET], 77);
    }

    #[test]
    fn pj_slots_bank_only_keeps_system_and_scratch_and_live_scene() {
        let (p, mut s) = script(&[0x01030d02, 7, 0x01030002, 1, 0x01030a02, 1]);
        let fs = Fs::default();
        s.put(0x10000000, 11).unwrap();
        p.step(&mut s).unwrap();
        complete(&p, &mut s, &fs).unwrap();
        for key in [0x10000000, 0x10000001, 0x20000000, 0x30000000, RET] {
            s.put(key, 99).unwrap();
        }
        s.scene.message = "live".into();
        complete(&p, &mut s, &fs).unwrap();
        assert_eq!(s.ints[&0x10000000], 11);
        assert!(!s.ints.contains_key(&0x10000001));
        assert_eq!(s.scene.message, "live");
        for key in [0x20000000, 0x30000000, RET] {
            assert_eq!(s.ints[&key], 99);
        }
    }
    #[test]
    fn pj_slots_positioned_thum_uses_decoded_pixels_and_preserves_layer_on_miss() {
        let (p, mut s) = script(&[0x01030405, 5, 2, 40, 19, 0x01030405, 5, 4, 1, 1]);
        let fs = Fs::default();
        let image = crate::agf::Bitmap {
            size: [1, 1],
            rgba: Arc::from([5, 6, 7, 8]),
        };
        fs.write_atomic(
            &crate::pj_thumb::path(2).unwrap(),
            &crate::pj_thumb::encode(&image).unwrap(),
        )
        .unwrap();
        for handle in [5, 0] {
            complete(&p, &mut s, &fs).unwrap();
            assert_eq!(s.ints[&RET], handle);
            assert_eq!(s.pj.thumbnails.0[&5].rgba, image.rgba);
            assert_eq!(&s.scene.sprites[&5].pose[..2], &[40, 19]);
        }
    }
    #[test]
    fn pj_slots_scene_selectors_read_current_fields() {
        let (p, mut s) = script(&[
            0x01001c01, 0x01001d01, 0x01001e01, 0x01001f01, 0x01002001, 0x01002101, 0x01002201,
        ]);
        s.pj.scene = [2, 3, 5, 7, 11, 13, 17];
        for expected in s.pj.scene {
            p.step(&mut s).unwrap();
            assert_eq!(s.ints[&RET], expected);
        }
    }

    fn rendered(s: &State, id: u32) -> String {
        let mut layers = s.scene.layers([800, 600]);
        s.pj.decorate(&s.scene, &mut layers);
        let Some(l) = layers.get(&(150000 + id)) else {
            return String::new();
        };
        l["paint"]["glyphs"]
            .as_array()
            .unwrap()
            .iter()
            .map(|g| g["character"].as_str().unwrap())
            .collect()
    }
    #[test]
    fn pj_slots_aneimo_six_captions_follow_the_saved_scene_and_file_clock() {
        // SF0001 163d68..163df3: the six different columns share a
        // variable slot number. The first text handle on each page is 101.
        let slot = 0x1000014f;
        let (p, mut s) = script(&[
            0x01030d02, 45, 0x01030002, slot, 0x01030505, slot, 101, 0, 0, 0x01030606, slot, 111,
            0, 0, 1, 0x01030b06, slot, 141, 0, 0, 0, 0x01030c06, slot, 151, 0, 0, 40, 0x01030706,
            slot, 121, 0, 0, 10, 0x01030806, slot, 131, 0, 0, 20,
        ]);
        let fs = Fs::default();
        s.put(slot, 1).unwrap();
        s.put(RET, 55).unwrap();
        s.chapter = "第2章".into();
        s.pj.scene = [1999, 3, 7, 5, 0, 0, 11];
        p.step(&mut s).unwrap();
        complete(&p, &mut s, &fs).unwrap();
        s.chapter.clear();
        s.pj.scene = [0; 7];
        use chrono::{Datelike, Timelike};
        let stamp = chrono::DateTime::from_timestamp_millis(1_700_000_000_000)
            .unwrap()
            .with_timezone(&chrono::Local);
        let date = wide(format!(
            "{:04}／{:02}／{:02}",
            stamp.year(),
            stamp.month(),
            stamp.day()
        ));
        let time = wide(format!(
            "{:02}：{:02}：{:02}",
            stamp.hour(),
            stamp.minute(),
            stamp.second()
        ));
        for (id, expected) in [
            (101, "第2章"),
            (111, "３月７日"),
            (141, "金曜"),
            (151, "午後"),
            (121, date.as_str()),
            (131, time.as_str()),
        ] {
            s.pj.ui
                .boxes
                .insert(id, [0, 0, 400, 32, 16, 16, 16, 0xffffff, 0]);
            s.scene.dirty = false;
            let Output::PjSlot(req) = p.step(&mut s).unwrap() else {
                panic!()
            };
            let done = req.run(&fs).unwrap();
            assert!(rendered(&s, id as u32).is_empty());
            assert!(!done.apply(&p, &mut s).unwrap());
            assert_eq!(rendered(&s, id as u32), expected);
            assert!(s.scene.dirty);
            assert_eq!(s.ints[&RET], 55);
        }
        assert_eq!(s.pj.scene, [0; 7]);
        assert!(s.chapter.is_empty());
        assert_eq!(s.pc as usize, p.code.len());
    }

    #[test]
    fn pj_slots_missing_caption_positions_cursor_without_overwriting_text_or_return() {
        let (p, mut s) = script(&[
            0x0300000b, 2, 0, 0, 220, 32, 16, 16, 16, 0xffffff, 0, 0x03000403, 2, 123, 0x01030505,
            5, 2, 2, 0, 0x03000403, 2, 9, 0x01030606, 5, 200, 0, 0, 1,
        ]);
        let fs = Fs::default();
        p.step(&mut s).unwrap();
        p.step(&mut s).unwrap();
        s.put(RET, 888).unwrap();
        assert_eq!(rendered(&s, 2), "１２３");
        complete(&p, &mut s, &fs).unwrap();
        assert_eq!(rendered(&s, 2), "１２３");
        assert_eq!(s.ints[&RET], 888);
        p.step(&mut s).unwrap();
        assert_eq!(rendered(&s, 2), "１９３");
        assert!(matches!(p.step(&mut s).unwrap(), Output::Continue));
        assert!(!s.pj.ui.formats.contains_key(&200));
    }

    #[test]
    fn pj_slots_clock_selector_tables_keep_file_and_scenario_formats_distinct() {
        let noon = [12, 3, 7];
        for (mode, text) in [
            (0, "１２時０３分０７秒"),
            (1, "１２時０３分"),
            (10, "午後００時０３分０７秒"),
            (11, "午後００時０３分"),
            (20, "１２：０３：０７"),
            (21, "１２：０３"),
            (30, "ＰＭ００：０３：０７"),
            (31, "ＰＭ００：０３"),
        ] {
            for scenario in [false, true] {
                assert_eq!(clock_text(noon, mode, scenario), text);
            }
        }
        for (mode, text) in [
            (2, "１２時"),
            (12, "午後００時"),
            (13, "午後"),
            (22, "１２"),
            (32, "ＰＭ００"),
            (33, "ＰＭ"),
        ] {
            assert_eq!(clock_text(noon, mode, true), text);
            assert_eq!(clock_text(noon, mode, false), "");
        }
        assert_eq!(clock_text([0, 0, 0], 11, false), "午前００時００分");
        assert_eq!(clock_text([11, 59, 59], 31, true), "ＡＭ１１：５９");
        assert_eq!(clock_text([23, 59, 59], 31, true), "ＰＭ１１：５９");
        for (field, text) in [
            (0, "早朝"),
            (1, "朝"),
            (2, "昼"),
            (3, "夕方"),
            (4, "夜"),
            (5, "深夜"),
            (6, ""),
            (9, ""),
            (10, "午前"),
            (11, "午後"),
            (12, ""),
            (-1, ""),
        ] {
            assert_eq!(clock_text([17, 40, field], 40, true), text);
            assert_eq!(clock_text([17, 40, field], 40, false), "");
        }
        for mode in [-1, 3, 4, 9, 14, 23, 34, 41] {
            assert_eq!(clock_text(noon, mode, true), "");
        }
    }
    #[test]
    fn pj_slots_date_and_weekday_selector_edges() {
        let a = [2026, 1, 4, 0, 0, 0, 0];
        for (mode, text) in [
            (0, "２０２６年１月４日"),
            (1, "１月４日"),
            (2, "４日"),
            (3, "４日目"),
            (4, ""),
            (10, "２０２６／１／４"),
            (11, "１／４"),
            (12, "４"),
            (13, ""),
        ] {
            assert_eq!(scene_date(a, mode), text);
        }
        for (mode, text) in [
            (0, "２０２６年０１月０４日"),
            (1, "２６年０１月０４日"),
            (2, "０１月０４日"),
            (3, ""),
            (10, "２０２６／０１／０４"),
            (11, "２６／０１／０４"),
            (12, "０１／０４"),
            (13, ""),
        ] {
            assert_eq!(file_date([2026, 1, 4, 0, 0, 0], mode), text);
        }
        let fs = Fs::default();
        for (day, want) in [
            (-1, "曜"),
            (0, "日曜"),
            (1, "月曜"),
            (2, "火曜"),
            (3, "水曜"),
            (4, "木曜"),
            (5, "金曜"),
            (6, "土曜"),
            (7, "曜"),
        ] {
            let mut s = State::default();
            s.pj.scene[3] = day;
            let c = Checkpoint::capture(&s, 0, false);
            Request::Write(1, Box::new(c)).run(&fs).unwrap();
            for mode in [0, 1] {
                assert_eq!(caption(&fs, 1, 0x01030b06, mode).unwrap(), want);
            }
            assert_eq!(caption(&fs, 1, 0x01030b06, 2).unwrap(), "");
        }
    }

    fn system_script(ops: &[u32]) -> (Script, State) {
        let (mut p, s) = script(ops);
        p.code[12..16].copy_from_slice(&100u32.to_le_bytes());
        p.files = b"PJADV_FL0001".to_vec();
        p.files.extend(1u32.to_le_bytes());
        p.files.extend(b"court");
        p.files.resize(48, 0);
        (p, s)
    }

    #[test]
    fn pj_slots_system_boot_restores_only_globals_and_exposes_them_to_the_script() {
        let (p, mut s) = system_script(&[
            0x00100402, 2450, 0x00101902, 8300, 0x01031001, 0x00200401, 0x00201901, 0x03000802, 57,
            0x04000902, 1,
        ]);
        let fs = Fs::default();
        let mut dst = State {
            pc: 52,
            ..Default::default()
        };
        assert!(
            !Request::ReadSystem
                .run(&fs)
                .unwrap()
                .apply(&p, &mut dst)
                .unwrap()
        );
        for (k, v) in [
            (0x10000001, 95),
            (0x20000000, 83),
            (0x20000000 + 1999, -9),
            (0x20000000 + 2000, 42),
            (0x30000001, 14),
            (RET, 77),
        ] {
            s.put(k, v).unwrap();
        }
        s.pj.read_lines.extend([57, 128]);
        s.pj.read_files.extend([1, 2]);
        s.pj.play_time.tick(854);
        s.pj.options = 0x101;
        s.pj.routing = 0x152;
        s.pj.voice_rules.push(("vio".into(), 733, 1));
        s.pj.current_name = "Ana".into();
        s.scene.message = "transient".into();
        assert!(matches!(p.step(&mut s).unwrap(), Output::PjGain(0)));
        assert!(matches!(p.step(&mut s).unwrap(), Output::PjGain(3)));
        let Output::PjSlot(req) = p.step(&mut s).unwrap() else {
            panic!()
        };
        assert!(fs.0.lock().unwrap().is_empty());
        s.put(0x20000000, 900).unwrap();
        req.run(&fs).unwrap().apply(&p, &mut s).unwrap();
        assert_eq!(s.ints[&RET], 77);
        assert_eq!(fs.list(Mount::Save, "").unwrap(), ["pj-v1-system.json"]);
        assert_eq!(latest(&fs, 0, 1000).unwrap(), -1);
        let read = Request::ReadSystem.run(&fs).unwrap();
        assert!(dst.ints.is_empty());
        assert!(!read.apply(&p, &mut dst).unwrap());
        assert_eq!(dst.pc, 52);
        assert_eq!(
            dst.ints,
            BTreeMap::from([(0x20000000, 83), (0x20000000 + 1999, -9)])
        );
        assert!(dst.scene.message.is_empty());
        assert_eq!(dst.pj.options, 1);
        assert_eq!(dst.pj.routing, 0x152);
        assert_eq!(dst.pj.play_time.ms, 854);
        assert_eq!(dst.pj.current_name, "Ana");
        assert_eq!(dst.pj.voice_rules, s.pj.voice_rules);
        assert_eq!(dst.pj.read_lines.len(), 1);
        assert_eq!(dst.pj.read_files.len(), 1);
        for expected in [2450, 8300, 1, 1] {
            p.step(&mut dst).unwrap();
            assert_eq!(dst.ints[&RET], expected);
        }
    }

    #[test]
    fn pj_slots_system_first_background_and_classic_bank_limit() {
        let (p, mut s) = system_script(&[0x80010102, 1, 0x80010102, 1]);
        let fs = Fs::default();
        s.put(0x20000000 + 999, 2).unwrap();
        s.put(0x20000000 + 1000, 3).unwrap();
        for first in [true, false] {
            assert!(
                matches!(p.step(&mut s).unwrap(),Output::Picture(-1,ref name) if name=="court")
            );
            let req = p.system_flush(&mut s).unwrap();
            assert_eq!(req.is_some(), first);
            if let Some(req) = req {
                req.run(&fs).unwrap();
            }
        }
        let mut dst = State::default();
        Request::ReadSystem
            .run(&fs)
            .unwrap()
            .apply(&p, &mut dst)
            .unwrap();
        assert_eq!(dst.ints, BTreeMap::from([(0x20000000 + 999, 2)]));
        assert!(dst.pj.read_files.contains(&1));
        assert!(p.background_file(&mut dst, 2).is_err());
        assert!(p.system_flush(&mut dst).unwrap().is_none());
    }

    #[test]
    fn pj_slots_system_tenth_distinct_line_and_single_exit_flush() {
        let mut ops = vec![];
        for n in [1, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10] {
            ops.extend([0x80000307, 0, 16, 20, n, 0, 0]);
        }
        let (p, mut s) = system_script(&ops);
        for i in 0..11 {
            p.step(&mut s).unwrap();
            assert_eq!(p.system_flush(&mut s).unwrap().is_some(), i == 10);
        }
        assert!(p.system_flush(&mut s).unwrap().is_none());
        p.step(&mut s).unwrap();
        assert!(s.halted);
        assert!(p.system_flush(&mut s).unwrap().is_some());
        assert!(p.system_flush(&mut s).unwrap().is_none());
    }

    #[test]
    fn pj_slots_system_rejects_foreign_bank_and_ordinary_load_keeps_live_settings() {
        let (p, mut s) = system_script(&[0x01030d02, 77, 0x01030002, 1, 0x01030102, 1, 0x01031001]);
        let fs = Fs::default();
        p.step(&mut s).unwrap();
        complete(&p, &mut s, &fs).unwrap();
        s.pj.levels[2] = Some(1135);
        s.pj.text_speed = 8;
        assert!(complete(&p, &mut s, &fs).unwrap());
        assert_eq!(s.pj.levels[2], Some(1135));
        assert_eq!(s.pj.text_speed, 8);
        s.pc = 56;
        complete(&p, &mut s, &fs).unwrap();
        let key = VfsPath::new(Mount::Save, "pj-v1-system.json").unwrap();
        let mut json: serde_json::Value = serde_json::from_slice(&fs.read(&key).unwrap()).unwrap();
        json["cells"]["268435457"] = 77.into();
        fs.write_atomic(&key, &serde_json::to_vec(&json).unwrap())
            .unwrap();
        assert!(Request::ReadSystem.run(&fs).is_err());
        assert!(fs.exists(&path(1).unwrap()));
    }
}
