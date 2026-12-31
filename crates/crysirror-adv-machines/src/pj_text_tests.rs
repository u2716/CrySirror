// SPDX-License-Identifier: MPL-2.0
use super::*;

const BOX_AREA: [i32; 9] = [187, 573, 890, 94, 26, 24, 31, 0xabcdef, 5];

#[test]
fn pj_text_reveal_cannot_split_a_command_or_escape() {
    let s = r"\s5World\G102\r\c112233ZZ\\";
    assert_eq!(units(s), 10);
    assert_eq!(prefix(s, 0), "");
    assert_eq!(prefix(s, 1), r"\s5");
    assert_eq!(prefix(s, 2), r"\s5W");
    assert_eq!(prefix(s, 7), r"\s5World\G102");
    assert_eq!(prefix(s, 8), r"\s5World\G102\r\c112233Z");
    assert_eq!(prefix(s, 10), s);
    assert_eq!(prefix(s, usize::MAX), s);
    assert_eq!(prefix(r"日\{本|ほん}語", 2), r"日\{本|ほん}");
    assert_eq!(prefix(r"X\q", 3), r"X\q");
    // A CP932 trail byte 0x5c never introduces an escape.
    let decoded = sjis(&[0x83, 0x5c, b's', b'1']).unwrap();
    assert_eq!(units(&decoded), 3);
}

#[test]
fn pj_text_external_cell_colour_scope_erase_and_ruby() {
    let mut f = Format {
        ruby: Some([12, 8]),
        ..Default::default()
    };
    f.write(&BOX_AREA, r"\s5WM\c1100ffZ");
    assert_eq!(f.cursor, 5);
    assert_eq!(f.cells.len(), 4);
    assert_eq!(f.cells[&0].width, 2);
    assert_eq!(f.cells[&2].glyph["baseline"], json!([24., 26.]));
    assert_eq!(f.cells[&3].glyph["baseline"], json!([36., 26.]));
    assert_eq!(f.cells[&4].glyph["color"], json!([17, 0, 255, 255]));
    f.write(&BOX_AREA, r"\{日|\g2}\S101");
    assert_eq!(f.cells[&5].glyph["color"], json!([0xab, 0xcd, 0xef, 255]));
    assert_eq!(
        f.cells[&5].annotations[0]["character"],
        json!(char::from_u32(inline::EXTERNAL + 2).unwrap())
    );
    let mut f: Format = serde_json::from_slice(&serde_json::to_vec(&f).unwrap()).unwrap();
    f.erase();
    assert_eq!(f.cursor, 7);
    assert!(!f.cells.contains_key(&7));
    assert!(f.valid());
}

#[test]
fn pj_text_proportional_latin_fits_the_native_half_pitch() {
    let mut f = Format {
        edge: Some([0x112233; 4]),
        ..Default::default()
    };
    f.write(&BOX_AREA, "Wi日");
    let mut glyphs = f.paint(&BOX_AREA);
    let g = glyphs["glyphs"].as_array_mut().unwrap();
    assert_eq!(g[0]["cell_width"], 12);
    assert_eq!(g[1]["cell_width"], 12);
    assert!(g[2]["cell_width"].is_null());
    fit(&mut g[0], 20., 12.);
    fit(&mut g[1], 6., 12.);
    assert_eq!(g[0]["horizontal_scale"], 0.5);
    assert!(g[1]["horizontal_scale"].is_null());
    assert_eq!(g[1]["baseline"], json!([12., 26.]));
    assert_eq!(g[2]["baseline"], json!([24., 26.]));
}

#[test]
fn pj_text_inline_number_signed_bank_and_literal_backslash() {
    let vars = BTreeMap::from([(0x10000005, -123), (0x20000005, 456)]);
    assert_eq!(
        expand_numbers(r"\f5/\F5/\f6/\\f5/\g3", &vars).unwrap(),
        r"-123/－１２３/0/\\f5/\g3"
    );
    assert!(expand_numbers(r"\f999999999999999999999", &vars).is_err());
}

#[test]
fn pj_text_pf001_two_strides_exact_alpha_and_bounded_allocation() {
    let mut data = b"PF001fixture".to_vec();
    for v in [2u32, 2, 1, 4, 2] {
        data.extend_from_slice(&v.to_le_bytes());
    }
    // A single-byte glyph precedes the FFxx image: the strides differ.
    data.extend_from_slice(&[b'A', 0, 0, 255, 5, 0xff, 0, 64, 128, 255]);
    let mut sheet = Sheet::decode(&data, 2, 144).unwrap();
    assert_eq!(sheet.dimensions, [6, 6]);
    assert_eq!(&sheet.rgba[56..64], &[255, 255, 255, 0, 255, 255, 255, 64]);
    assert_eq!(
        &sheet.rgba[80..88],
        &[255, 255, 255, 128, 255, 255, 255, 255]
    );
    assert_eq!(sheet.uv.len(), 1);
    let uv = sheet.uv[&0xff05];
    let mut g = json!({"baseline":[3.,9.],"color":[20,40,60,255]});
    bind_image(&mut g, 2, "mask.png", uv);
    assert_eq!(g["image"]["rect"], json!([3., 7., 2, 2]));
    assert_eq!(g["image"]["tint"], g["color"]);
    assert_eq!(
        g["image"]["uv"],
        json!([2f32 / 6., 2f32 / 6., 4f32 / 6., 4f32 / 6.])
    );
    assert!(Sheet::decode(&data, 2, 143).is_err());
    assert!(Sheet::decode(&data, 3, 1024).is_err());
    assert!(Sheet::decode(&data[..data.len() - 1], 2, 1024).is_err());
    let mut fonts = Fonts::default();
    sheet.lease = Some("mask.png".into());
    fonts.sheets.insert(2, sheet);
    let mut retired = Vec::new();
    fonts.retire(&mut retired);
    fonts.retire(&mut retired);
    assert_eq!(retired, vec!["mask.png"]);
}

struct Probe {
    uploads: usize,
    metrics: std::cell::Cell<usize>,
}
impl crysirror_core::service::FileSystem for Probe {
    fn read(&mut self, _: ClientId, _: &VfsPath) -> crysirror_core::Result<Vec<u8>> {
        panic!("frame-time read")
    }
    fn write_atomic(&mut self, _: ClientId, _: &VfsPath, _: &[u8]) -> crysirror_core::Result<()> {
        panic!("frame-time write")
    }
}
impl HostServices for Probe {
    fn submit(
        &mut self,
        _: ClientId,
        _: &[crysirror_core::state::Command],
    ) -> crysirror_core::Result<()> {
        panic!("unexpected submit")
    }
    fn now_ms(&self) -> u64 {
        0
    }
    fn font_metrics(
        &self,
        font: &str,
        sz: f32,
        c: char,
    ) -> crysirror_core::Result<crysirror_core::service::FontMetrics> {
        assert_eq!((font, sz, c), ("default", 26., 'W'));
        self.metrics.set(self.metrics.get() + 1);
        Ok(crysirror_core::service::FontMetrics {
            ascent: 20.,
            descent: -6.,
            advance: 24.,
        })
    }
    fn upload_rgba_lease(
        &mut self,
        _: ClientId,
        _: u32,
        w: u32,
        h: u32,
        data: Arc<[u8]>,
    ) -> crysirror_core::Result<VfsPath> {
        self.uploads += 1;
        assert_eq!((w, h), (30, 30));
        assert_eq!(data[(2 * 30 + 2) * 4 + 3], 71);
        VfsPath::new(Mount::Asset, "synthetic-glyphs.png")
    }
}
#[test]
fn pj_text_publish_missing_external_keeps_cell_and_reuses_lease() {
    let mut data = b"PF001fixture".to_vec();
    for x in [1u32, 26, 13, 676, 338] {
        data.extend_from_slice(&x.to_le_bytes());
    }
    data.extend_from_slice(&0xff05u16.to_le_bytes());
    data.extend_from_slice(&[71u8; 676]);
    let mut fonts = Fonts::default();
    fonts
        .sheets
        .insert(26, Sheet::decode(&data, 26, ATLAS_BUDGET).unwrap());
    let mut host = Probe {
        uploads: 0,
        metrics: std::cell::Cell::new(0),
    };
    let format = Format::default();
    for _ in 0..3 {
        let mut l = json!({"paint":{"text":r"\s51W\G5W"}});
        format.message(&BOX_AREA, &mut l);
        let mut layers = Layers::from([(1502, l)]);
        fonts.finish(&mut host, ClientId(1), &mut layers).unwrap();
        let glyphs = layers[&1502]["paint"]["glyphs"].as_array().unwrap();
        assert_eq!(glyphs.len(), 4);
        assert_eq!(glyphs[0]["crop"], json!([0., 0., 0., 0.]));
        assert_eq!(glyphs[1]["baseline"], json!([24., 26.]));
        assert_eq!(glyphs[1]["horizontal_scale"], 0.5);
        assert_eq!(glyphs[2]["image"]["asset"], "synthetic-glyphs.png");
        assert_eq!(glyphs[2]["image"]["rect"], json!([36., 0., 26, 26]));
        assert_eq!(glyphs[3]["baseline"], json!([60., 26.]));
    }
    assert_eq!(host.uploads, 1);
    assert_eq!(host.metrics.get(), 1);
    let mut retired = Vec::new();
    fonts.retire(&mut retired);
    assert_eq!(retired, vec!["synthetic-glyphs.png"]);
}

#[test]
fn pj_text_backspace_retires_base_but_clear_retires_ruby_too() {
    let mut f = Format {
        ruby: Some([12, 8]),
        ..Default::default()
    };
    f.write(&BOX_AREA, r"\{日|にち}");
    f.erase();
    assert_eq!(f.glyph_count(), 3);
    f.sweep_glyphs();
    assert_eq!(f.glyph_count(), 2);
    let mut layers = Layers::new();
    f.draw(&BOX_AREA, 9, &mut layers);
    assert_eq!(layers[&150009]["paint"]["glyphs"][0]["character"], "に");
    assert_eq!(layers[&150009]["paint"]["glyphs"][1]["character"], "ち");
    f.clear();
    assert_eq!(f.glyph_count(), 2);
    f.sweep_glyphs();
    assert_eq!(f.glyph_count(), 0);
    assert_eq!(f.ruby, Some([12, 8]));
}
