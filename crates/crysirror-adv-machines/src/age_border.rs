// SPDX-License-Identifier: MPL-2.0
//! AGE display requests and the 4.85Q mapped-texture lifetime.
use super::*;
use crate::agf::{Bitmap, intersect};

// This is the display back buffer's surround, independent of the 1000
// script textures. Save the selected resource, never its decoded pixels.
// The physical window owner scales the picture over the entire output and
// exposes it only beyond the game viewport.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum Background {
    #[default]
    Unset,
    Solid([u8; 3]),
    Picture(u32),
}

impl Background {
    // A windowed 0x25b changes the selection only. The existing logical
    // colour surface remains intact and no image member is opened yet.
    pub(crate) fn for_display(self, fullscreen: bool) -> Self {
        if fullscreen { self } else { Self::Unset }
    }

    pub(crate) fn decode(data: &[u8]) -> Result<Bitmap> {
        crate::agf::decode(data)
    }
}

impl Script {
    pub(super) fn display_background(&self, s: &mut State, op: u32, arg: Arg) -> Result<Output> {
        let value = self.num(s, arg)? as u32;
        s.age.background = match op {
            // SYS4422 4253A0, SYS4433 423150: the colour also recreates
            // the full logical surface and replaces picture mode.
            0x25a => {
                let [_, r, g, b] = value.to_be_bytes();
                s.scene.backdrop = Some([r, g, b, 255]);
                s.scene.dirty = true;
                Background::Solid([r, g, b])
            }
            // SYS4446 424C30 -> 407FC0: do not validate or load the
            // resource until fullscreen actually needs the picture.
            0x25b => {
                ensure!(
                    self.bytes.starts_with(b"SYS4") && &self.bytes[..7] >= b"SYS4422".as_slice(),
                    "display picture requires SYS4422 or later"
                );
                Background::Picture(value)
            }
            _ => unreachable!(),
        };
        Ok(Output::AgeBackground)
    }

    pub(super) fn screen_command(&self, s: &State, op: u32, arg: Arg) -> Result<Output> {
        let n = self.num(s, arg)?;
        match op {
            0x262 | 0x263 => {
                ensure!(
                    self.bytes.starts_with(b"SYS4485"),
                    "LockTextureEx requires SYS4485"
                );
                ensure!((0..4096).contains(&n), "invalid AGE pixel lock slot {n}");
                Ok(Output::AgeLock(n as u32, op == 0x262))
            }
            0x2cf => {
                ensure!(
                    self.bytes.starts_with(b"SYS4") && &self.bytes[..7] >= b"SYS4422".as_slice(),
                    "screen request requires SYS4422 or later"
                );
                Ok(match n {
                    0 | 1 => Output::AgeScreen(n == 0),
                    _ => Output::Continue,
                })
            }
            _ => unreachable!(),
        }
    }
}

// CPU staging (gfx_surface_lock_pixels 0x4b63e0) is independent of the
// texture read by blits. Sharing the backing bytes until the first write
// preserves the lock-time copy even if the GPU writes into the live slot.
#[derive(Default)]
pub(crate) struct Staging(BTreeMap<u32, Bitmap>);
impl Staging {
    pub(crate) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
    pub(crate) fn release(&mut self, slot: u32) {
        self.0.remove(&slot);
    }
    pub(crate) fn map_pixels(
        &mut self,
        slot: u32,
        lock: bool,
        image: Option<&Bitmap>,
    ) -> Result<Option<Bitmap>> {
        let Some(image) = image else {
            let name = if lock {
                "LockTextureEx"
            } else {
                "UnLockTextureEx"
            };
            eprintln!("AGE: 関数：{name} エラー：テクスチャが作成されていません． TEXTURE={slot}");
            self.release(slot);
            return Ok(None);
        };
        if lock {
            ensure!(
                !self.0.contains_key(&slot),
                "duplicate AGE pixel lock {slot}"
            );
            self.0.insert(slot, image.clone());
            Ok(None)
        } else {
            let copy = self
                .0
                .remove(&slot)
                .with_context(|| format!("AGE unlock without pixel lock {slot}"))?;
            ensure!(
                image.size == copy.size,
                "AGE mapped texture {slot} replaced while locked"
            );
            Ok(Some(copy))
        }
    }
    pub(crate) fn fill(&mut self, slot: u32, rect: [i32; 5], tile: Option<u32>) -> bool {
        let Some(image) = self.0.get_mut(&slot) else {
            return false;
        };
        image.fill(rect, tile);
        true
    }
    pub(crate) fn keep_alpha(
        &mut self,
        slot: u32,
        rect: [i32; 5],
        clip: Option<[i32; 4]>,
        image: Option<&Bitmap>,
    ) -> Result<Option<Bitmap>> {
        // gfx_surface_fill_rect_pixels retains the destination alpha for
        // negative values. Without an explicit lock the pair is implicit.
        if let Some(mapped) = self.0.get_mut(&slot) {
            fill_rgb(mapped, rect, clip);
            return Ok(None);
        }
        let mut copy = image
            .with_context(|| format!("missing AGE surface {slot}"))?
            .clone();
        fill_rgb(&mut copy, rect, clip);
        Ok(Some(copy))
    }
}
fn fill_rgb(image: &mut Bitmap, [x, y, w, h, rgb]: [i32; 5], clip: Option<[i32; 4]>) {
    let [width, height] = image.size;
    let bounds = [0, 0, width as i32, height as i32];
    let [x, y, w, h] = intersect(intersect([x, y, w, h], clip.unwrap_or(bounds)), bounds);
    if w <= 0 || h <= 0 {
        return;
    }
    let [_, r, g, b] = rgb.to_be_bytes();
    let bytes = Arc::make_mut(&mut image.rgba);
    for row in y..y + h {
        let start = 4 * (row as usize * width as usize + x as usize);
        for pixel in bytes[start..start + 4 * w as usize].chunks_exact_mut(4) {
            pixel[..3].copy_from_slice(&[r, g, b]);
        }
    }
}

impl Catalog {
    fn screen_callback(&self) -> Option<u32> {
        fn find(dir: &Catalog) -> Option<u32> {
            dir.bytes[dir.records..]
                .chunks_exact(80)
                .take(dir.count as usize)
                .position(|r| {
                    r[..64]
                        .split(|&b| b == 0)
                        .next()
                        .unwrap_or_default()
                        .eq_ignore_ascii_case(b"CALLBACK_WINDOW.BIN")
                })
                .map(|n| n as u32)
        }
        // 4.46E asset_catalog_find_name (453290) searches base first,
        // then appends by selector. A literal $n$ prefix is part of the name.
        find(self).or_else(|| {
            let version = self.save_header.get(..7)?;
            if !version.starts_with(b"S4IC") || version < b"S4IC446".as_slice() {
                return None;
            }
            self.appends
                .iter()
                .find_map(|(&selector, dir)| find(dir).map(|id| (selector << 24) | id))
        })
    }
}

impl Display {
    // UI requests take effect at a host frame boundary. While a switch is
    // pending, the immediately following 0x2ce sees the requested state.
    pub(crate) fn effective_fullscreen(&mut self, observed: Option<bool>) -> bool {
        if self.screen_mode == observed {
            self.screen_mode = None;
        }
        self.screen_mode.or(observed).unwrap_or(false)
    }
    pub(crate) fn switch_screen(
        s: &mut State,
        catalog: &Catalog,
        observed: Option<bool>,
        fullscreen: bool,
        submit: impl FnOnce() -> Result<()>,
    ) -> Result<bool> {
        if s.age.effective_fullscreen(observed) == fullscreen
            || (fullscreen && catalog.setting("FORCESCREEN")? == Some(b"1"))
        {
            return Ok(false);
        }
        let callback = catalog.screen_callback();
        ensure!(
            callback.is_none() || s.frames.len() < 64,
            "AGE screen callback stack overflow"
        );
        submit()?;
        s.age.screen_mode = Some(fullscreen);
        s.scene.dirty = true;
        // The script runs at the next instruction boundary. The caller PC
        // already points past 0x2cf; Frame parks its local banks and returns.
        if let Some(module) = callback {
            let frame = Frame::take(s);
            s.frames.push(frame);
            s.module = module;
            s.pc = 0;
            return Ok(true);
        }
        Ok(false)
    }
}

#[cfg(test)]
#[path = "age_border_tests.rs"]
mod tests;
