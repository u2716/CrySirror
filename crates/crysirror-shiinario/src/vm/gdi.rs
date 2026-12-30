// SPDX-License-Identifier: MPL-2.0 AND MIT
//! Calls of 01A4 into Windows libraries. Only functions whose effect is known
//! are answered; any other one is an error that names it.

use std::collections::HashMap;

use crysirror_image::dib_ellipse::{self, Bitmap, Pen};

use super::surfaces::COUNT;
use super::{Table, Vm};

#[derive(Clone, Copy)]
enum Object {
    Brush { hollow: bool, color: i32 },
    Pen { style: i32, width: i32, color: i32 },
}

const WHITE_BRUSH: i32 = 0x5_0000;
const BLACK_PEN: i32 = 0x5_0001;
const FIRST: i32 = 0x6_0001;
const PS_NULL: i32 = 5;
const PS_INSIDE_FRAME: i32 = 6;
/// Device contexts of surfaces (0529).
const CONTEXT: i32 = 0x3_0000;
const LIBRARY: i32 = 0x1000_0000;

pub struct State {
    objects: HashMap<i32, Object>,
    /// Brush and pen of a device context.
    selected: HashMap<i32, (i32, i32)>,
    next: i32,
}

impl Default for State {
    fn default() -> Self {
        let brush = |hollow, color| Object::Brush { hollow, color };
        let pen = |style| Object::Pen { style, width: 1, color: 0 };
        Self {
            objects: HashMap::from([
                (WHITE_BRUSH, brush(false, 0xff_ffff)),
                (BLACK_PEN, pen(0)),
                (0x5_0002, brush(true, 0)),
                (0x5_0003, pen(PS_NULL)),
            ]),
            selected: HashMap::new(),
            next: FIRST,
        }
    }
}

/// Encoding of a Windows code page. The system's own is that of the game.
fn code_page(own: super::Page, n: i32) -> Option<&'static encoding_rs::Encoding> {
    Some(match n {
        0 | 1 | 3 => own.encoding(),
        932 => encoding_rs::SHIFT_JIS,
        65001 => encoding_rs::UTF_8,
        936 => encoding_rs::GBK,
        949 => encoding_rs::EUC_KR,
        950 => encoding_rs::BIG5,
        1252 => encoding_rs::WINDOWS_1252,
        _ => return None,
    })
}

impl Vm {
    fn new_object(&mut self, o: Object) -> i32 {
        let handle = self.gdi.next;
        self.gdi.next += 1;
        self.gdi.objects.insert(handle, o);
        handle
    }

    fn ellipse(&mut self, dc: i32, l: i32, t: i32, r: i32, b: i32) -> bool {
        let n = dc.wrapping_sub(CONTEXT);
        if !(0..COUNT).contains(&n) || self.field(n, 1) != dc {
            return false;
        }
        let s = self.surface(n);
        if s.pixels == 0 || !matches!(s.bytes, 3 | 4) {
            return false;
        }
        let (brush, pen) =
            self.gdi.selected.get(&dc).copied().unwrap_or((WHITE_BRUSH, BLACK_PEN));
        let brush = match self.gdi.objects.get(&brush) {
            Some(Object::Brush { hollow, color }) => (!hollow).then_some(*color),
            _ => Some(0xff_ffff),
        };
        let pen = match self.gdi.objects.get(&pen) {
            Some(Object::Pen { style: PS_NULL, .. }) => None,
            Some(&Object::Pen { style, width, color }) => {
                Some(Pen { width, inside: style == PS_INSIDE_FRAME, color })
            }
            _ => Some(Pen { width: 1, inside: false, color: 0 }),
        };
        if let Some(pixels) = self.mem.get_mut(s.pixels, (s.pitch * s.height) as usize) {
            let mut to = Bitmap {
                pixels,
                width: s.width,
                height: s.height,
                stride: s.pitch as usize,
                bytes: s.bytes as usize,
            };
            dib_ellipse::draw(&mut to, [l, t, r, b], brush, pen);
        }
        if n == self.display() {
            self.shown = true;
        }
        true
    }

    fn set64(&mut self, at: i32, v: u64) {
        self.mem.write(at, &v.to_le_bytes());
    }

    pub(super) fn library_call(&mut self, library: &str, function: &str, a: &[i32]) -> Option<i32> {
        let arg = |k: usize| a.get(k).copied().unwrap_or(0);
        Some(match (library, function) {
            ("gdi32", "CreateSolidBrush") => {
                self.new_object(Object::Brush { hollow: false, color: arg(0) & 0xff_ffff })
            }
            ("gdi32", "CreatePen") => self.new_object(Object::Pen {
                style: arg(0),
                width: arg(1),
                color: arg(2) & 0xff_ffff,
            }),
            ("gdi32", "SelectObject") => {
                let slot = self.gdi.selected.entry(arg(0)).or_insert((WHITE_BRUSH, BLACK_PEN));
                match self.gdi.objects.get(&arg(1)) {
                    Some(Object::Brush { .. }) => std::mem::replace(&mut slot.0, arg(1)),
                    Some(Object::Pen { .. }) => std::mem::replace(&mut slot.1, arg(1)),
                    None => 0,
                }
            }
            ("gdi32", "DeleteObject") => {
                (arg(0) >= FIRST && self.gdi.objects.remove(&arg(0)).is_some()).into()
            }
            ("gdi32", "Ellipse") => {
                self.ellipse(arg(0), arg(1), arg(2), arg(3), arg(4)).into()
            }
            ("user32", "GetForegroundWindow") => {
                if self.host.active() { super::system::WINDOW } else { 0 }
            }
            // The host makes the window around the picture, and it has no
            // menu of its own.
            ("user32", "AdjustWindowRect" | "SetMenuItemInfoW") => 1,
            // Every message comes from a mouse.
            ("user32", "GetMessageExtraInfo") => 0,
            // Saves have a folder of their own.
            ("kernel32", "CreateDirectoryA") => 1,
            // 8 GB of memory, as a 32-bit program sees it.
            ("kernel32", "GlobalMemoryStatusEx") => {
                let at = arg(0);
                self.mem.set32(at + 4, 25);
                let sizes = [8 << 30, 6 << 30, 16 << 30, 12 << 30, 0x7ffe_0000, 0x6000_0000, 0];
                for (k, v) in sizes.into_iter().enumerate() {
                    self.set64(at + 8 + 8 * k as i32, v);
                }
                1
            }
            ("kernel32", "GetDiskFreeSpaceExA") => {
                for (k, gigabytes) in [(1, 64), (2, 256), (3, 64)] {
                    if arg(k) != 0 {
                        self.set64(arg(k), gigabytes << 30);
                    }
                }
                1
            }
            ("kernel32", "GetModuleFileNameA") => {
                let (to, size) = (arg(1), arg(2));
                let mut name = self.page.encode(&self.host.program()?);
                if to == 0 || size <= 0 {
                    return Some(0);
                }
                name.truncate(size as usize - 1);
                self.mem.write_cstr(to, &name);
                name.len() as i32
            }
            // No library is loaded. One beside the archives has its handle, for
            // the functions below.
            ("kernel32", "LoadLibraryA") => {
                let name = self.mem.cstr(arg(0));
                let name = self.page.decode(&name);
                if self.host.loose_size(&name).is_some() { LIBRARY } else { 0 }
            }
            // A USB device sold with some games: version 1.0 of its library,
            // which finds no device.
            ("hid_onahole", "onahoDLLVer") => 0x1_0000,
            ("hid_onahole", "onahoInit" | "onahoEnd" | "onahoSetLevel" | "onahoSetPattern") => 0,
            // Windows 8 and later show themselves as 6.2 to old programs.
            ("kernel32", "GetVersionExA") => {
                let at = arg(0);
                let size = self.mem.i32(at).clamp(4, 156);
                self.mem.fill(at + 4, size - 4, 0);
                for (k, v) in [6, 2, 9200, 2].into_iter().enumerate() {
                    self.mem.set32(at + 4 + 4 * k as i32, v);
                }
                1
            }
            ("kernel32", "MultiByteToWideChar") => {
                let mut bytes = if arg(3) < 0 {
                    self.mem.cstr(arg(2))
                } else {
                    self.mem.vec(arg(2), arg(3) as usize)
                };
                if arg(3) < 0 {
                    bytes.push(0);
                }
                let text = code_page(self.page, arg(0))?.decode_without_bom_handling(&bytes).0;
                let wide: Vec<u8> = text.encode_utf16().flat_map(u16::to_le_bytes).collect();
                self.output(arg(4), arg(5), &wide, 2)
            }
            ("kernel32", "WideCharToMultiByte") => {
                let mut wide = Vec::new();
                while if arg(3) < 0 { wide.last() != Some(&0) } else { wide.len() < arg(3) as usize }
                {
                    wide.push(self.mem.u16(arg(2) + 2 * wide.len() as i32) as u16);
                }
                let text = String::from_utf16_lossy(&wide);
                let bytes = code_page(self.page, arg(0))?.encode(&text).0;
                if arg(7) != 0 {
                    self.mem.set32(arg(7), 0);
                }
                self.output(arg(4), arg(5), &bytes, 1)
            }
            _ => return None,
        })
    }

    /// The size for an empty buffer, or nothing for a small one.
    fn output(&mut self, to: i32, size: i32, data: &[u8], unit: usize) -> i32 {
        let n = (data.len() / unit) as i32;
        if size != 0 {
            if size < n {
                return 0;
            }
            self.mem.write(to, data);
        }
        n
    }
}

pub fn register(t: &mut Table) {
    t.on(0x01a4, |vm, c, i| {
        vm.v(c, i, 0)?;
        let (library, function) = (vm.text(c, i, 1)?, vm.text(c, i, 2)?);
        let last = i.args.len().saturating_sub(1);
        let mut args = Vec::new();
        for k in 3..last {
            args.push(vm.v(c, i, k)?);
        }
        let name = library.to_ascii_lowercase();
        let name = name.rsplit(['\\', '/']).next().unwrap_or_default();
        let name = name.strip_suffix(".dll").unwrap_or(name);
        match vm.library_call(name, &function, &args) {
            Some(v) => vm.set(c, i, last, v),
            None => Err(vm.error(c, format!("{library}!{function} is not supported"))),
        }
    });
}

