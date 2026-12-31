// SPDX-License-Identifier: MPL-2.0
//! SYS4 uses resource table ordinals for script calls and body-relative
//! dword addresses for local calls. They are deliberately separate stacks.
use super::*;
#[path = "age_border.rs"]
pub(crate) mod border;
#[path = "age_composite.rs"]
pub(crate) mod composite;
#[path = "age_cursor.rs"]
pub(crate) mod cursor;
#[path = "age_d2d.rs"]
pub(crate) mod d2d;
#[path = "age_edit.rs"]
pub(crate) mod edit;
#[path = "age_extension.rs"]
mod extension;
#[path = "age_filter.rs"]
pub(crate) mod filter;
#[path = "age_geometry.rs"]
mod geometry;
#[path = "age_history.rs"]
mod history;
#[path = "age_input.rs"]
pub(crate) mod input;
#[path = "age_legacy.rs"]
pub(crate) mod legacy;
#[path = "age_live.rs"]
pub(crate) mod live;
#[path = "age_message.rs"]
mod message;
#[path = "age_music.rs"]
pub(crate) mod music;
#[path = "age_objects.rs"]
pub(crate) mod objects;
#[path = "age_old_ops.rs"]
pub(crate) mod old_ops;
#[path = "age_ops.rs"]
mod ops;
#[path = "age_resize.rs"]
pub(crate) mod resize;
#[path = "age_save.rs"]
pub(crate) mod save;
#[path = "age_screen.rs"]
pub(crate) mod screen;
#[path = "age_text.rs"]
mod text;
#[path = "age_touch.rs"]
mod touch;
#[path = "age_touch_vector.rs"]
mod vector;
#[path = "age_weather.rs"]
pub(crate) mod weather;
#[path = "age_window.rs"]
mod window;
use crate::{
    player::{Output, State},
    scene::{Layout, Run},
};
use anyhow::bail;
use crysirror_resource::io::read_exact_at;
use std::collections::BTreeMap;

#[derive(Default, Serialize, Deserialize)]
pub(crate) struct Frame {
    #[serde(default)]
    slot: Option<u32>,
    module: u32,
    #[serde(default)]
    refs: BTreeMap<u32, (u32, u32)>,
    #[serde(default)]
    callbacks: Callbacks,
    pc: u32,
    returns: Vec<u32>,
    ints: BTreeMap<u32, i32>,
    floats: BTreeMap<u32, u32>,
    strings: BTreeMap<u32, String>,
}
const LOCAL: u32 = 1 << 31;

#[derive(Default, Serialize, Deserialize)]
struct AlternateBanks {
    ints: BTreeMap<u32, i32>,
    floats: BTreeMap<u32, u32>,
    strings: BTreeMap<u32, String>,
}
impl AlternateBanks {
    fn swap(
        &mut self,
        ints: &mut BTreeMap<u32, i32>,
        floats: &mut BTreeMap<u32, u32>,
        strings: &mut BTreeMap<u32, String>,
    ) -> Result<()> {
        fn check<T>(active: &BTreeMap<u32, T>, other: &BTreeMap<u32, T>) -> bool {
            other.range(LOCAL..).next().is_none()
                && active.range(LOCAL..).count() + other.len() <= 262144
        }
        ensure!(
            check(ints, &self.ints) && check(floats, &self.floats) && check(strings, &self.strings),
            "invalid alternate script banks"
        );
        fn switch<T>(active: &mut BTreeMap<u32, T>, other: &mut BTreeMap<u32, T>) {
            let mut locals = active.split_off(&LOCAL);
            std::mem::swap(active, other);
            active.append(&mut locals);
        }
        switch(ints, &mut self.ints);
        switch(floats, &mut self.floats);
        switch(strings, &mut self.strings);
        Ok(())
    }
}
impl Frame {
    fn take(s: &mut State) -> Self {
        Self {
            module: s.module,
            slot: s.age.slot.take(),
            refs: std::mem::take(&mut s.age.refs),
            callbacks: std::mem::take(&mut s.age.callbacks),
            pc: s.pc,
            returns: std::mem::take(&mut s.returns),
            ints: s.ints.split_off(&LOCAL),
            floats: s.floats.split_off(&LOCAL),
            strings: s.strings.split_off(&LOCAL),
        }
    }
    fn restore(self, s: &mut State) {
        s.module = self.module;
        s.age.slot = self.slot;
        s.age.refs = self.refs;
        s.age.callbacks = self.callbacks;
        s.pc = self.pc;
        s.returns = self.returns;
        s.ints.extend(self.ints);
        s.floats.extend(self.floats);
        s.strings.extend(self.strings);
    }
}

// Read and expand the directory once per player. Store only its plain records;
// each module still opens a bounded slice on the storage worker.
pub(crate) struct Catalog {
    pub(crate) save_header: Vec<u8>,
    opened: std::sync::Mutex<std::collections::BTreeSet<u32>>,
    appends: BTreeMap<u32, Catalog>,
    bytes: Vec<u8>,
    archives: usize,
    count: u32,
    records: usize,
}
impl Catalog {
    pub fn parse(data: &[u8]) -> Result<Self> {
        Self::directory(data, 0x12c)
    }
    pub fn mount(fs: &dyn ClientStorage, data: &[u8]) -> Result<Self> {
        let mut root = Self::parse(data)?;
        let magic = if data.starts_with(b"S3IC") {
            b"S3AC"
        } else {
            b"S4AC"
        };
        let mut total = root.bytes.len() as u64;
        for file in fs.list(Mount::Asset, "")? {
            if !file.to_ascii_lowercase().ends_with(".aai") {
                continue;
            }
            let bytes = read(fs, &file)?;
            if !bytes.starts_with(magic) {
                continue;
            }
            let selector = word(&bytes, 0x108)?;
            ensure!(
                (1..=127).contains(&selector),
                "invalid append selector {selector}"
            );
            total += word(&bytes, 0x10c)? as u64;
            ensure!(total <= MAX_FILE * 2, "append catalog budget");
            let append = Self::directory(&bytes, 0x10c)?;
            ensure!(
                root.appends.insert(selector, append).is_none(),
                "duplicate append selector {selector}"
            );
        }
        Ok(root)
    }
    pub fn autorun(&self) -> impl Iterator<Item = u32> + '_ {
        self.appends.keys().map(|k| k << 24)
    }
    fn directory(data: &[u8], header: usize) -> Result<Self> {
        let expanded = word(data, header)? as usize;
        let packed = word(data, header + 8)? as usize;
        let input = data[header + 12..]
            .get(..packed)
            .context("short S4IC directory")?;
        ensure!(
            expanded > 0 && expanded <= MAX_FILE as usize && expanded <= packed * 9,
            "S4IC expanded size"
        );
        let bytes = crysirror_resource::lzss::decompress_exact_12_4(input, expanded)?;
        let archives = word(&bytes, 0)? as usize;
        ensure!((1..=65536).contains(&archives), "S4IC archive count");
        let p = 4 + archives * 256;
        let count = word(&bytes, p)?;
        ensure!(
            count > 0 && count as usize <= (bytes.len() - p - 4) / 80,
            "invalid S4IC directory size"
        );
        Ok(Self {
            bytes,
            appends: BTreeMap::new(),
            save_header: data[..header].to_vec(),
            opened: Default::default(),
            archives,
            count,
            records: p + 4,
        })
    }
    pub(crate) fn setting(&self, key: &str) -> Result<Option<&[u8]>> {
        Ok(self
            .settings()?
            .find_map(|(k, v)| k.eq_ignore_ascii_case(key.as_bytes()).then_some(v)))
    }
    fn game_version(&self) -> Result<String> {
        // No host registry is exposed. A configured installer lookup uses
        // the player's missing DisplayVersion path.
        if self.setting("VERREGPOS")?.is_some_and(|s| !s.is_empty()) {
            return Ok("1.00.0000".into());
        }
        Ok(encoding_rs::SHIFT_JIS
            .decode(self.setting("GAMEVERSION")?.unwrap_or_default())
            .0
            .into_owned())
    }
    /// The optional private-use face is an ordinary catalog asset. Only
    /// look at the name field, not incidental strings in the INI trailer.
    pub fn extended_face(&self, fs: &dyn ClientStorage) -> Result<Option<Arc<[u8]>>> {
        let Some(id) = self.bytes[self.records..]
            .chunks_exact(80)
            .take(self.count as usize)
            .position(|record| {
                record[..64]
                    .split(|&b| b == 0)
                    .next()
                    .unwrap()
                    .eq_ignore_ascii_case(b"AGE-EXTEND.TTF")
            })
        else {
            return Ok(None);
        };
        let file = self.open_member(fs, id as u32)?;
        Ok(Some(
            crysirror_resource::io::read_all(&*file, 16 << 20)?.into(),
        ))
    }
    pub fn member_name(&self, module: u32) -> Result<String> {
        if module >> 24 != 0 {
            return self
                .appends
                .get(&(module >> 24))
                .context("missing AGE append")?
                .member_name(module & 0xffffff);
        }
        ensure!(module < self.count, "invalid AGE resource {module}");
        let pos = self.records + module as usize * 80;
        sjis(&self.bytes[pos..pos + 64])
    }
    fn locate(&self, module: u32) -> Result<(String, u32, u32)> {
        if module >> 24 != 0 {
            return self
                .appends
                .get(&(module >> 24))
                .context("missing AGE append")?
                .locate(module & 0xffffff);
        }
        ensure!(module < self.count, "invalid S4IC script id {module}");
        let bytes = self.bytes.as_slice();
        let pos = self.records + module as usize * 80;
        let name = sjis(&bytes[pos..pos + 64])?;
        ensure!(
            !name.is_empty() && name != "@",
            "empty S4IC resource {module}"
        );
        let archive = word(&bytes, pos + 64)? as usize;
        let offset = word(&bytes, pos + 72)?;
        if offset == u32::MAX {
            return Ok((name, 0, 0));
        }
        ensure!(archive < self.archives, "invalid S4IC archive number");
        let a = 4 + archive * 256;
        let size = word(&bytes, pos + 76)?;
        ensure!(size > 0, "invalid SYS4 script size");
        Ok((sjis(&bytes[a..a + 256])?, offset, size))
    }
}
pub(crate) struct Script {
    anti_font: bool,
    d2d_baseline: i32,
    release_live_on_reset: bool,
    limit_touch: bool,
    wheel_actions: [i32; 2],
    hwheel_actions: [i32; 2],
    anti_font_version: u8,
    ruby_shift: u8,
    draw_mode: u8,
    version: String,
    justify: String,
    bytes: Vec<u8>,
    end: u32,
    ints: u32,
    floats: u32,
    strings: u32,
}
#[derive(Clone, Copy)]
struct Arg(u32, u32);

pub fn catalog_canvas(data: &[u8]) -> Result<[u32; 2]> {
    let mut canvas = [word(data, 0x108)?, word(data, 0x10c)?];
    let dir = Catalog::parse(data)?;
    for (i, k) in ["SCREENX", "SCREENY"].iter().enumerate() {
        if let Some(value) = dir.setting(k)? {
            canvas[i] = std::str::from_utf8(value)?.parse()?;
        }
    }
    Ok(canvas)
}
impl Catalog {
    pub fn movie(
        &self,
        fs: &dyn ClientStorage,
        module: u32,
    ) -> Result<Arc<dyn crysirror_core::service::AssetReader>> {
        let reader = self.open_member(fs, module)?;
        let mut prefix = [0; 4];
        read_exact_at(&*reader, 0, &mut prefix)?;
        ensure!(
            matches!(prefix, [0, 0, 1, 0xba | 0xb3]),
            "AGE movie {module}: expected MPEG"
        );
        Ok(reader)
    }
    pub fn read_member(&self, fs: &dyn ClientStorage, module: u32) -> Result<Vec<u8>> {
        let source = self.open_member(fs, module)?;
        crysirror_resource::io::read_all(&*source, MAX_FILE)
    }
    fn open_member(
        &self,
        fs: &dyn ClientStorage,
        module: u32,
    ) -> Result<Arc<dyn crysirror_core::service::AssetReader>> {
        let (name, offset, size) = self.locate(module)?;
        let actual = fs
            .list(Mount::Asset, "")?
            .into_iter()
            .find(|v| v.eq_ignore_ascii_case(&name))
            .with_context(|| format!("missing AGE file {name}"))?;
        let file = fs.open_asset(&VfsPath::new(Mount::Asset, &actual)?)?;
        let reader = if size == 0 {
            file
        } else {
            crysirror_resource::io::subrange(file, offset.into(), size.into())?
        };
        self.opened
            .lock()
            .map_err(|_| anyhow::anyhow!("AGE asset tracker poisoned"))?
            .insert(module);
        Ok(reader)
    }
}
impl Script {
    pub fn load(fs: &dyn ClientStorage, catalog: &Catalog, module: u32) -> Result<Self> {
        let mut script = Self::new(catalog.read_member(fs, module)?)?;
        script.version = catalog.game_version()?;
        script.load_justify(catalog)?;
        let setting = |k| -> Result<u8> {
            Ok(catalog
                .setting(k)?
                .and_then(|v| std::str::from_utf8(v).ok()?.parse().ok())
                .unwrap_or(0))
        };
        script.anti_font = catalog.setting("ENABLEANTIFONT")? != Some(b"0".as_slice());
        for (action, key) in script
            .wheel_actions
            .iter_mut()
            .zip(["WHEELKEYUP", "WHEELKEYDOWN"])
        {
            if let Some(n) = catalog
                .setting(key)?
                .and_then(|v| std::str::from_utf8(v).ok()?.parse().ok())
            {
                *action = n;
            }
        }
        for (action, key) in script
            .hwheel_actions
            .iter_mut()
            .zip(["HWHEELKEYUP", "HWHEELKEYDOWN"])
        {
            if let Some(n) = catalog
                .setting(key)?
                .and_then(|v| std::str::from_utf8(v).ok()?.parse().ok())
            {
                *action = n;
            }
        }
        script.anti_font_version = setting("ANTIFONTVERSION")?;
        script.d2d_baseline = catalog
            .setting("FONTLINESPACE")?
            .or(catalog.setting("FONTLINESPACEPER")?)
            .and_then(|v| std::str::from_utf8(v).ok()?.parse().ok())
            .unwrap_or(0);
        script.release_live_on_reset = script.bytes.starts_with(b"SYS4485")
            && setting("CREATEOBJECT")? & 2 != 0
            && setting("AUTOFREETEX")? & 1 != 0;
        script.limit_touch = setting("LIMITTOUCH")? & 1 != 0;
        script.ruby_shift = setting("RUBYSHIFTMODE")?;
        script.draw_mode = setting("DRAWMODE")?;
        Ok(script)
    }
    pub fn new(mut bytes: Vec<u8>) -> Result<Self> {
        // SYS3087 records only T1 and T2. Extend the directory, leaving
        // every code-relative address and both footer tables unchanged.
        if bytes.starts_with(b"SYS3087") && word(&bytes, 32)? == 20 {
            ensure!(
                bytes.len() >= 52 && bytes.len() % 4 == 0,
                "invalid SYS3087 header"
            );
            let end = u32::try_from((bytes.len() - 52) / 4)?;
            bytes[32..36].copy_from_slice(&28u32.to_le_bytes());
            bytes.splice(
                52..52,
                0u32.to_le_bytes().into_iter().chain(end.to_le_bytes()),
            );
        }
        ensure!(
            (bytes.starts_with(AGE_HEADER) || bytes.starts_with(b"SYS3"))
                && bytes[4..]
                    .get(..3)
                    .is_some_and(|v| v.iter().all(u8::is_ascii_digit))
                && word(&bytes, 32)? == 28
                && bytes.len() >= 60
                && bytes.len() % 4 == 0,
            "invalid SYS4 script"
        );
        let n = (bytes.len() - 60) / 4;
        let end = word(&bytes, 40)?;
        let mut last = 0;
        for i in [36, 44, 52] {
            let count = word(&bytes, i)? as usize;
            let at = word(&bytes, i + 4)? as usize;
            ensure!(
                at >= last && at <= n && count <= n - at,
                "invalid SYS4 table"
            );
            last = at + count;
        }
        ensure!(end > 0, "empty SYS4 script");
        Ok(Self {
            version: String::new(),
            justify: String::new(),
            anti_font: true,
            d2d_baseline: 0,
            release_live_on_reset: false,
            limit_touch: false,
            wheel_actions: [3, 1],
            hwheel_actions: [-1, -1],
            anti_font_version: 0,
            ruby_shift: 0,
            draw_mode: 0,
            ints: word(&bytes, 8)?,
            floats: word(&bytes, 12)?,
            strings: word(&bytes, 16)?,
            bytes,
            end,
        })
    }
    // Fixed table sizes confirmed in 4.24J and 4.33G. Do not infer
    // SYS3 or later revisions' error policy from these two builds.
    pub(crate) fn fixed_sys4_tables(&self) -> bool {
        matches!(&self.bytes[..7], b"SYS4422" | b"SYS4433")
    }
    fn texture_limit(&self) -> u32 {
        if self.fixed_sys4_tables() { 1000 } else { 4096 }
    }
    fn key(&self, Arg(kind, index): Arg, string: bool) -> Result<u32> {
        if let Some(key) = vector::address(kind, index, string)? {
            return Ok(key);
        }
        let base = if string { 5 } else { 3 };
        ensure!(index < LOCAL, "invalid variable index");
        if kind == base {
            return Ok(index);
        }
        ensure!(kind == base + 6, "unsupported SYS4 operand type {kind}");
        ensure!(
            index < (if string { self.strings } else { self.ints }),
            "local {index} outside bank"
        );
        Ok(LOCAL | index)
    }
    fn num(&self, s: &State, a: Arg) -> Result<i32> {
        if a.0 == 0 {
            return Ok(a.1 as i32);
        }
        Ok(*s.ints.get(&self.key(a, false)?).unwrap_or(&0))
    }
    fn float_key(&self, Arg(kind, index): Arg) -> Result<u32> {
        ensure!(index < LOCAL, "invalid float index");
        match kind {
            4 => Ok(index),
            10 if index < self.floats => Ok(LOCAL | index),
            _ => bail!("invalid float operand {kind}:{index}"),
        }
    }
    // Keep the raw bits in snapshots, including infinities and NaNs. Integer
    // inputs remain exact until the operation is rounded to single precision.
    fn float(&self, s: &State, a: Arg) -> Result<f64> {
        Ok(match a.0 {
            1 => f32::from_bits(a.1) as f64,
            4 | 10 => f32::from_bits(*s.floats.get(&self.float_key(a)?).unwrap_or(&0)) as f64,
            _ => self.num(s, a)? as f64,
        })
    }
    fn float_op(&self, s: &mut State, op: u32, a: [Arg; 11]) -> Result<()> {
        let x = self.float(s, a[1])?;
        let y = self.float(s, a[2])?;
        let trunc = |v: f64| {
            if v.trunc() >= i32::MIN as f64 && v.trunc() <= i32::MAX as f64 {
                v.trunc() as i32
            } else {
                i32::MIN
            }
        };
        let val = match op {
            0x2d0 => x + y,
            0x2d1 => x - y,
            0x2d2 => x * y,
            0x2d3 => x / y,
            0x2d5 => x,
            0x2d7 => return s.put(self.key(a[0], false)?, trunc(x)),
            _ => {
                let predicate = match op {
                    0x2df => x == y,
                    0x2e0 => x != y,
                    0x2e1 => x < y,
                    0x2e2 => x <= y,
                    0x2e3 => x > y,
                    0x2e4 => x >= y,
                    _ => unreachable!(),
                };
                return s.put(self.key(a[0], false)?, predicate as i32);
            }
        } as f32;
        if matches!(a[0].0, 3 | 9) {
            return s.put(self.key(a[0], false)?, trunc(val as f64));
        }
        let key = self.float_key(a[0])?;
        ensure!(
            s.floats.len() < 262144 || s.floats.contains_key(&key),
            "float bank capacity"
        );
        s.floats.insert(key, val.to_bits());
        Ok(())
    }
    fn text(&self, s: &State, a: Arg) -> Result<String> {
        if matches!(a.0, 0 | 1 | 3 | 4 | 9 | 10) {
            return self.numeric_text(s, a);
        }
        if a.0 != 2 {
            return Ok(s
                .strings
                .get(&self.key(a, true)?)
                .cloned()
                .unwrap_or_default());
        }
        ensure!(a.1 < self.end, "bad inline string address");
        let b = &self.bytes[60 + a.1 as usize * 4..60 + self.end as usize * 4];
        let n = b
            .iter()
            .take(65537)
            .position(|v| *v == 255)
            .context("unterminated inline string")?;
        sjis(&b[..n].iter().map(|v| !v).collect::<Vec<_>>())
    }
    fn exec_alu(&self, s: &mut State, op: u32, a: [Arg; 11]) -> Result<()> {
        let out = self.key(a[0], false)?;
        let x = self.num(s, a[1])?;
        let y = self.num(s, a[2])?;
        s.put(
            out,
            match op {
                0x50 => x.wrapping_add(y),
                0x51 => x.wrapping_sub(y),
                0x52 => x.wrapping_mul(y),
                0x53 => {
                    if y == 0 {
                        0
                    } else {
                        x.wrapping_div(y)
                    }
                }
                0x54 => {
                    if y == 0 {
                        0
                    } else {
                        x.wrapping_rem(y)
                    }
                }
                0x55 => x,
                0x56 => x & y,
                0x57 => x | y,
                0x58 => x.wrapping_shr(y as u32),
                0x59 => x.wrapping_shl(y as u32),
                0x5a => (x == y) as i32,
                0x5b => (x != y) as i32,
                0x5c => (x < y) as i32,
                0x5d => (x <= y) as i32,
                0x5e => (x > y) as i32,
                0x5f => (x >= y) as i32,
                _ => unreachable!(),
            },
        )
    }
    pub(crate) fn call_hotspot(s: &mut State, dest: u32) -> Result<()> {
        let depth = s.returns.len();
        s.call(dest)?;
        s.age.callbacks.hotspot_depth.get_or_insert(depth);
        Ok(())
    }
    fn instruction_arity(op: u32) -> Result<u32> {
        let argc = match op {
            0x330 => 2,
            0x332 | 0x335 | 0x337 | 0x33b => 4,
            0x334 => 1,
            0x336 | 0x33e | 0x358 | 0x35a => 5,
            0x338 | 0x33a => 6,
            0x339 => 7,
            0x363 | 0x364 => 3,
            0x384 | 0x388 | 0x398 => 3,
            0x386 => 11,
            0x387 => 8,
            0x389 | 0x38f | 0x393 => 6,
            0x390 | 0x399 => 7,
            0x391 => 2,
            0x392 => 1,
            0x396 | 0x39b => 5,
            0x2fc => 5,
            0x2fd => 6,
            0x308 | 0x25b => 1,
            0x30a | 0x353 | 0x35b | 0x35c => 2,
            0x35d | 0x35f | 0x360 => 3,
            0x2b | 0x2e | 0x30 => 5,
            0x2f | 0x31 => 4,
            0x38 => 12,
            0x211 | 0x262 | 0x263 | 0x2cf => 1,
            0xaf | 0xfc => 0,
            0x7d => 2,
            0x87 | 0xad | 0xb3 | 0xd9 | 0x1b3 | 0x1b4 | 0x23c => 0,
            0x2ce | 0x14b | 0x142 | 0x10f | 0x2e5 | 0x12 | 0x7e | 0x86 | 0x106 | 0x10d | 0x1b2
            | 0x2fa | 0x2fb | 0x30c => 1,
            0x361
            | 0x354
            | 0xaa
            | 0xab
            | 0xb2
            | 0xd8
            | 0x10a
            | 0x10e
            | 0x19d..=0x19f
            | 0x1a1
            | 0x1ab
            | 0x144
            | 0x14c
            | 0x1c2
            | 0x1c3
            | 0x95
            | 0x1d7 => 2,
            0x1ac | 0x1ae | 0x1af | 0x1c9 | 0x1d8 => 3,
            0x2ef => 11,
            0x2f0 => 9,
            0x2f1 => 7,
            0x2f2 => 6,
            0x2c9 => 3,
            0xbb..=0xbe | 0x1c0 => 1,
            0x2f9 => 7,
            0xac | 0x1a0 => 9,
            0x85 | 0x7c | 0x199 | 0x1ad | 0xb8 | 0xc1 | 0xff | 0x100 | 0x101 | 0x104 | 1 | 0x6d
            | 0x143 | 0xc | 0x14 | 9 | 0x259 | 0xae | 0x1a8 | 2 | 5 | 0x93 | 0x94 | 0x96 | 0xa1 => {
                0
            }
            7
            | 8
            | 0xf
            | 0x103
            | 0x105
            | 0x108
            | 0xfe
            | 0x1a7
            | 0x2f6
            | 3
            | 4
            | 0x6f
            | 0x71
            | 0x72
            | 0x74..=0x78
            | 0x149
            | 0x197
            | 0x2fe
            | 0x130
            | 0x131
            | 0x1ce
            | 0x1bb
            | 0x141
            | 0x1b5
            | 0x2dc
            | 0xb7
            | 0xb9
            | 0xbf
            | 0xc0
            | 0xc3
            | 0xb5
            | 0xb6
            | 0xba
            | 0x1a9
            | 0x1aa
            | 0x1a2
            | 0x1a3
            | 0x1b1
            | 0x21b
            | 0x248
            | 0x1a5
            | 0x2bd
            | 0x247
            | 0x25a
            | 0x252
            | 0x2db
            | 0x7f
            | 0x8b
            | 0x8c
            | 0x8f
            | 0x91 => 1,
            0x17
            | 0x237
            | 0x23a
            | 0x23e
            | 0x23f
            | 0x245
            | 0x246
            | 0x21..=0x24
            | 0xc2
            | 0xc5..=0xc7
            | 0x1ba
            | 0x216
            | 0x258
            | 0xfb
            | 0xfd
            | 0x109
            | 6
            | 0x16
            | 0xb4
            | 0x2dd
            | 0x2de
            | 0x64
            | 0x6c
            | 0x107
            | 0x10b
            | 0x10c
            | 0x212
            | 0xa
            | 0x1a4
            | 0x55
            | 0x6e
            | 0x1d2
            | 0x92
            | 0xa2
            | 0xa3
            | 0x192
            | 0x2d5
            | 0x2d7 => 2,
            0x25
            | 0x36
            | 0x102
            | 0x20f
            | 0x61
            | 0x62
            | 0x213
            | 0x1f9
            | 0x1c1
            | 0x50..=0x54
            | 0x56..=0x5f
            | 0x79
            | 0x83
            | 0x1d0
            | 0x7a
            | 0xa0
            | 0x198
            | 0x193..=0x196
            | 0x2d0..=0x2d3
            | 0x2df..=0x2e4 => 3,
            0xd | 0x13 | 0x26..=0x28 | 0x2a | 0x236 | 0x1f8 | 0x1d4 | 0x140 => 4,
            0x15 | 0x70 | 0x97 | 0x1d3 | 0x241 => 5,
            0x20 | 0x33 | 0x2f3 | 0x14d | 0xda => 6,
            0x7b | 0x225 => 2,
            0x224 => 0,
            0x90 | 0x20b => 7,
            0x32 | 0x73 | 0x24f | 0x250 => 10,
            0x1e | 0x223 => 8,
            0x11 => 9,
            0xb | 0x35 | 0x37 | 0x2bc => 11,
            0xe | 0x1f | 0x2d | 0x34 | 0x24d | 0x251 => 12,
            _ => ops::argc(op)
                .or_else(|| objects::argc(op))
                .or_else(|| message::argc(op))
                .or_else(|| live::argc(op))
                .with_context(|| format!("unsupported SYS4 opcode {op:#x}"))?,
        };
        Ok(argc)
    }
    pub fn step(&self, s: &mut State) -> Result<Output> {
        if Display::interrupt_before_instruction(s)? {
            return Ok(Output::Switch);
        }
        ensure!(s.pc < self.end, "PC outside SYS4 code");
        s.age.controller.wheel_actions = Some(self.wheel_actions);
        s.age.controller.hwheel_actions = Some(self.hwheel_actions);
        let p = 60 + s.pc as usize * 4;
        let op = word(&self.bytes, p)?;
        let argc = Self::instruction_arity(op)?;
        let at = s.pc;
        let mut raw = [Arg(0, 0); 12];
        let a = &mut raw;
        s.pc += 1 + 2 * argc;
        ensure!(s.pc <= self.end, "truncated SYS4 operands");
        for (i, v) in a.iter_mut().take(argc as usize).enumerate() {
            *v = Arg(
                word(&self.bytes, p + 4 + 8 * i)?,
                word(&self.bytes, p + 8 + 8 * i)?,
            );
        }
        // SYS4485 handlers 45F340/45F640 consume the encoded operands
        // without dereferencing them. SYS4450 evaluates the rotations.
        // SYS4482 458980 also consumes both pan arguments without resolving them.
        if self.bytes.starts_with(b"SYS4485") && matches!(op, 0x348 | 0x34c)
            || self.bytes.starts_with(b"SYS4482") && op == 0x2f8
        {
            return Ok(Output::Continue);
        }
        for (i, arg) in a[..argc as usize].iter_mut().enumerate() {
            if op != 0x1a7 {
                vector::check_operand(*arg)?;
            }
            if matches!(arg.0, 12..=14)
                && !(i == 0 && matches!(op, 0x61..=0x63 | 0x12c | 0x2c9))
                && op != 0x1a7
            {
                let &(kind, index) = s
                    .age
                    .refs
                    .get(&self.pointer(*arg)?)
                    .context("unset local reference")?;
                *arg = Arg(kind, index);
            }
        }
        if matches!(op,0x223..=0x225|0x24d|0x24f..=0x251) {
            return self.composite_op(s, op, &raw[..argc as usize]);
        }
        if matches!(op, 0x341..=0x352) {
            return self.live_step(s, op, &raw[..argc as usize]);
        }
        if matches!(op, 0x384..=0x39b) {
            return self.drawing_op(s, op, raw[..11].try_into().unwrap());
        }
        if matches!(op, 0x2fc | 0x2fd | 0x308 | 0x30a) {
            return self.touch_step(s, op, &raw[..argc as usize]);
        }
        if matches!(op, 0x2d | 0x12) {
            return self.legacy_surface(s, op, &raw[..argc as usize]);
        }
        if matches!(op, 0x2b | 0x2e..=0x31 | 0x38) {
            return self.old_op(s, op, &raw[..argc as usize]);
        }
        let mirror = if argc == 12 { self.num(s, a[11])? } else { 0 };
        let a: [Arg; 11] = raw[..11].try_into().unwrap();
        let num = |i: usize| self.num(s, a[i]);
        let target = |n: i32| -> Result<u32> {
            if n == -1 {
                return Ok(s.pc);
            }
            ensure!((n as u32) < self.end, "invalid jump {n}");
            Ok(n as u32)
        };
        match op {
            0x2ef..=0x2f2 => return geometry::step(self, s, op, a),
            0x2c9 => return self.bind_vector(s, a),
            0x211 => return extension::step(self, s, op, a),
            0x262 | 0x263 | 0x2cf => return self.screen_command(s, op, a[0]),
            0xfc => legacy::reset_key_jumps(s),
            0xbb..=0xbe | 0x1c0 => return self.legacy_op(s, op, a),
            0xb4..=0xba if self.bytes.starts_with(b"SYS3087") => return self.legacy_op(s, op, a),
            0x6d => {
                // Exchange only the global banks. Locals, active references,
                // and the call stack still belong to this script context.
                let alt = &mut s.age.alternate;
                alt.swap(&mut s.ints, &mut s.floats, &mut s.strings)?;
            }
            // The retail handlers advance over editor annotation operands
            // without reading them, including references to unused strings.
            // SYS4 416650 also handles the one-word 0xaf marker.
            0xaf | 0x1a7 | 0x1a8 => {}
            1 => {
                s.halted = true;
                s.pc = at;
            }
            0xda => {
                use chrono::{Datelike, Timelike};
                let now = chrono::Local::now();
                let fields = [
                    now.year(),
                    now.month() as i32,
                    now.day() as i32,
                    now.hour() as i32,
                    now.minute() as i32,
                    now.second() as i32,
                ];
                for (arg, value) in a.into_iter().zip(fields) {
                    s.put(self.key(arg, false)?, value)?;
                }
            }
            0x1c2 | 0x1c3 => return self.text_surface_op(s, op, a),
            0x14b..=0x14d => return self.agerc_op(s, op, a),
            0x144 => return self.edit_dialog(s, a[0], a[1]),
            0x140
            | 0x142
            | 0xaa..=0xae
            | 0xb2
            | 0xb3
            | 0x19d..=0x1a1
            | 0x1ab
            | 0x1ac
            | 0x1ae
            | 0x1af
            | 0x1b2..=0x1b4
            | 0x354
            | 0x361 => {
                return self.save_op(s, op, at, a);
            }
            0x7e | 0x86 | 0x87 | 0x1c9 => return self.cursor_op(s, op, a),
            9 => {
                let messages = s.age.messages.scene_reset();
                let weather = s.age.weather.scene_reset();
                let mut live = std::mem::take(&mut s.age.live);
                live.objects.clear();
                if self.release_live_on_reset {
                    live.release_all();
                }
                let mut drawings = std::mem::take(&mut s.age.d2d);
                drawings.clear();
                let screen_mode = s.age.screen_mode;
                let background = s.age.background;
                let touch = std::mem::take(&mut s.age.touch);
                let agerc = s.age.agerc.scene_reset();
                let cursor = std::mem::take(&mut s.age.cursor);
                let diag = std::mem::take(&mut s.age.saves.diagnostic);
                let read = std::mem::take(&mut s.age.read);
                *s = State {
                    ops: s.ops,
                    lines: s.lines,
                    ..Default::default()
                };
                s.scene.glyph_ms = read.message_speed();
                s.age.read = read;
                s.age.messages = messages;
                s.age.weather = weather;
                s.age.live = live;
                s.age.d2d = drawings;
                s.age.screen_mode = screen_mode;
                s.age.touch = touch;
                s.age.background = background;
                s.age.agerc = agerc;
                s.age.cursor = cursor;
                s.age.cursor.reset();
                s.age.saves.diagnostic = diag;
                s.age.restarted = true;
                s.scene.dirty = true;
                return Ok(Output::Restart);
            }
            0x130 => s.put(self.key(a[0], false)?, i32::from(!s.age.restarted))?,
            0x131 => s.put(
                self.key(a[0], false)?,
                i32::from(s.age.read.window_alpha.unwrap_or(8)),
            )?,
            0x141 => {
                let value = num(0)?;
                if (0..=16).contains(&value) {
                    s.age.read.window_alpha = Some(value as u8);
                } else {
                    eprintln!("AGE GetMesWinA: invalid window alpha {value}");
                }
            }
            0x2bd => s.age.bold = num(0)? != 0,
            0x1a5 => return Ok(Output::Font(0, FontQuery::Select(self.text(s, a[0])?))),
            0x2dc => return Ok(Output::Font(self.key(a[0], false)?, FontQuery::Count)),
            0x2dd => {
                return Ok(Output::Font(
                    self.key(a[0], true)?,
                    FontQuery::Name(num(1)?),
                ));
            }
            0x2de => {
                return Ok(Output::Font(
                    self.key(a[0], false)?,
                    FontQuery::Index(self.text(s, a[1])?),
                ));
            }
            0xc5..=0xc7 | 0x1ba => return self.mixer_op(s, op, a),
            0x330 | 0x332 | 0x334..=0x33b | 0x33e => {
                return self.model_op(s, op, a);
            }
            0x358 | 0x35a | 0x35b | 0x35f | 0x360 | 0x363 | 0x364 => {
                return self.channel_op(s, op, a);
            }
            0xb7..=0xb9 | 0xbf..=0xc3 | 0x35c | 0x35d => return self.music_op(s, op, a),
            0x2ce => return Ok(Output::Windowed(self.key(a[0], false)?)),
            0x1d7 | 0x1d8 => {
                let dest = self.key(a[0], false)?;
                let id = num(1)?;
                let result = if op == 0x1d7 {
                    s.age.lists.reset(id)
                } else {
                    let file = num(2)?;
                    s.age.lists.add(id, file)?
                };
                s.put(dest, result)?;
            }
            0xb4 | 0xb5 | 0xb6 | 0xba => {
                let channel = num(usize::from(op == 0xb4))? as u32;
                // DirectSound exposes thirteen buffers but only ten resource
                // slots. Only dsPlay accepts a buffer outside the SFX table.
                if self.fixed_sys4_tables() {
                    if matches!(op, 0xb4 | 0xb6) {
                        ensure!(
                            channel < 10,
                            "invalid AGE SFX resource channel {}",
                            channel as i32
                        );
                    } else if channel >= 13 {
                        eprintln!("AGE dsPlay: invalid sound channel {}", channel as i32);
                        return Ok(Output::Continue);
                    }
                }
                let count = if self.xaudio_tracks() { 37 } else { 13 };
                ensure!(channel < count, "unsupported AGE sound channel {channel}");
                let channel = self.sample_channel(channel);
                if op == 0xb4 {
                    let resource = num(0)? as u32;
                    s.age.messages.cancel(channel);
                    s.age.sounds.insert(channel, resource);
                } else if op == 0xb6 {
                    s.age.messages.cancel(channel);
                    s.age.sounds.remove(&channel);
                } else {
                    return Ok(Output::StartSfx(channel, op == 0xba));
                }
                return Ok(Output::ResetSfx(channel));
            }
            0x64 | 0x6c => {
                let start = self.key(a[0], false)?;
                let offset = num(1)? as u32;
                let count = if op == 0x64 {
                    ensure!(offset < self.end, "invalid literal array address");
                    let n = word(&self.bytes, 60 + offset as usize * 4)?;
                    if self.fixed_sys4_tables() && (n as i32) <= 0 {
                        return Ok(Output::Continue);
                    }
                    n
                } else {
                    offset
                };
                ensure!(
                    count <= 262144 && (op != 0x64 || count < self.end - offset),
                    "bad literal count"
                );
                if count > 0 {
                    vector::check_range(s, a[0], count)?;
                    self.key(
                        Arg(
                            a[0].0,
                            a[0].1.checked_add(count - 1).context("array overflow")?,
                        ),
                        false,
                    )?;
                }
                if op == 0x6c {
                    // An absent integer already reads as zero. Keep array clears
                    // sparse even when the script resets many disjoint banks.
                    // The validated inclusive end may be u32::MAX for vectors.
                    if count != 0 {
                        let range = start..=start + (count - 1);
                        s.ints.extract_if(range, |_, _| true).for_each(drop);
                    }
                } else {
                    for j in 0..count {
                        let value = word(&self.bytes, 60 + (offset + j + 1) as usize * 4)? as i32;
                        s.put(start + j, value)?;
                    }
                }
            }
            0x143 => return Ok(Output::Autorun),
            0x17 => {
                ensure!(self.bytes.starts_with(b"SYS3"), "legacy flip outside SYS3");
                return Ok(Output::Flip(num(0)? as u32, num(1)? == 1));
            }
            0x26..=0x28 => {
                let legacy = self.bytes.starts_with(b"SYS3");
                let args = [num(0)?, num(1)?, num(2)?, num(3)?];
                let skip = s.age.messages.skipping();
                if !legacy
                    && matches!(op, 0x27 | 0x28)
                    && (0..=4).contains(&args[3])
                    && (skip || args[2] <= 0)
                {
                    return Ok(Output::Fade(screen::Fade::finalize(args[0], 0)?, true));
                }
                if let Some(pattern) = screen::Pattern::new(op, legacy, args, skip) {
                    return Ok(Output::Reveal(pattern));
                }
            }
            0x2a => {
                let [slot, interval, count, kind] = [num(0)?, num(1)?, num(2)?, num(3)?];
                if (0..=2).contains(&kind) {
                    ensure!(
                        (0..1000).contains(&slot) && interval >= 0 && count >= 0,
                        "invalid shake operands"
                    );
                    let mut fade = screen::Fade::new(0x21, slot as u32, 0, 0);
                    fade.set_shake(interval as u32, count as u32, kind as u32);
                    fade.legacy = self.bytes.starts_with(b"SYS3");
                    return Ok(Output::Fade(fade, s.age.messages.skipping()));
                }
            }
            0x32 | 0x33 | 0x37 => {
                let mut args = [0; 11];
                for i in 0..argc as usize {
                    args[i] = num(i)?;
                }
                if op == 0x32 && self.fixed_sys4_tables() {
                    ensure!(
                        (args[0] as u32) < 1000 && (args[1] as u32) < 1000,
                        "invalid scaled copy slots"
                    );
                }
                return Ok(Output::Filter(filter::Filter {
                    op,
                    legacy: self.bytes.starts_with(b"SYS3"),
                    args,
                }));
            }
            0x35 => {
                let mut operands = [0; 11];
                for (i, value) in operands.iter_mut().enumerate() {
                    *value = num(i)?;
                }
                return Ok(Output::Mosaic(operands));
            }
            0x21..=0x25 | 0x36 => {
                let legacy = self.bytes.starts_with(b"SYS3");
                let skip = s.age.messages.skipping();
                if !legacy && skip {
                    let (target, color) = match op {
                        0x21 => (num(0)?, 0),
                        0x22 => (-1, 0),
                        0x23 => {
                            let slot = num(0)?;
                            ensure!(slot >= 0, "invalid white fade-in surface {slot}");
                            (slot, 255)
                        }
                        0x24 => (-1, 255),
                        0x25 | 0x36 => (num(1)?, 0),
                        _ => unreachable!(),
                    };
                    return Ok(Output::Fade(screen::Fade::finalize(target, color)?, true));
                }
                let first = num(0)? as u32;
                let second = if matches!(op, 0x25 | 0x36) {
                    num(1)? as u32
                } else {
                    first
                };
                let time = num(if matches!(op, 0x25 | 0x36) { 2 } else { 1 })?;
                let limit = if legacy { 4096 } else { 1000 };
                ensure!(
                    first < limit
                        && (second < limit || op == 0x36 && second == u32::MAX)
                        && time >= 0,
                    "invalid screen transition"
                );
                let mut fade = screen::Fade::new(op, first, second, time as u32);
                fade.legacy = legacy;
                return Ok(Output::Fade(fade, skip));
            }
            0x1e | 0x1f | 0x34 => {
                ensure!(self.bytes.starts_with(b"SYS3"), "legacy blend outside SYS3");
                let mut b = self.picture_copy(op);
                b.source = num(0)? as u32;
                b.opaque = true;
                if op == 0x1e {
                    b.destination = num(1)? as u32;
                    b.src = [num(2)?, num(3)?, num(4)?, num(5)?];
                    b.dst = b.src;
                    b.blend = Some(crate::agf::Blend::Tint(num(7)? as u32, num(6)?));
                } else {
                    let other = num(1)? as u32;
                    b.destination = num(2)? as u32;
                    b.src = [num(3)?, num(4)?, num(5)?, num(6)?];
                    b.dst = [num(7)?, num(8)?, num(9)?, num(10)?];
                    b.blend = Some(crate::agf::Blend::Pair(other, mirror, op == 0x34));
                }
                ensure!(
                    b.source < 4096 && b.destination < 4096,
                    "invalid blend surface"
                );
                return Ok(Output::Blit(b));
            }
            0xb | 0xc | 0xe | 0x11 => {
                ensure!(
                    self.bytes.starts_with(b"SYS3"),
                    "legacy surface copy outside SYS3"
                );
                let mut b = self.picture_copy(op);
                if op == 0xc {
                    b.source = 1;
                    b.destination = 0;
                    b.present = true;
                    b.opaque = true;
                } else {
                    b.source = num(0)? as u32;
                    b.destination = num(1)? as u32;
                    b.src = [num(2)?, num(3)?, num(4)?, num(5)?];
                    b.dst = [
                        num(6)?,
                        num(7)?,
                        num(if op == 0x11 { 4 } else { 8 })?,
                        num(if op == 0x11 { 5 } else { 9 })?,
                    ];
                    b.opaque = num(if op == 0x11 { 8 } else { 10 })? != 0;
                    b.mirror = mirror;
                    b.alpha = op == 0x11 && b.opaque;
                }
                ensure!(
                    b.source < 4096 && b.destination < 4096,
                    "invalid surface copy"
                );
                if (op == 0xb || op == 0xe && mirror == 0) && self.bytes.starts_with(b"SYS3087") {
                    b.video_copy = s.age.both_resident(b.source, b.destination);
                }
                return Ok(Output::Blit(b));
            }
            0xf | 0x14 => {
                let (first, last) = if op == 0xf {
                    let k = num(0)? as u32;
                    ensure!(k < 4096, "invalid surface");
                    (k, k)
                } else {
                    (42, 91)
                };
                return Ok(Output::FreeSurfaces(first, last));
            }
            0x13 => {
                let slot = num(0)? as u32;
                return Ok(Output::Size(
                    slot,
                    [
                        self.key(a[1], false)?,
                        self.key(a[2], false)?,
                        self.key(a[3], false)?,
                    ],
                ));
            }
            0x15 | 0x16 => {
                let slot = num(0)? as u32;
                ensure!(slot < 4096, "invalid surface");
                if op == 0x15 {
                    let rect = [num(1)?, num(2)?, num(3)?, num(4)?];
                    s.age.clips.insert(slot, rect);
                } else {
                    let key = num(1)? as u32 & 0xffffff;
                    s.age.keys.insert(slot, key);
                }
            }
            0x248 => {
                let edge = num(0)?;
                ensure!((1..=16384).contains(&edge), "invalid tiled surface edge");
                s.age.tile_edge = Some(edge as u32);
            }
            0x258 => {
                let slot = num(0)? as u32;
                ensure!(slot < 1000, "surface policy slot {slot}");
                let flags = (num(1)? & 3) as u8;
                if flags == 0 {
                    s.age.persistence.remove(&slot);
                } else {
                    s.age.persistence.insert(slot, flags);
                }
            }
            0x259 => s.age.persistence.clear(),
            0x216 => {
                let value = match num(1)? {
                    -1 => 0,
                    slot @ 0..=999 if s.age.is_raw_surface(slot as u32) => -1,
                    slot @ 0..=999 => s
                        .age
                        .sources
                        .get(&(slot as u32))
                        .copied()
                        .unwrap_or(u32::MAX) as i32,
                    slot @ 1000..=1999 => s
                        .age
                        .page_sources
                        .get(&(slot as u32 - 1000))
                        .copied()
                        .unwrap_or(u32::MAX) as i32,
                    slot => bail!("invalid surface record {slot}"),
                };
                s.put(self.key(a[0], false)?, value)?;
            }
            0x20b => {
                let slot = num(0)? as u32;
                let alpha = num(5)?;
                if self.bytes.starts_with(b"SYS4485") && alpha < 0 {
                    ensure!(slot < 4096, "invalid texture fill");
                    return Ok(Output::AgeKeepAlpha(
                        slot,
                        [num(1)?, num(2)?, num(3)?, num(4)?, num(6)?],
                    ));
                }
                ensure!(
                    slot < self.texture_limit() && (0..=255).contains(&alpha),
                    "invalid texture fill"
                );
                let color = (alpha << 24) | (num(6)? & 0xffffff);
                return Ok(self.fill_rect(s, slot, [num(1)?, num(2)?, num(3)?, num(4)?, color]));
            }
            0x20 => {
                ensure!(
                    self.bytes.starts_with(b"SYS3"),
                    "unsupported SYS4 picture fill"
                );
                let slot = num(0)? as u32;
                ensure!(slot < 4096, "invalid picture surface");
                return Ok(self.fill_rect(
                    s,
                    slot,
                    [
                        num(1)?,
                        num(2)?,
                        num(3)?,
                        num(4)?,
                        num(5)? | (0xffu32 << 24) as i32,
                    ],
                ));
            }
            0xd | 0x1f8 => {
                let (slot, w, h) = (num(0)? as u32, num(1)? as u32, num(2)? as u32);
                ensure!(
                    slot < self.texture_limit()
                        && (1..=8192).contains(&w)
                        && (1..=8192).contains(&h)
                        && w * h <= 16 << 20
                        && (op == 0x1f8 || (0..=2).contains(&num(3)?)),
                    "invalid AGE surface"
                );
                let kind = num(3)?;
                s.age.tiles.remove(&slot);
                if op == 0x1f8 && matches!(kind, 1 | 2) {
                    s.age.render_targets.insert(slot);
                } else {
                    s.age.render_targets.remove(&slot);
                }
                if op == 0x1f8 && kind == 3 {
                    let edge = s.age.tile_edge.unwrap_or(w.max(h));
                    s.age.tiles.insert(slot, edge);
                }
                s.age.blank.insert(slot, [w, h]);
                return Ok(Output::Surface(slot, u32::MAX));
            }
            0xd8 => {
                let interval = num(0)? as u32;
                let slot = num(1)? as u32;
                s.age.arm_interval(interval, slot);
            }
            0xd9 => s.age.disarm_interval(),
            0xfb | 0x102 => {
                let row = num(0)? as u32;
                ensure!(row < 32, "invalid input callback row");
                let (key, dest) = if op == 0xfb {
                    (row, num(1)?)
                } else {
                    let step = num(1)? as u32;
                    ensure!(step < 10, "invalid input callback step");
                    (32 + 10 * row + step, num(2)?)
                };
                if dest == -1 {
                    s.age.callbacks.table.remove(&key);
                } else {
                    let dest = target(dest)?;
                    s.age.callbacks.table.insert(key, dest);
                }
            }
            0xfd => {
                let row = num(0)? as u32;
                let scan = num(1)? as u32;
                ensure!(row < 32, "invalid AGE key action");
                let old = s
                    .age
                    .controller
                    .primary
                    .insert(row, scan)
                    .or_else(|| DEFAULT_KEYS.get(row as usize).copied());
                if let Some(k @ 0..=255) = old {
                    s.age.inputs.insert(0x10c00 | k, 32);
                }
                if scan <= 255 {
                    s.age.inputs.insert(0x10c00 | scan, row);
                }
            }
            0xfe => {
                let n = num(0)?;
                ensure!((0..32).contains(&n), "invalid AGE action count");
                s.age.count = Some(n as u32);
            }
            0xff => {
                let pending = s.age.held_actions(s.age.controller.keys);
                let c = &mut s.age.callbacks;
                c.pending = pending;
                c.next = 0;
                c.limit = s.age.count.unwrap_or(7);
            }
            0x100 | 0x104 => {
                let count = s.age.count.unwrap_or(7).min(31);
                let c = &mut s.age.callbacks;
                let (index, again) = if op == 0x100 {
                    if c.pending == 0 {
                        (count, false)
                    } else {
                        let Some(row) = (c.next..count).find(|&i| c.pending & (1 << i) != 0) else {
                            return Ok(Output::Continue);
                        };
                        c.next = row + 1;
                        (row, true)
                    }
                } else {
                    let ctl = &mut s.age.controller;
                    ensure!(ctl.steps != 0, "stepped callback without step count");
                    let action = (0..c.limit.min(32))
                        .rev()
                        .find(|&i| c.pending & (1 << i) != 0);
                    let row = action.unwrap_or(count);
                    if ctl.last.replace(row) != Some(row) {
                        c.step = 0;
                    }
                    let again = action.is_some() && ctl.repeat & (1 << row) != 0;
                    if again {
                        c.limit = row;
                    }
                    let index = (32 + 10 * row).saturating_add(c.step);
                    c.step = c.step.wrapping_add(1) % ctl.steps;
                    (index, again)
                };
                if let Some(&dest) = c.table.get(&index) {
                    ensure!(dest < self.end, "invalid input callback PC");
                    if again {
                        s.pc = at;
                    }
                    s.call(dest)?;
                }
            }
            0x101 => s.age.messages.reset_input(),
            0x103 => {
                s.age.controller.steps = num(0)?.unsigned_abs();
                s.age.callbacks.step = 0;
            }
            0x105 => s.age.controller.repeat = num(0)? as u32,
            0x108 => {
                use crysirror_core::service::buttons as b;
                let keys = s.age.controller.keys;
                let value = i32::from(keys & b::MOUSE_LEFT != 0)
                    | (i32::from(keys & b::MOUSE_RIGHT != 0) << 1);
                s.put(self.key(a[0], false)?, value)?;
            }
            0x109 => {
                for (arg, value) in a.into_iter().zip(s.age.controller.pointer) {
                    s.put(self.key(arg, false)?, value)?;
                }
            }
            0x106 | 0x107 | 0x10a..=0x10f | 0x2e5 | 0x2f9..=0x2fb | 0x30c => {
                return self.input_op(s, op, a);
            }
            0x23c => return Ok(Output::AgeSampleTime),
            0x212 => {
                let key = num(0)? as u32;
                let handle = num(1)? as u32;
                ensure!(
                    key < 10 && handle <= 1_000_000,
                    "invalid AGE indicator handle"
                );
                s.age.handles.insert(key, handle);
            }
            0x213 => {
                // Like 0x212 this indexes layout objects directly.
                let slot = num(0)? as u32;
                let first = num(1)? as u32;
                let capacity = num(2)? as u32;
                ensure!(
                    slot < 10 && first <= 1_000_000 && (1..=65536).contains(&capacity),
                    "invalid AGE text object range"
                );
                s.scene.ranges.insert(slot, [first, capacity]);
                s.scene.dirty = true;
            }
            0x149 => s.age.menu_delay = num(0)? as u32,
            0x21b => s.age.tick = Some(num(0)? != 0),
            0x247 => s.put(self.key(a[0], false)?, s.age.tick.unwrap_or(true) as i32)?,
            0x25a | 0x25b => return self.display_background(s, op, a[0]),
            0x353 => return self.resize_op(s, a),
            0x252 => s.age.clear = num(0)? as u32,
            0x20f | 0x236 | 0x241 => {
                let file = num(0)? as u32;
                let slot = num(1)? as u32;
                ensure!(
                    slot < 1000 && s.age.sources.contains_key(&slot),
                    "missing AGE movie surface {slot}"
                );
                return Ok(Output::SurfaceMovie(crate::player::MovieSpec {
                    legacy_by_name: None,
                    slot,
                    file,
                    flags: num(2)? as u32,
                    modal: op == 0x20f,
                    delay: if op == 0x20f {
                        0
                    } else {
                        num(3)?.max(0) as u32
                    },
                    seek: if op == 0x241 {
                        num(4)?.max(0) as u32
                    } else {
                        0
                    },
                }));
            }
            0x23a | 0x23e | 0x23f => {
                use crate::player::MovieProperty;
                return Ok(Output::MovieQuery(
                    self.key(a[0], false)?,
                    num(1)? as u32,
                    match op {
                        0x23a => MovieProperty::Loaded,
                        0x23e => MovieProperty::Position,
                        _ => MovieProperty::Stop,
                    },
                ));
            }
            0x245 | 0x246 => return Ok(Output::MovieControl(num(0)? as u32, num(1)?, op == 0x246)),
            0x237 => {
                let (slot, flags) = (num(0)? as u32, num(1)?);
                if flags & 3 != 0 {
                    return Ok(Output::Mirror(slot, flags & 1 != 0, flags & 2 != 0));
                }
            }
            0xa | 0x1f9 => {
                let (file, slot) = (num(0)? as u32, num(1)? as u32);
                ensure!(
                    file != u32::MAX && slot < self.texture_limit(),
                    "invalid AGE texture reference"
                );
                let rgb = if op == 0x1f9 { num(2)? } else { -1 };
                s.age.set_load_color_key(slot, rgb);
                s.age.blank.remove(&slot);
                s.age.render_targets.remove(&slot);
                s.age.tiles.remove(&slot);
                return Ok(Output::Surface(slot, file));
            }
            0x73 | 0x2bc => {
                let slot = s.age.layout(num(0)?);
                ensure!(
                    s.scene.layouts.contains_key(&slot),
                    "wait marker has no layout"
                );
                let last = if op == 0x73 { 8 } else { 9 };
                let marker = Marker {
                    at: [num(1)?, num(2)?],
                    surface: num(3)? as u32,
                    source: [num(4)?, num(5)?],
                    size: [num(6)?, num(7)?],
                    cols: num(8)?,
                    limit: num(last)?,
                    ms: num(last + 1)?,
                };
                ensure!(marker.valid(), "invalid wait atlas");
                s.age.markers.insert(slot, marker);
            }
            0x77 => s.age.effect = num(0)? as u32,
            0x78 => s.age.mode = num(0)?,
            0x1a4 => s.age.offset = [num(0)?, num(1)?],
            0x197 => s.age.ruby_size = self.font_height(num(0)?)?,
            0x2fe => return Ok(Output::Font(0, FontQuery::Ruby(self.text(s, a[0])?))),
            0x2db => s.age.aspect = num(0)?,
            0x1b1 => s.age.follow = num(0)? != 0,
            0x198 => {
                let slot = s.age.layout(num(0)?);
                let origin = [num(1)?, num(2)?];
                ensure!(
                    origin.iter().all(|v| v.unsigned_abs() <= 16384),
                    "invalid layout origin"
                );
                let l = s
                    .scene
                    .layouts
                    .get_mut(&slot)
                    .context("missing ADV layout")?;
                l.rect[..2].copy_from_slice(&origin);
                s.scene.dirty = true;
            }
            0x1c1 => {
                let slot = s.age.layout(num(0)?);
                let bounds = [num(1)?, num(2)?];
                let layout = s
                    .scene
                    .layouts
                    .get_mut(&slot)
                    .context("missing layout for text bounds")?;
                ensure!(
                    bounds.iter().all(|n| (1..=16384).contains(n)),
                    "invalid text bounds"
                );
                s.age.messages.remember_bounds(slot, layout.rect);
                layout.rect[2..].copy_from_slice(&bounds);
            }
            0x1a2 | 0x1a3 | 0x1a9 | 0x1aa => {
                let string = op >= 0x1a9;
                let key = self.key(a[0], string)?;
                ensure!(key < LOCAL, "profile requires a global");
                return Ok(Output::Profile(key, op == 0x1a2 || op == 0x1a9, string));
            }
            0x83 | 0x85 | 0x1bb | 0x1d0 | 0x1d2..=0x1d4 | 0x2f3 => {
                return self.history_op(s, op, a);
            }
            0x1ce => {
                let on = num(0)? != 0;
                s.age.explicit_marker = on;
                s.age.marker = on.then_some(s.age.wait_layout);
                if on {
                    s.age.elapsed = 0;
                }
                s.scene.dirty = true;
            }
            _ if message::argc(op).is_some() => return self.message_op(s, op, a),
            6..=8 => {
                let slot = num(usize::from(op == 6))? as u32;
                ensure!(slot < 40, "invalid script slot");
                ensure!(
                    s.age.slot != Some(slot) && !s.frames.iter().any(|f| f.slot == Some(slot)),
                    "busy script slot"
                );
                match op {
                    6 => {
                        let module = num(0)? as u32;
                        return Ok(Output::Preload(slot, module));
                    }
                    7 => {
                        s.age.slots.remove(&slot);
                        return Ok(Output::Unload(slot));
                    }
                    _ => {
                        ensure!(s.frames.len() < 64, "script stack overflow");
                        let f = s.age.slots.remove(&slot).context("empty script slot")?;
                        let caller = Frame::take(s);
                        s.frames.push(caller);
                        f.restore(s);
                        return Ok(Output::Switch);
                    }
                }
            }
            2 => {
                if s.age.save_depth == Some(s.frames.len()) {
                    s.age.save_depth = None;
                }
                if let Some(f) = s.frames.pop() {
                    let mut finished = Frame::take(s);
                    if let Some(slot) = finished.slot {
                        finished.pc = 0;
                        finished.returns.clear();
                        finished.callbacks.hotspot_depth = None;
                        s.age.slots.insert(slot, finished);
                    }
                    f.restore(s);
                    Display::finish_interrupt(s);
                    Display::finish_text_callback(s);
                    return Ok(Output::Switch);
                }
                if save::finish_callback(s)? {
                    return Ok(Output::Switch);
                }
                s.halted = true;
            }
            3 | 4 => {
                let id = num(0)? as u32;
                ensure!(s.frames.len() < 64, "script stack overflow");
                if op == 4 && s.age.save_depth == Some(s.frames.len()) {
                    s.age.save_depth = None;
                }
                let f = Frame::take(s);
                if op == 3 {
                    s.frames.push(f);
                } else if let Some(slot) = f.slot {
                    s.age.slots.insert(
                        slot,
                        Frame {
                            pc: 0,
                            returns: Vec::new(),
                            callbacks: Callbacks {
                                hotspot_depth: None,
                                ..f.callbacks
                            },
                            ..f
                        },
                    );
                }
                s.module = id;
                s.pc = 0;
                return Ok(Output::Switch);
            }
            5 => {
                s.pc = s.returns.pop().context("empty SYS4 return stack")?;
                if s.age.callbacks.hotspot_depth == Some(s.returns.len()) {
                    s.age.callbacks.hotspot_depth = None;
                }
            }
            0x50..=0x5f => self.exec_alu(s, op, a)?,
            0x2d0..=0x2d3 | 0x2d5 | 0x2d7 | 0x2df..=0x2e4 => self.float_op(s, op, a)?,
            0x6e..=0x72 | 0x7d | 0x79 | 0x7a | 0x196 => {
                let slot = s.age.layout(num(0)?);
                ensure!(slot < 10, "invalid ADV layout slot");
                if op == 0x71 {
                    let count = word(&self.bytes, 36)?;
                    let start = 60 + self.end as usize * 4;
                    // T1 is a sequence of entry PCs. Append patches can
                    // leave it out of order. The ordinal is the database key.
                    s.age.callbacks.boundary = self.bytes[start..start + count as usize * 4]
                        .chunks_exact(4)
                        .position(|v| v == at.to_le_bytes())
                        .map(|v| v as u32);
                    for (module, index) in std::mem::take(&mut s.age.pending_read) {
                        s.age.read.dirty |=
                            s.age.read.seen.entry(module).or_default().insert(index);
                    }
                }
                if matches!(op, 0x6e | 0x7d | 0x71 | 0x72)
                    && !(matches!(op, 0x6e | 0x7d) && s.age.messages.batching())
                {
                    let known = s.age.callbacks.boundary.is_some_and(|index| {
                        s.age
                            .read
                            .seen
                            .get(&s.module)
                            .is_some_and(|set| set.contains(&index))
                    });
                    s.age
                        .messages
                        .refresh_read(s.age.read.enabled, known, op == 0x72);
                }
                let num = |i: usize| self.num(s, a[i]);
                let layout = match op {
                    0x70 => {
                        let rect = [num(3)?, num(4)?, num(1)?, num(2)?];
                        ensure!(
                            rect.iter().all(|v| v.abs_diff(0) <= 16384)
                                && rect[2] > 0
                                && rect[3] > 0,
                            "invalid text rectangle"
                        );
                        s.age.history.start(slot)?;
                        s.age.messages.reset_layout(slot);
                        s.scene.layouts.insert(
                            slot,
                            Layout {
                                rect,
                                ..Default::default()
                            },
                        );
                        s.scene.dirty = true;
                        return Ok(Output::Continue);
                    }
                    0x72 => {
                        s.age.wait_layout = slot;
                        s.age.explicit_marker = false;
                        s.age.marker = Some(slot);
                        s.age.elapsed = 0;
                        s.scene.dirty = true;
                        let count = s
                            .scene
                            .layouts
                            .get(&slot)
                            .map(|l| l.runs.iter().map(|r| r.text.chars().count()).sum())
                            .unwrap_or(0);
                        s.age.messages.arm(count);
                        s.menu.text_wait(at);
                        s.scene.waiting = true;
                        return Ok(Output::Continue);
                    }
                    _ => s.scene.layouts.get(&slot).context("undefined ADV layout")?,
                };
                let mut xy = layout.cursor;
                let size = if s.size == 0 { 24 } else { s.size };
                match op {
                    0x6e | 0x7d | 0x196 => {
                        let text = if op == 0x7d {
                            self.operand_address_text(s, a[1])?
                        } else {
                            self.text(s, a[1])?
                        };
                        let ruby = if op == 0x196 {
                            self.text(s, a[2])?
                        } else {
                            String::new()
                        };
                        self.publish_text(s, slot, &text, &ruby)?;
                        return Ok(Output::Continue);
                    }
                    0x6f => {
                        if !self.sys3_implicit_breaks() {
                            s.age.history.push(history::Record::Break)?;
                        }
                        xy = layout.next_line(
                            xy,
                            size.saturating_add(s.spacing),
                            s.age.messages.vertical(slot),
                        );
                    }
                    0x71 => {
                        s.age.history.start(slot)?;
                        s.age.page_sources = s
                            .age
                            .sources
                            .range(..1000)
                            .filter_map(|(&k, &v)| (!s.age.is_raw_surface(k)).then_some((k, v)))
                            .collect();
                        xy = layout.reset;
                        Display::erase_line_range(s, slot);
                        s.scene.layouts.get_mut(&slot).unwrap().clear_text();
                        s.age.messages.clear_page(slot);
                        Display::publish_lines(s, false)?;
                    }
                    0x79 | 0x7a => {
                        let pt = [num(1)?, num(2)?];
                        ensure!(
                            pt.iter().all(|v| v.abs_diff(0) <= 16384),
                            "invalid text cursor"
                        );
                        if op == 0x79 {
                            s.scene.layouts.get_mut(&slot).unwrap().reset = pt;
                        } else {
                            xy = pt;
                        }
                    }
                    _ => unreachable!(),
                }
                s.scene.layouts.get_mut(&slot).unwrap().cursor = xy;
                s.scene.dirty = true;
            }
            0x74 | 0x1b5 => {
                s.scene.glyph_ms = num(0)?.max(0) as u32;
                if op == 0x1b5 {
                    s.age.read.speed = Some(s.scene.glyph_ms);
                }
            }
            0x75 => {
                let px = num(0)?;
                ensure!((1..=512).contains(&px), "invalid font size");
                s.size = self.font_height(px)?;
            }
            0x76 => {
                let [_, r, g, b] = num(0)?.to_be_bytes();
                s.color = Some([r, g, b, 255]);
            }
            0x7b => {
                let handlers = [num(0)?, num(1)?];
                ensure!(
                    handlers.iter().all(|&p| p == -1 || (p as u32) < self.end),
                    "invalid window handler"
                );
                s.age.callbacks.window = handlers.map(|n| (n > 0).then_some(n as u32));
            }
            0x199 => window::enter(s)?,
            0x7c => {
                window::finish(s)?;
                return Ok(Output::Frame);
            }
            // Save depth belongs to the caller and expires when its frame leaves.
            0x1ad => s.age.save_depth = Some(s.frames.len()),
            0x7f => s.put(self.key(a[0], false)?, s.scene.glyph_ms as i32)?,
            0x8b => s.spacing = num(0)?.clamp(-512, 512),
            0x8c => s.pc = target(num(0)?)?,
            0x8f => s.call(target(num(0)?)?)?,
            0x95 | 0x96 => return self.choice_table_op(s, op, at, a),
            0x90 => {
                let rect = [num(0)?, num(1)?, num(2)?, num(3)?];
                let actions = [num(4)?, num(5)?, num(6)?];
                ensure!(
                    actions.iter().all(|&v| v < 0 || (v as u32) < self.end),
                    "invalid hotspot callback"
                );
                s.menu.register(s.module, rect, actions)?;
            }
            0x91 | 0x92 => {
                let cols = num(0)?;
                let poll = if op == 0x92 { num(1)? } else { -1 };
                s.menu.modal(at, cols, poll)?;
            }
            0x97 => {
                let bounds = [num(0)?, num(1)?, num(2)?, num(3)?];
                let action = num(4)?;
                s.menu.bind(bounds, action)?;
            }
            0x93 => s.menu.cancel(),
            0x94 => s.menu.arm(),
            0xa0 => s.pc = target(num(if num(0)? != 0 { 1 } else { 2 })?)?,
            0xa1 => s.switch.clear(),
            0xa2 => {
                let (v, t) = (num(0)?, num(1)?);
                ensure!(s.switch.len() < 65536, "too many cases");
                s.switch.insert(v, t);
            }
            0xa3 => s.pc = target(s.switch.get(&num(0)?).copied().unwrap_or(num(1)?))?,
            0x192 | 0x193 => {
                let mut text = self.text(s, a[1])?;
                if op == 0x193 {
                    text += &self.text(s, a[2])?;
                }
                ensure!(
                    text.len() <= 65536 && s.strings.len() < 65536,
                    "string bank capacity"
                );
                s.strings.insert(self.key(a[0], true)?, text);
            }
            0x194 | 0x195 => {
                let same = self.text(s, a[1])? == self.text(s, a[2])?;
                s.put(self.key(a[0], false)?, (same == (op == 0x194)) as i32)?;
            }
            _ if objects::argc(op).is_some() => return self.object_op(s, op, a),
            _ => return self.extended(s, op, a, at),
        }
        Ok(Output::Continue)
    }
}

#[derive(Default, Serialize, Deserialize)]
struct Callbacks {
    #[serde(default)]
    vectors: vector::Bank,
    #[serde(default)]
    boundary: Option<u32>,
    // The script resumes at the waiting opcode after a hotspot callback.
    // That continuation and any callback-local calls are not T3 entries
    // belonging to the suspended dialogue.
    #[serde(default)]
    hotspot_depth: Option<usize>,
    #[serde(default)]
    window: [Option<u32>; 2],
    // Flat action slots followed by ten steps per logical action.
    table: BTreeMap<u32, u32>,
    pending: u32,
    next: u32,
    limit: u32,
    step: u32,
}
#[derive(Default, Serialize, Deserialize)]
struct Controller {
    #[serde(default)]
    wheel_actions: Option<[i32; 2]>,
    #[serde(default)]
    system_key_mask: u32,
    #[serde(default)]
    hwheel_actions: Option<[i32; 2]>,
    #[serde(default)]
    pad_mode: u32,
    #[serde(default)]
    axis_flags: u32,
    #[serde(default)]
    buttons: BTreeMap<u32, u32>,
    #[serde(skip)]
    live: input::Live,
    primary: BTreeMap<u32, u32>,
    steps: u32,
    repeat: u32,
    last: Option<u32>,
    #[serde(skip)]
    keys: u64,
    #[serde(skip)]
    pointer: [i32; 2],
}
const DEFAULT_KEYS: [u32; 7] = [200, 205, 208, 203, 28, 57, 14];
#[derive(Default, Serialize, Deserialize)]
pub(crate) struct Display {
    #[serde(default)]
    pub(crate) d2d: d2d::Drawings,
    #[serde(default)]
    pub(crate) live: live::Live,
    #[serde(default)]
    pub(crate) models: weather::model::Models,
    #[serde(default)]
    pub(crate) transition_area: Option<[i32; 4]>,
    #[serde(skip)]
    pub(crate) staging: border::Staging,
    #[serde(skip)]
    pub(crate) screen_mode: Option<bool>,
    #[serde(default)]
    pub(crate) background: border::Background,
    #[serde(default)]
    touch: touch::TouchState,
    #[serde(default)]
    global_vectors: vector::Bank,
    #[serde(default)]
    pub(crate) agerc: edit::Exports,
    #[serde(default)]
    pub(crate) saves: save::Session,
    #[serde(default)]
    interrupt: input::Interrupt,
    #[serde(default)]
    pub(crate) cursor: cursor::Cursor,
    // Shared profile data must not rewind with a numbered snapshot.
    #[serde(skip)]
    pub(crate) read: ReadDb,
    #[serde(default)]
    pending_read: std::collections::BTreeSet<(u32, u32)>,
    #[serde(default)]
    window: Option<window::Yield>,
    #[serde(default)]
    pub(crate) save_depth: Option<usize>,
    #[serde(default)]
    slot: Option<u32>,
    #[serde(default)]
    slots: BTreeMap<u32, Frame>,
    #[serde(default)]
    pub rasters: BTreeMap<u32, crate::agf::Bitmap>,
    #[serde(default)]
    pub clips: BTreeMap<u32, [i32; 4]>,
    #[serde(default)]
    pub keys: BTreeMap<u32, u32>,
    #[serde(default)]
    extra: ops::Extra,
    #[serde(default)]
    alternate: AlternateBanks,
    #[serde(default)]
    graphics: objects::Registry,
    #[serde(default)]
    pub(crate) weather: weather::Weather,
    #[serde(default)]
    pub target: Option<u32>,
    #[serde(default)]
    pub messages: message::Messages,
    #[serde(default)]
    pub music: music::Music,
    #[serde(default)]
    bold: bool,
    #[serde(default)]
    font: Option<String>,
    #[serde(default)]
    restarted: bool,
    #[serde(default)]
    pub sounds: BTreeMap<u32, u32>,
    #[serde(default)]
    pub(crate) lists: music::SoundLists,
    #[serde(default)]
    count: Option<u32>,
    #[serde(default)]
    controller: Controller,
    #[serde(default)]
    inputs: BTreeMap<u32, u32>,
    #[serde(default)]
    handles: BTreeMap<u32, u32>,
    menu_delay: u32,
    tick: Option<bool>,
    pub(crate) clear: u32,
    #[serde(default)]
    pub(crate) commands: BTreeMap<i32, composite::Command>,
    #[serde(skip)]
    pub service_movie: bool,
    pub sources: BTreeMap<u32, u32>,
    #[serde(default)]
    pub render_targets: std::collections::BTreeSet<u32>,
    // Both native record tables receive the same two policy bits on
    // declaration/reset. Resource identities diverge after a page boundary.
    #[serde(default)]
    pub persistence: BTreeMap<u32, u8>,
    #[serde(default)]
    page_sources: BTreeMap<u32, u32>,
    #[serde(default)]
    pub blank: BTreeMap<u32, [u32; 2]>,
    #[serde(default)]
    tile_edge: Option<u32>,
    #[serde(default)]
    pub tiles: BTreeMap<u32, u32>,
    #[serde(default)]
    pub fills: BTreeMap<u32, Vec<[i32; 5]>>,
    #[serde(default)]
    pub front: bool,
    #[serde(default)]
    refs: BTreeMap<u32, (u32, u32)>,
    #[serde(default)]
    callbacks: Callbacks,
    markers: BTreeMap<u32, Marker>,
    #[serde(default)]
    history: history::History,
    #[serde(default)]
    pub(crate) explicit_marker: bool,
    #[serde(default)]
    wait_layout: u32,
    pub marker: Option<u32>,
    pub elapsed: u32,
    mode: i32,
    effect: u32,
    offset: [i32; 2],
    ruby_size: i32,
    #[serde(default)]
    ruby_font: Option<String>,
    aspect: i32,
    follow: bool,
}
#[derive(Serialize, Deserialize)]
struct Marker {
    at: [i32; 2],
    source: [i32; 2],
    surface: u32,
    size: [i32; 2],
    cols: i32,
    limit: i32,
    ms: i32,
}
impl Marker {
    fn valid(&self) -> bool {
        self.size.iter().all(|v| (1..=16384).contains(v))
            && (1..=16384).contains(&self.cols)
            && (1..=65536).contains(&self.limit)
            && self.ms > 0
    }
}
impl Display {
    fn layout(&self, slot: i32) -> u32 {
        if slot == 0 {
            self.messages.layout.unwrap_or(1)
        } else {
            slot as u32
        }
    }
    pub fn decorate(
        &self,
        scene: &crate::scene::Scene,
        layers: &mut crate::scene::Layers,
        paths: &BTreeMap<u32, (String, [u32; 2])>,
    ) {
        self.draw_objects(layers, paths);
        self.draw_choice_highlight(scene, layers);
        let Some(slot) = self.marker else { return };
        let (Some(m), Some(layout)) = (self.markers.get(&slot), scene.layouts.get(&slot)) else {
            return;
        };
        let Some((path, [w, h])) = paths.get(&m.surface) else {
            return;
        };
        if !m.valid() || !(scene.waiting || self.explicit_marker) {
            return;
        }
        let i = (self.elapsed / m.ms as u32 % m.limit as u32) as i32;
        let [cw, ch] = m.size;
        let u = (m.source[0] as f32 + ((i % m.cols) * cw) as f32) / *w as f32;
        let v = (m.source[1] as f32 + ((i / m.cols) * ch) as f32) / *h as f32;
        let mut cursor = [0, 0];
        if self.follow {
            cursor = layout.cursor;
            let axis = usize::from(self.messages.vertical(slot));
            cursor[axis] =
                cursor[axis].saturating_add(self.messages.row_offset(slot, cursor[1 - axis]));
        }
        let [x, y] = cursor;
        let rect = [
            layout.rect[0].saturating_add(m.at[0]).saturating_add(x),
            layout.rect[1].saturating_add(m.at[1]).saturating_add(y),
            cw,
            ch,
        ];
        let handle = self.handles.get(&slot).copied().unwrap_or(90001);
        layers.insert(handle,serde_json::json!({"id":handle,"order":[3000,0],"rect":rect,"paint":{"kind":"image","asset":path},"uv":[u,v,u+cw as f32 / *w as f32,v+ch as f32 / *h as f32]}));
    }
}

pub(crate) enum FontQuery {
    Count,
    Name(i32),
    Index(String),
    Select(String),
    Ruby(String),
}
impl FontQuery {
    pub fn execute(
        self,
        faces: &[crysirror_core::service::FontCatalogFace],
        s: &mut State,
        key: u32,
    ) -> Result<()> {
        let ruby = matches!(self, Self::Ruby(_));
        match self {
            Self::Count => s.put(
                key,
                if faces.is_empty() {
                    -1
                } else {
                    i32::try_from(faces.len())?
                },
            ),
            Self::Name(n) => {
                let name = faces
                    .get(n as usize)
                    .map(|f| f.names.first().unwrap_or(&f.alias).clone())
                    .unwrap_or_default();
                s.strings.insert(key, name);
                Ok(())
            }
            Self::Select(name) | Self::Ruby(name) => {
                let name = name.strip_prefix('@').unwrap_or(&name);
                let selected = faces
                    .iter()
                    .find(|face| {
                        face.alias.eq_ignore_ascii_case(name)
                            || face.names.iter().any(|n| n.eq_ignore_ascii_case(name))
                    })
                    .map(|f| f.alias.clone());
                if ruby {
                    s.age.ruby_font = selected;
                } else {
                    s.age.font = selected;
                }
                Ok(())
            }
            Self::Index(name) => {
                let name = name.strip_prefix('@').unwrap_or(&name);
                let index = faces.iter().position(|face| {
                    face.alias.eq_ignore_ascii_case(name)
                        || face.names.iter().any(|n| n.eq_ignore_ascii_case(name))
                });
                s.put(key, index.map_or(-1, |i| i as i32))
            }
        }
    }
}

impl Display {
    pub fn register_script(&mut self, slot: u32, module: u32) {
        self.slots.insert(
            slot,
            Frame {
                slot: Some(slot),
                module,
                ..Default::default()
            },
        );
    }
    pub fn active_slot(&self) -> Option<u32> {
        self.slot
    }
}

pub(super) fn run_appends(s: &mut State, modules: impl Iterator<Item = u32>) -> Result<bool> {
    let mut modules = modules.collect::<Vec<_>>();
    modules.sort_unstable();
    modules.dedup();
    ensure!(s.frames.len() + modules.len() <= 64, "append stack limit");
    if let Some((&first, others)) = modules.split_first() {
        let caller = Frame::take(s);
        s.frames.push(caller);
        for &module in others.iter().rev() {
            s.frames.push(Frame {
                module,
                ..Default::default()
            });
        }
        s.module = first;
        s.pc = 0;
        return Ok(true);
    }
    Ok(false)
}

#[derive(Default, Serialize, Deserialize)]
pub(crate) struct ReadDb {
    #[serde(default)]
    pub(crate) legacy: legacy::Modes,
    pub(super) enabled: bool,
    #[serde(default)]
    pub(crate) mixer: music::Mixer,
    #[serde(default)]
    effect_skip: i32,
    #[serde(default)]
    message_fade: i32,
    // Stored alongside read-skip. Older host profiles carry neither field.
    #[serde(default)]
    window_alpha: Option<u8>,
    #[serde(default)]
    speed: Option<u32>,
    seen: BTreeMap<u32, std::collections::BTreeSet<u32>>,
    #[serde(skip)]
    pub(crate) dirty: bool,
}
impl ReadDb {
    pub(crate) fn force_effect(&self, actions: u32, keys: u64) -> bool {
        (self.effect_skip & 1 != 0 && actions & (1 << 4) != 0)
            || (self.effect_skip & 2 != 0
                && keys & crysirror_core::service::buttons::WHEEL_DOWN != 0)
    }
    pub(crate) fn message_speed(&self) -> u32 {
        self.speed.unwrap_or(5)
    }
    pub(crate) fn settings(&self) -> (Option<u8>, Option<u32>) {
        (self.window_alpha, self.speed)
    }
}
impl Display {
    pub(crate) fn completed_page(&mut self, module: u32) {
        if self.messages.take_pageless_wait() {
            return;
        }
        if let Some(index) = self.callbacks.boundary {
            self.pending_read.insert((module, index));
        }
    }
}
