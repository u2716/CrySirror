// SPDX-License-Identifier: MPL-2.0
//! Size-keyed PJADV external glyphs (PF001). A single lazily published
//! atlas per used size; atlas pixels and leases never go into a VM snapshot.
use super::*;
use crysirror_core::service::HostServices;
const FONT_BUDGET: u64 = 8 << 20;
const ATLAS_BUDGET: usize = 16 << 20;

#[derive(Default)]
pub(crate) struct Fonts {
    sheets: BTreeMap<u32, Sheet>,
    advances: BTreeMap<(u32, char), f32>,
}

struct Sheet {
    dimensions: [u32; 2],
    uv: BTreeMap<u16, [f32; 4]>,
    rgba: Arc<[u8]>,
    lease: Option<String>,
}
impl Sheet {
    fn decode(data: &[u8], size: u32, budget: usize) -> Result<Self> {
        ensure!(data.starts_with(b"PF001"), "unsupported PJADV font data");
        let count = word(data, 12)? as usize;
        let half = word(data, 20)?;
        ensure!(
            (1..=256).contains(&size) && word(data, 16)? == size && half > 0 && half <= size,
            "invalid PF001 dimensions"
        );
        let full_stride = word(data, 24)?;
        let half_stride = word(data, 28)?;
        ensure!(
            full_stride == size * size && half_stride == size * half,
            "invalid PF001 stride"
        );
        ensure!(count <= 65536, "PF001 count");
        // 46D98F: variable-length records; the high byte selects the stride.
        let mut pos = 32usize;
        let mut glyphs = BTreeMap::new();
        for _ in 0..count {
            let code = u16::from_le_bytes(
                data.get(pos..pos + 2)
                    .context("truncated PF001 key")?
                    .try_into()
                    .unwrap(),
            );
            pos += 2;
            let len = if code & 0xff00 != 0 {
                full_stride
            } else {
                half_stride
            } as usize;
            let mask = data.get(pos..pos + len).context("truncated PF001 mask")?;
            pos += len;
            if code & 0xff00 == 0xff00 {
                // 46DA22 uses the first matching code.
                glyphs.entry(code).or_insert(mask);
            }
        }
        let slots = glyphs.len() as u32;
        let cols = slots.clamp(1, 16);
        let rows = slots.max(1).div_ceil(cols);
        // Same transparent padding as the native cached glyphs at 47081D.
        let pitch = size + 4;
        let (w, h) = (cols * pitch, rows * pitch);
        let len = (w * h * 4) as usize;
        ensure!(len <= budget, "PJADV external font atlas budget exceeded");
        let mut rgba = vec![0; len];
        let mut uv = BTreeMap::new();
        for (i, (code, mask)) in glyphs.into_iter().enumerate() {
            let x = i as u32 % cols * pitch + 2;
            let y = i as u32 / cols * pitch + 2;
            for (row, src) in mask.chunks_exact(size as usize).enumerate() {
                let offset = ((y + row as u32) * w + x) as usize * 4;
                // 470860 stores white RGB and the exact 8-bit mask as alpha.
                for (dst, &a) in rgba[offset..].chunks_exact_mut(4).zip(src) {
                    dst.copy_from_slice(&[255, 255, 255, a]);
                }
            }
            uv.insert(
                code,
                [
                    x as f32 / w as f32,
                    y as f32 / h as f32,
                    (x + size) as f32 / w as f32,
                    (y + size) as f32 / h as f32,
                ],
            );
        }
        Ok(Self {
            dimensions: [w, h],
            uv,
            rgba: rgba.into(),
            lease: None,
        })
    }
}
impl Fonts {
    pub(crate) fn graphic_cell(
        &self,
        size: u32,
        code: u16,
    ) -> Option<(std::sync::Arc<[u8]>, u32, [u32; 2])> {
        let s = self.sheets.get(&size)?;
        let uv = s.uv.get(&code)?;
        Some((
            s.rgba.clone(),
            s.dimensions[0],
            [0, 1].map(|i| (uv[i] * s.dimensions[i] as f32).round() as u32),
        ))
    }
    // Runs on the existing script loader's worker, not on a frame callback.
    pub(crate) fn load(fs: &dyn ClientStorage, roots: &[String]) -> Result<Self> {
        let mut out = Self::default();
        let mut remaining = FONT_BUDGET;
        let mut budget = ATLAS_BUDGET;
        for root in std::iter::once("").chain(roots.iter().map(String::as_str)) {
            for name in fs.list(Mount::Asset, root)? {
                let Some((stem, ext)) = name.rsplit_once('.') else {
                    continue;
                };
                if !stem.eq_ignore_ascii_case("fontdata")
                    || ext.len() != 3
                    || !ext.bytes().all(|d| d.is_ascii_digit())
                {
                    continue;
                }
                let size = ext.parse::<u32>()?;
                if !(1..=256).contains(&size) || out.sheets.contains_key(&size) {
                    continue;
                }
                let path = if root.is_empty() {
                    name
                } else {
                    format!("{root}/{name}")
                };
                let src = fs.open_asset(&VfsPath::new(Mount::Asset, &path)?)?;
                let data = read_all(src.as_ref(), remaining)?;
                remaining = remaining
                    .checked_sub(data.len() as u64)
                    .context("PJADV font input budget exceeded")?;
                let sheet = Sheet::decode(&data, size, budget).with_context(|| path.clone())?;
                budget -= sheet.rgba.len();
                out.sheets.insert(size, sheet);
            }
        }
        Ok(out)
    }
    pub(crate) fn retire(&mut self, retire: &mut Vec<String>) {
        retire.extend(
            self.sheets
                .values_mut()
                .filter_map(|sheet| sheet.lease.take()),
        );
    }

    pub(crate) fn finish(
        &mut self,
        h: &mut dyn HostServices,
        client: ClientId,
        layers: &mut Layers,
    ) -> Result<()> {
        for (&key, layer) in layers.iter_mut() {
            if !matches!(key, 1501 | 1502 | 150000..=150255) {
                continue;
            }
            let Some(glyphs) = layer
                .get_mut("paint")
                .and_then(|paint| paint.get_mut("glyphs"))
                .and_then(Value::as_array_mut)
            else {
                continue;
            };
            for glyph in glyphs {
                let Some(c) = glyph["character"].as_str().and_then(|s| s.chars().next()) else {
                    continue;
                };
                let size = glyph["size"].as_u64().unwrap_or(0) as u32;
                if (inline::EXTERNAL..inline::EXTERNAL + 256).contains(&(c as u32)) {
                    let code = 0xff00 + (c as u32 - inline::EXTERNAL) as u16;
                    let Some((sheet, uv)) = self.sheets.get_mut(&size).and_then(|s| {
                        let uv = *s.uv.get(&code)?;
                        Some((s, uv))
                    }) else {
                        // 471E79 passes a null mask; 470888 clears its coverage
                        // but the two-byte cell still occupies its place.
                        glyph["crop"] = json!([0., 0., 0., 0.]);
                        continue;
                    };
                    if sheet.lease.is_none() {
                        let [w, ht] = sheet.dimensions;
                        let path = h.upload_rgba_lease(
                            client,
                            0x54000000 + size,
                            w,
                            ht,
                            sheet.rgba.clone(),
                        )?;
                        sheet.lease = Some(path.relative().to_owned());
                    }
                    bind_image(glyph, size, sheet.lease.as_deref().unwrap(), uv);
                } else if let Some(cell) = glyph["cell_width"].as_u64() {
                    let advance = match self.advances.entry((size, c)) {
                        std::collections::btree_map::Entry::Occupied(entry) => *entry.get(),
                        std::collections::btree_map::Entry::Vacant(entry) => {
                            let a = h.font_metrics("default", size as f32, c)?.advance;
                            *entry.insert(a)
                        }
                    };
                    fit(glyph, advance, cell as f32);
                }
            }
        }
        Ok(())
    }
}
fn bind_image(glyph: &mut Value, size: u32, asset: &str, uv: [f32; 4]) {
    let x = glyph["baseline"][0].as_f64().unwrap_or_default();
    let y = glyph["baseline"][1].as_f64().unwrap_or_default() - size as f64;
    glyph["image"] = json!({"asset":asset,"uv":uv,"rect":[x,y,size,size],"tint":glyph["color"]});
}
fn fit(glyph: &mut Value, advance: f32, cell: f32) {
    // The adopted outline font can be proportional. Keep native positions,
    // preserving narrow glyphs and fitting only over-wide coverage to its cell.
    let edge = glyph["style"]["outline"]["radius"]
        .as_f64()
        .unwrap_or_default() as f32;
    let bold = if glyph["style"]["bold"] == true {
        1.
    } else {
        0.
    };
    let available = (cell - 2. * edge - bold).max(1.);
    if advance > available {
        glyph["horizontal_scale"] = json!((available / advance).max(0.03125));
    }
}

#[cfg(test)]
#[path = "pj_text_tests.rs"]
mod tests;
