//! Self-authored fixtures. Optional external corpus tests read ignored local
//! reference data at runtime; no upstream or game data is copied into this tree.
use crysirror_core::{
    service::{AssetReader, MemoryAssetReader},
    state::ClientId,
};
use crysirror_resource::{read_all, DecodeContext, DependencyResolver, MemoryKeyProvider};
use std::{collections::BTreeMap, io::Write, sync::Arc};
fn mem(b: Vec<u8>) -> Arc<dyn AssetReader> {
    Arc::new(MemoryAssetReader(Arc::from(b)))
}
fn cx() -> DecodeContext {
    DecodeContext::new(ClientId(91))
}
fn put(b: &mut [u8], at: usize, v: u32) {
    b[at..at + 4].copy_from_slice(&v.to_le_bytes());
}
fn fixed(v: &[u8], n: usize) -> Vec<u8> {
    let mut b = v.to_vec();
    b.resize(n, 0);
    b
}
fn zlib(v: &[u8]) -> Vec<u8> {
    let mut z = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::fast());
    z.write_all(v).unwrap();
    z.finish().unwrap()
}
fn literals(v: &[u8]) -> Vec<u8> {
    v.chunks(8)
        .flat_map(|p| std::iter::once(255).chain(p.iter().copied()))
        .collect()
}
fn extract(id: &str, b: Vec<u8>, cx: &DecodeContext) -> Vec<(String, Vec<u8>)> {
    let format =
        crysirror_formats_arc::legacy_archive(id).unwrap_or_else(|| panic!("missing {id}"));
    let archive = format
        .open(mem(b), cx)
        .unwrap_or_else(|e| panic!("{id} index: {e:#}"));
    let mut out = Vec::new();
    for e in archive.entries() {
        let reader = archive
            .open(e.id, cx)
            .unwrap_or_else(|err| panic!("{id}:{}: {err:#}", e.path));
        out.push((
            e.path.clone(),
            read_all(reader.as_ref(), cx.limits.max_entry_size).unwrap(),
        ));
    }
    assert_eq!(cx.resident_bytes(), 0);
    out
}
fn body(id: &str, b: Vec<u8>) -> Vec<u8> {
    let rows = extract(id, b, &cx());
    assert_eq!(rows.len(), 1);
    rows[0].1.clone()
}
fn profile(c: &mut DecodeContext, id: &str, key: Vec<u8>, options: serde_json::Value) {
    let provider = MemoryKeyProvider::default();
    provider.insert(c.client, "fixture", key).unwrap();
    c.keys = Arc::new(provider);
    c.parameters.insert(id.into(), options);
}
struct Dependencies(BTreeMap<String, Vec<u8>>);
impl DependencyResolver for Dependencies {
    fn open(&self, path: &str) -> anyhow::Result<Arc<dyn AssetReader>> {
        Ok(mem(self
            .0
            .get(path)
            .ok_or(crysirror_core::Error::NotFound)?
            .clone()))
    }
}
fn deps(c: &mut DecodeContext, source: &str, entries: Vec<(&str, Vec<u8>)>) {
    c.source_name = Some(source.into());
    c.resolver = Some(Arc::new(Dependencies(
        entries.into_iter().map(|(p, b)| (p.into(), b)).collect(),
    )));
}
#[test]
fn wad_pac2_and_bsc() {
    let mut b = b"AGAR".to_vec();
    b.extend(1u32.to_le_bytes());
    b.extend(0u32.to_le_bytes());
    b.extend(0u32.to_le_bytes());
    b.extend(1u32.to_le_bytes());
    b.extend(5u32.to_le_bytes());
    b.extend(b"a.txt");
    b.extend(3u64.to_le_bytes());
    b.extend(0u64.to_le_bytes());
    b.extend(1u32.to_le_bytes());
    b.extend(3u32.to_le_bytes());
    b.extend(b"dir");
    b.extend(1u32.to_le_bytes());
    b.extend(5u32.to_le_bytes());
    b.extend(b"a.txt");
    b.push(1);
    b.extend(b"ABC");
    assert_eq!(body("abstraction/wad", b), b"ABC");
    let mut b = fixed(b"PAC2", 12);
    b.extend(b"CCOD");
    b.extend(2u32.to_le_bytes());
    b.extend([0x11, 0x23]);
    b.extend(b"FNUM");
    b.extend(0u32.to_le_bytes());
    b.extend(1u32.to_le_bytes());
    b.extend(b"FILE");
    b.extend(0u32.to_le_bytes());
    b.extend(b"NAME");
    b.extend(6u32.to_le_bytes());
    b.extend(b"a.txt\0");
    b.extend(b"DATA");
    b.extend(3u32.to_le_bytes());
    let at = b.len();
    b.extend(
        b"ABC"
            .iter()
            .enumerate()
            .map(|(i, v)| v ^ [0x11, 0x23][(at + i) % 2]),
    );
    assert_eq!(body("almond-collective/pac2", b), b"ABC");
    let mut b = fixed(b"BSS-Composition", 32);
    b.extend([0; 64]);
    put(&mut b, 32 + 0x36, 3);
    b.extend(b"ABC");
    let out = body("bishop/bsc", b);
    assert_eq!(&out[64..], b"ABC");
}
#[test]
fn amuse_v1_v2_vfs_variants() {
    for ver in [1, 2] {
        let (start, name) = if ver == 1 { (0x3fe, 16) } else { (0x804, 32) };
        let mut b = vec![0; start + name + 8];
        if ver == 1 {
            b[..2].copy_from_slice(&1u16.to_le_bytes());
        } else {
            b[..4].copy_from_slice(b"PAC ");
            put(&mut b, 8, 1);
        }
        b[start..start + 5].copy_from_slice(b"d_a.x");
        put(&mut b, start + name, 3);
        let at = b.len();
        put(&mut b, start + name + 4, at as u32);
        b.extend(b"ABC");
        let rows = extract("amuse-craft/pac", b, &cx());
        assert_eq!(rows[0], ("d/a.x".into(), b"ABC".to_vec()));
    }
    for ver in [0x100u16, 0x101, 0x200] {
        let stride = if ver == 0x200 { 18 } else { 27 };
        let mut b = vec![0; 16 + stride];
        b[..2].copy_from_slice(b"VF");
        b[2..4].copy_from_slice(&ver.to_le_bytes());
        b[4..6].copy_from_slice(&1u16.to_le_bytes());
        b[6..8].copy_from_slice(&(stride as u16).to_le_bytes());
        put(&mut b, 8, stride as u32);
        if ver == 0x200 {
            let at = 16 + stride + 8 + 12;
            put(&mut b, 26, at as u32);
            put(&mut b, 30, 3);
            b.extend([0; 8]);
            for v in "a.txt\0".encode_utf16() {
                b.extend(v.to_le_bytes());
            }
        } else {
            b[16..21].copy_from_slice(b"a.txt");
            let at = b.len();
            put(&mut b, 35, at as u32);
            put(&mut b, 39, 3);
        }
        b.extend(b"ABC");
        assert_eq!(body("aoi/vfs", b), b"ABC");
    }
}
#[test]
fn segmented_blue_bin() {
    let first = zlib(b"AB");
    let second = zlib(b"CDE");
    let mut b = first.clone();
    b.extend(&second);
    let mut t = 1u32.to_le_bytes().to_vec();
    t.extend(2u32.to_le_bytes());
    t.extend(fixed(b"a.bin", 44));
    for (off, stored, orig) in [(0, first.len(), 2), (first.len(), second.len(), 3)] {
        t.extend(0u32.to_le_bytes());
        t.extend((off as u32).to_le_bytes());
        t.extend((stored as u32).to_le_bytes());
        t.extend((orig as u32).to_le_bytes());
    }
    let packed = zlib(&t);
    b.extend(&packed);
    b.extend((t.len() as u32).to_le_bytes());
    b.extend((packed.len() as u32).to_le_bytes());
    assert_eq!(body("bluearrowgarden/bin", b), b"ABCDE");
}
#[test]
fn chanchan_all_variants_int_and_bid() {
    for ver in 1..=3 {
        let mut b = if ver == 1 {
            1u32.to_le_bytes().to_vec()
        } else if ver == 2 {
            [272u32.to_le_bytes(), 1u32.to_le_bytes()].concat()
        } else {
            let mut b = vec![0; 32];
            put(&mut b, 0, 1);
            b
        };
        b.extend(fixed(b"a.txt", 256));
        if ver == 1 {
            b.extend(3u32.to_le_bytes());
            b.extend(b"ABC");
        } else if ver == 2 {
            b.extend(3u32.to_le_bytes());
            b.extend(272u32.to_le_bytes());
            b.extend(b"ABC");
        } else {
            b.extend(40u32.to_le_bytes());
            b.extend(304u32.to_le_bytes());
            b.extend([0; 8]);
            b.extend([0; 16]);
            b.extend(3u32.to_le_bytes());
            b.extend(4u32.to_le_bytes());
            b.extend([0; 12]);
            b.extend(literals(b"ABC"));
        }
        assert_eq!(body("chanchan/dat", b), b"ABC");
    }
    let mut b = b"KIF\0".to_vec();
    b.extend(1u32.to_le_bytes());
    b.extend(fixed(b"a.txt", 64));
    b.extend(80u32.to_le_bytes());
    b.extend(3u32.to_le_bytes());
    b.extend(b"ABC");
    assert_eq!(body("cat-system/int", b), b"ABC");
    let mut b = 32u32.to_le_bytes().to_vec();
    b.extend(0u32.to_le_bytes());
    b.extend(fixed(b"a.txt", 16));
    b.extend(0u32.to_le_bytes());
    b.extend(3u32.to_le_bytes());
    b.extend(b"ABC");
    assert_eq!(body("libido/bid", b), b"ABC");
}
#[test]
fn cronus_plain_and_compressed_index() {
    for compressed in [false, true] {
        let mut t = fixed(b"a.txt", 16);
        t.extend(0u32.to_le_bytes());
        t.extend(3u32.to_le_bytes());
        let stored = if compressed {
            let mut d = literals(&t);
            let key = b"CHERRYSOFT".iter().map(|x| *x as u32).sum::<u32>();
            for (i, v) in d.iter_mut().enumerate() {
                *v ^= key.wrapping_add(i as u32 * (key % 32)) as u8;
            }
            d
        } else {
            t
        };
        let mut b = b"CHERRY PACK 2.0\0".to_vec();
        b.extend((compressed as u32).to_le_bytes());
        b.extend(1u32.to_le_bytes());
        b.extend((28u32 + stored.len() as u32).to_le_bytes());
        b.extend(stored);
        b.extend(b"ABC");
        assert_eq!(body("cronus/pak", b), b"ABC");
    }
}
#[test]
fn pkwv_preserves_upstream_wave_output() {
    let mut b = b"PKWV".to_vec();
    b.extend(1u16.to_le_bytes());
    b.extend(1u16.to_le_bytes());
    b.extend(1u16.to_le_bytes());
    b.extend(1u16.to_le_bytes());
    b.extend(22050u32.to_le_bytes());
    b.extend(22050u32.to_le_bytes());
    b.extend(8u16.to_le_bytes());
    b.extend(1u16.to_le_bytes());
    b.extend([0; 4]);
    b.extend(0u16.to_le_bytes());
    b.extend(fixed(b"a", 10));
    b.extend(3u32.to_le_bytes());
    b.extend(0u64.to_le_bytes());
    b.extend([0, 128, 255]);
    let out = body("crowd/pkwv", b);
    assert_eq!(out.len(), 49);
    assert_eq!(&out[0..4], b"RIFF");
    assert_eq!(u32::from_le_bytes(out[16..20].try_into().unwrap()), 18);
    assert_eq!(&out[46..], [0, 128, 255]);
}
#[test]
fn french_p_mbl_and_mrg() {
    let mut b = 0u32.to_le_bytes().to_vec();
    b.extend((1 ^ 0xe3df59acu32).to_le_bytes());
    b.extend(fixed(b"a.txt", 60).iter().map(|v| v ^ 0x3d));
    b.extend(76u32.to_le_bytes());
    b.extend((3 ^ 0xe3df59acu32).to_le_bytes());
    b.extend(
        b"ABC"
            .iter()
            .enumerate()
            .map(|(i, v)| v ^ b"a.txt"[i].wrapping_add(i as u8 + 3)),
    );
    assert_eq!(body("french-bread/p", b), b"ABC");
    for name in [16usize, 32] {
        let start = if name == 16 { 4 } else { 8 };
        let mut b = vec![0; start];
        put(&mut b, 0, 1);
        if start == 8 {
            put(&mut b, 4, name as u32);
        }
        b.extend(fixed(b"a.txt", name));
        b.extend((start as u32 + name as u32 + 8).to_le_bytes());
        b.extend(3u32.to_le_bytes());
        b.extend(b"ABC");
        assert_eq!(body("ivory/mbl", b), b"ABC");
    }
    for compressed in [false, true] {
        let data = if compressed {
            literals(b"ABC")
        } else {
            b"ABC".to_vec()
        };
        let mut t = vec![0; 64];
        t[..5].copy_from_slice(b"a.txt");
        put(&mut t, 14, 3);
        t[18] = compressed as u8;
        put(&mut t, 28, 80);
        put(&mut t, 60, 80 + data.len() as u32);
        let mut k = 37u8;
        let size = t.len();
        for (i, v) in t.iter_mut().enumerate() {
            *v = (*v ^ k).rotate_right(1);
            k = k.wrapping_add((size - i) as u8);
        }
        let mut b = b"MRG\0".to_vec();
        b.extend(0u32.to_le_bytes());
        b.extend(80u32.to_le_bytes());
        b.extend(1u32.to_le_bytes());
        b.extend(t);
        b.extend(data);
        assert_eq!(body("fc01/mrg", b), b"ABC");
    }
}
#[test]
fn concatenated_gzip_with_names_and_crc_failure() {
    let mut all = Vec::new();
    for (name, data) in [("a.txt", b"ABC".as_slice()), ("b.bin", b"DE")] {
        let mut z = flate2::GzBuilder::new()
            .filename(name)
            .comment("synthetic")
            .write(Vec::new(), flate2::Compression::fast());
        z.write_all(data).unwrap();
        all.extend(z.finish().unwrap());
    }
    let rows = extract("gnu/gzip", all.clone(), &cx());
    assert_eq!(
        rows,
        vec![
            ("a.txt".into(), b"ABC".to_vec()),
            ("b.bin".into(), b"DE".to_vec())
        ]
    );
    let at = all.len() - 8;
    all[at] ^= 1;
    let c = cx();
    let a = crysirror_formats_arc::legacy_archive("gnu/gzip")
        .unwrap()
        .open(mem(all), &c)
        .unwrap();
    assert!(a.open(1, &c).is_err());
}
#[test]
fn malie_plain_libs_nested_paths() {
    let mut b = b"LIBU".to_vec();
    b.extend(0x10000u32.to_le_bytes());
    b.extend(1u32.to_le_bytes());
    b.extend([0; 4]);
    let name = "背景.txt"
        .encode_utf16()
        .flat_map(u16::to_le_bytes)
        .collect::<Vec<_>>();
    b.extend(fixed(&name, 68));
    b.extend(3u32.to_le_bytes());
    b.extend(96u32.to_le_bytes());
    b.extend([0; 4]);
    b.extend(b"ABC");
    let rows = extract("malie/libu", b, &cx());
    assert_eq!(rows[0], ("背景.txt".into(), b"ABC".to_vec()));
    let mut b = b"LIBP".to_vec();
    b.extend(3u32.to_le_bytes());
    b.extend(1u32.to_le_bytes());
    b.extend([0; 4]);
    for (name, flags, off, size) in [("", 0, 1, 1), ("dir", 0, 2, 1), ("a.txt", 0x10000, 0, 3)] {
        b.extend(fixed(name.as_bytes(), 20));
        b.extend((flags as u32).to_le_bytes());
        b.extend((off as u32).to_le_bytes());
        b.extend((size as u32).to_le_bytes());
    }
    b.extend(0u32.to_le_bytes());
    b.resize(4096, 0);
    b.extend(b"ABC");
    let rows = extract("malie/libp", b, &cx());
    assert_eq!(rows[0], ("dir/a.txt".into(), b"ABC".to_vec()));
}
#[test]
fn companion_dsk_eagls_and_dx() {
    let mut c = cx();
    let mut table = 0x08000010u32.to_le_bytes().to_vec();
    table.extend(1u32.to_le_bytes());
    table.extend([0; 8]);
    table.extend(fixed(b"a.txt", 8));
    table.extend(0u32.to_le_bytes());
    table.extend(3u32.to_le_bytes());
    deps(&mut c, "dir/a.DSK", vec![("dir/a.PFT", table)]);
    assert_eq!(extract("abogado/dsk", b"ABC".to_vec(), &c)[0].1, b"ABC");
    let mut table = fixed(b"a.txt", 20);
    table.extend(1234u32.to_le_bytes());
    table.extend(3u32.to_le_bytes());
    table.extend([0; 20]);
    let mut seed = 91u32;
    for v in &mut table {
        seed = seed.wrapping_mul(214013).wrapping_add(2531011);
        *v ^= b"synthetic"[((seed >> 16) & 0x7fff) as usize % 9];
    }
    table.extend(91u32.to_le_bytes());
    let mut c = cx();
    profile(
        &mut c,
        "eagls/pak",
        b"synthetic".to_vec(),
        serde_json::json!({"key_id":"fixture"}),
    );
    deps(&mut c, "dir/a.pak", vec![("dir/a.idx", table)]);
    assert_eq!(extract("eagls/pak", b"ABC".to_vec(), &c)[0].1, b"ABC");
    let mut b = vec![0; 104];
    b[..2].copy_from_slice(b"DX");
    b[2..4].copy_from_slice(&2u16.to_le_bytes());
    put(&mut b, 4, 80);
    put(&mut b, 8, 104);
    put(&mut b, 12, 24);
    put(&mut b, 16, 16);
    put(&mut b, 20, 64);
    b[28..33].copy_from_slice(b"a.txt");
    put(&mut b, 24 + 16 + 32, 0);
    put(&mut b, 24 + 16 + 36, 3);
    put(&mut b, 24 + 16 + 40, u32::MAX);
    put(&mut b, 24 + 64, u32::MAX);
    put(&mut b, 24 + 68, u32::MAX);
    put(&mut b, 24 + 72, 1);
    put(&mut b, 24 + 76, 0);
    b.extend(b"ABC");
    for v in &mut b {
        *v ^= 0x55;
    }
    let mut c = cx();
    profile(
        &mut c,
        "dxlib/dx",
        vec![0x55],
        serde_json::json!({"key_id":"fixture"}),
    );
    assert_eq!(extract("dxlib/dx", b, &c)[0].1, b"ABC");
}
#[test]
fn glib_caller_mapping_and_lpk_filename_keys() {
    let mut t = vec![0; 16 + 24 + 6 + 80];
    t[..4].copy_from_slice(b"CDBD");
    put(&mut t, 4, 1);
    put(&mut t, 8, 30);
    put(&mut t, 16 + 8, u32::MAX);
    put(&mut t, 16 + 12, 0x100);
    put(&mut t, 16 + 20, 80);
    t[40..46].copy_from_slice(b"a.txt\0");
    put(&mut t, 46, 76);
    put(&mut t, 54, 3);
    let body_at = 92 + t.len() as u32;
    put(&mut t, 58, body_at);
    let mut b = fixed(b"GLibArchiveData2.1\0", 92);
    put(&mut b, 84, 92);
    put(&mut b, 88, t.len() as u32);
    b.extend(t);
    b.extend(b"ABC");
    let identity = serde_json::json!({"src":[0,1,2,3],"dst":[0,1,2,3],"funcs":[5,5]});
    let mut c = cx();
    c.parameters.insert(
        "glib/glib2".into(),
        serde_json::json!({"family":"musume","header":identity,"decoders":{"0":identity}}),
    );
    assert_eq!(extract("glib/glib2", b, &c)[0].1, b"ABC");
    let mut t = Vec::new();
    t.extend(1u32.to_le_bytes());
    t.extend([1, b'!', 0]);
    t.extend(8u32.to_le_bytes());
    t.extend([1, b'a', 0, 0, 1, 0, 0, 0]);
    t.push(0);
    t.extend(36u32.to_le_bytes());
    t.extend(4u32.to_le_bytes());
    assert_eq!(t.len(), 28);
    // The key comes from the name in upper case.
    let key2 = (b'X' as u32).rotate_left(7);
    for p in t.chunks_exact_mut(4) {
        let n = u32::from_le_bytes(p.try_into().unwrap()) ^ key2;
        p.copy_from_slice(&n.to_le_bytes());
    }
    let mut b = b"LPK1".to_vec();
    b.extend((28 ^ key2).to_le_bytes());
    b.extend(t);
    b.extend(b"ABC");
    let mut c = cx();
    profile(
        &mut c,
        "lucifen/lpk",
        vec![0; 21],
        serde_json::json!({"key_id":"fixture"}),
    );
    c.source_name = Some("x.lpk".into());
    assert_eq!(extract("lucifen/lpk", b, &c)[0].1, b"!ABC");
}
fn png_pixel(bytes: &[u8]) -> Vec<u8> {
    image::load_from_memory(bytes)
        .unwrap()
        .to_rgba8()
        .into_raw()
}
#[test]
fn image_archives_blue_egr_mca_and_dzi() {
    let mut b = vec![0; 56];
    put(&mut b, 0, 4);
    put(&mut b, 4, 1);
    b[8..10].copy_from_slice(&56u16.to_le_bytes());
    b[10..12].copy_from_slice(&1u16.to_le_bytes());
    b[12..14].copy_from_slice(&1u16.to_le_bytes());
    b[16..20].copy_from_slice(&1f32.to_le_bytes());
    b[20..24].copy_from_slice(&1f32.to_le_bytes());
    b.extend([30, 20, 10, 40]);
    b.extend(b"a.png\0");
    assert_eq!(
        png_pixel(&body("bluearrowgarden/images", b)),
        [10, 20, 30, 40]
    );
    let mut b = vec![0; 12 + 0x574];
    put(&mut b, 0, 1);
    put(&mut b, 4, 1);
    put(&mut b, 8, 1);
    b[13] = 30;
    b[14] = 10;
    b[15] = 20;
    b.push(0);
    assert_eq!(png_pixel(&body("libido/egr", b)), [10, 20, 30, 255]);
    for compressed in [false, true] {
        let plain = [30, 20, 10, 0];
        let mut data = if compressed {
            literals(&plain)
        } else {
            plain.to_vec()
        };
        let mut k = 37u8;
        let n = data.len();
        for (i, v) in data.iter_mut().enumerate() {
            *v = (*v ^ k).rotate_right(1);
            k = k.wrapping_add((n - i) as u8);
        }
        let mut b = vec![0; 72];
        b[..4].copy_from_slice(b"MCA ");
        put(&mut b, 16, 36);
        put(&mut b, 32, 1);
        put(&mut b, 36, 40);
        put(&mut b, 40, compressed as u32);
        put(&mut b, 52, 1);
        put(&mut b, 56, 1);
        put(&mut b, 60, data.len() as u32);
        put(&mut b, 64, 4);
        b.extend(data);
        let mut c = cx();
        profile(
            &mut c,
            "fc01/mca",
            vec![37],
            serde_json::json!({"key_id":"fixture"}),
        );
        assert_eq!(
            png_pixel(&extract("fc01/mca", b, &c)[0].1),
            [10, 20, 30, 255]
        );
    }
    let image = crysirror_image::ImageSurface {
        width: 1,
        height: 1,
        rgba: vec![10, 20, 30, 40],
    };
    let png = crysirror_image::encode_png_uncompressed(&image).unwrap();
    let mut c = cx();
    deps(&mut c, "dir/a.dzi", vec![("dir/tex/block.png", png)]);
    assert_eq!(
        png_pixel(
            &extract(
                "malie/dzi",
                b"DZI\r\n1,1\r\n1\r\n1,1\r\nblock\r\n".to_vec(),
                &c
            )[0]
            .1
        ),
        [10, 20, 30, 40]
    );
}
fn decimal(n: usize) -> Vec<u8> {
    format!("{n:08}")
        .bytes()
        .map(|b| (b - b'0') ^ 127)
        .collect()
}
#[test]
fn cyberworks_appendix_dat_and_profiles() {
    for dep in [false, true] {
        let mut table = Vec::new();
        table.extend((if dep { 23u32 } else { 24 }).to_le_bytes());
        table.extend(7u32.to_le_bytes());
        table.extend(8u32.to_le_bytes());
        table.extend(8u32.to_le_bytes());
        table.extend(0u32.to_le_bytes());
        table.extend(b"w0");
        table.extend(u32::MAX.to_le_bytes());
        table.push(0);
        if !dep {
            table.push(0);
        }
        let packed = literals(&table);
        let mut b = if dep { Vec::new() } else { vec![0; 4] };
        b.extend(decimal(table.len()));
        b.extend(decimal(packed.len()));
        b.extend(packed);
        let mut c = cx();
        let id = if dep {
            "cyberworks/dat"
        } else {
            "cyberworks/appendix"
        };
        if dep {
            c.parameters
                .insert(id.into(), serde_json::json!({"data_files":["data.dat"]}));
            deps(
                &mut c,
                "dir/toc.dat",
                vec![("dir/data.dat", b"12345ABC".to_vec())],
            );
        } else {
            b.extend(b"12345ABC");
        }
        assert_eq!(extract(id, b, &c)[0].1, b"ABC");
    }
}
#[test]
fn noa_raw_and_pe_resource_tree() {
    let mut b = fixed(b"Entis\x1a\0\0\0\x04\0\x02\0\0\0\0ERISA-Archive file", 64);
    let mut t = 1u32.to_le_bytes().to_vec();
    t.extend(3u64.to_le_bytes());
    t.extend(0u32.to_le_bytes());
    t.extend(0u32.to_le_bytes());
    t.extend(66u64.to_le_bytes());
    t.extend([0; 8]);
    t.extend(0u32.to_le_bytes());
    t.extend(6u32.to_le_bytes());
    t.extend(b"a.txt\0");
    assert_eq!(t.len(), 50);
    b.extend(b"DirEntry");
    b.extend((t.len() as u64).to_le_bytes());
    b.extend(t);
    b.extend(b"filedata");
    b.extend(3u64.to_le_bytes());
    b.extend(b"ABC");
    let mut small = cx();
    small.limits.max_entry_size = 2;
    let archive = crysirror_formats_arc::legacy_archive("entis/noa")
        .unwrap()
        .open(mem(b.clone()), &small)
        .unwrap();
    let stream = archive.open(0, &small).unwrap();
    let mut part = [0; 2];
    assert_eq!(stream.read_at(1, &mut part).unwrap(), 2);
    assert_eq!(&part, b"BC");
    assert_eq!(small.resident_bytes(), 0);
    assert_eq!(body("entis/noa", b), b"ABC");
    let mut b = vec![0; 1024];
    b[..2].copy_from_slice(b"MZ");
    put(&mut b, 60, 128);
    b[128..132].copy_from_slice(b"PE\0\0");
    b[134..136].copy_from_slice(&1u16.to_le_bytes());
    b[148..150].copy_from_slice(&224u16.to_le_bytes());
    b[152..154].copy_from_slice(&0x10bu16.to_le_bytes());
    put(&mut b, 152 + 32, 4096);
    put(&mut b, 152 + 36, 512);
    put(&mut b, 152 + 92, 16);
    put(&mut b, 152 + 112, 4096);
    put(&mut b, 152 + 116, 512);
    let at = 152 + 224;
    b[at..at + 5].copy_from_slice(b".rsrc");
    put(&mut b, at + 8, 512);
    put(&mut b, at + 12, 4096);
    put(&mut b, at + 16, 512);
    put(&mut b, at + 20, 512);
    b[512 + 14..512 + 16].copy_from_slice(&1u16.to_le_bytes());
    put(&mut b, 512 + 16, 10);
    put(&mut b, 512 + 20, 24);
    put(&mut b, 512 + 24, 4096 + 40);
    put(&mut b, 512 + 28, 3);
    b[552..555].copy_from_slice(b"ABC");
    b.extend(b"OVERLAY");
    let rows = extract("microsoft/exe", b, &cx());
    assert!(rows.contains(&("RC_DATA".into(), b"ABC".to_vec())));
    assert!(rows.contains(&("extra_data".into(), b"OVERLAY".to_vec())));
}
#[derive(Clone)]
enum UtfValue {
    Num(u64, u8),
    Text(&'static str),
}
fn utf(cols: Vec<(&'static str, UtfValue)>) -> Vec<u8> {
    let mut strings = vec![0];
    let mut descriptors = Vec::new();
    let mut row = Vec::new();
    for (name, value) in cols {
        let name_at = strings.len();
        strings.extend(name.bytes());
        strings.push(0);
        let kind = match &value {
            UtfValue::Num(_, kind) => *kind,
            UtfValue::Text(_) => 10,
        };
        descriptors.push(0x50 | kind);
        descriptors.extend((name_at as u32).to_be_bytes());
        match value {
            UtfValue::Num(v, k) => {
                let n = match k {
                    0 | 1 => 1,
                    2 | 3 => 2,
                    4 | 5 => 4,
                    6 | 7 => 8,
                    _ => panic!(),
                };
                row.extend(&v.to_be_bytes()[8 - n..]);
            }
            UtfValue::Text(v) => {
                let at = strings.len();
                strings.extend(v.bytes());
                strings.push(0);
                row.extend((at as u32).to_be_bytes());
            }
        }
    }
    let rows_at = 32 + descriptors.len();
    let strings_at = rows_at + row.len();
    let len = strings_at + strings.len();
    let mut b = b"@UTF".to_vec();
    b.extend((len as u32 - 8).to_be_bytes());
    b.extend((rows_at as u32 - 8).to_be_bytes());
    b.extend((strings_at as u32 - 8).to_be_bytes());
    b.extend((len as u32 - 8).to_be_bytes());
    b.extend(0u32.to_be_bytes());
    b.extend((descriptors.len() as u16 / 5).to_be_bytes());
    b.extend((row.len() as u16).to_be_bytes());
    b.extend(1u32.to_be_bytes());
    b.extend(descriptors);
    b.extend(row);
    b.extend(strings);
    b
}
fn packet(magic: &[u8], mut b: Vec<u8>, encrypted: bool) -> Vec<u8> {
    if encrypted {
        let mut k = 0x655fu32;
        for v in &mut b {
            *v ^= k as u8;
            k = k.wrapping_mul(0x4115);
        }
    }
    let mut p = magic.to_vec();
    p.extend([0; 4]);
    p.extend((b.len() as u64).to_le_bytes());
    p.extend(b);
    p
}
#[test]
fn cpk_utf_packets_and_crilayla_literals() {
    for compressed in [false, true] {
        let payload = if compressed {
            let mut bits = Vec::new();
            for v in b"CBA" {
                bits.push(false);
                for i in (0..8).rev() {
                    bits.push(v & (1 << i) != 0);
                }
            }
            while bits.len() % 8 != 0 {
                bits.push(false);
            }
            let mut bytes = bits
                .chunks(8)
                .map(|p| p.iter().fold(0u8, |v, b| (v << 1) | u8::from(*b)))
                .collect::<Vec<_>>();
            bytes.reverse();
            let mut p = b"CRILAYLA".to_vec();
            p.extend(3u32.to_le_bytes());
            p.extend((bytes.len() as u32).to_le_bytes());
            p.extend(bytes);
            p.extend(b"PRE");
            p
        } else {
            b"ABC".to_vec()
        };
        let header = utf(vec![
            ("ContentOffset", UtfValue::Num(512, 6)),
            ("TocOffset", UtfValue::Num(256, 6)),
            ("Align", UtfValue::Num(16, 2)),
        ]);
        let toc = utf(vec![
            ("ID", UtfValue::Num(0, 4)),
            ("DirName", UtfValue::Text("dir")),
            ("FileName", UtfValue::Text("a.txt")),
            ("FileOffset", UtfValue::Num(256, 6)),
            ("FileSize", UtfValue::Num(payload.len() as u64, 4)),
        ]);
        let mut b = packet(b"CPK ", header, true);
        b.resize(256, 0);
        b.extend(packet(b"TOC ", toc, false));
        b.resize(512, 0);
        b.extend(payload);
        let out = body("cri/cpk", b);
        assert_eq!(
            out,
            if compressed {
                b"PREABC".as_slice()
            } else {
                b"ABC"
            }
        );
    }
}
#[test]
fn rejects_missing_profiles_bad_tables_and_budgets() {
    for (id, b) in [
        ("almond-collective/pac3", fixed(b"PAC3", 32)),
        ("dxlib/dx", vec![0; 24]),
        ("glib/glib2", vec![0; 92]),
        ("lucifen/lpk", fixed(b"LPK1", 8)),
    ] {
        assert!(crysirror_formats_arc::legacy_archive(id)
            .unwrap()
            .open(mem(b), &cx())
            .is_err());
    }
    let mut b = b"KIF\0".to_vec();
    b.extend(1u32.to_le_bytes());
    b.extend(fixed(b"__key__.dat", 64));
    b.extend([0; 8]);
    assert!(crysirror_formats_arc::legacy_archive("cat-system/int")
        .unwrap()
        .open(mem(b), &cx())
        .is_err());
    let mut c = cx();
    c.limits.max_entries = 0;
    let b = b"PKWV\x01\0\x01\0".to_vec();
    assert!(crysirror_formats_arc::legacy_archive("crowd/pkwv")
        .unwrap()
        .open(mem(b), &c)
        .is_err());
}
#[test]
#[ignore = "reads upstream corpus only from an explicit local runtime path"]
fn upstream_archive_corpus_e() {
    let root = std::env::var("ARC_UNPACKER_REFERENCE")
        .expect("set ARC_UNPACKER_REFERENCE to the ignored pinned source checkout");
    for (id, path) in [
        ("gnu/gzip", "gnu/files/gzip/test.gz"),
        ("french-bread/p", "french_bread/files/p/test-v0.p"),
        ("french-bread/p", "french_bread/files/p/test-v1.p"),
        ("fc01/mrg", "fc01/files/mrg/plain.mrg"),
        ("fc01/mrg", "fc01/files/mrg/compressed.mrg"),
        (
            "cronus/pak",
            "cronus/files/pak/unencrypted-uncompressed.pak",
        ),
        ("cronus/pak", "cronus/files/pak/encrypted-compressed.pak"),
        ("entis/noa", "entis/files/noa/unencrypted.noa"),
    ] {
        let p = std::path::Path::new(&root).join("tests/dec").join(path);
        let bytes = std::fs::read(&p).unwrap_or_else(|e| panic!("{}: {e}", p.display()));
        let mut context = cx();
        if id == "cronus/pak" && path.contains("encrypted-compressed") {
            // The external fixture has two known test files (10 + 26 bytes).
            // Recover this fixture's header mask without embedding title keys.
            let mut keys = Vec::new();
            keys.extend((u32::from_le_bytes(bytes[20..24].try_into().unwrap()) ^ 2).to_le_bytes());
            keys.extend(
                (u32::from_le_bytes(bytes[24..28].try_into().unwrap()) ^ (bytes.len() as u32 - 36))
                    .to_le_bytes(),
            );
            profile(
                &mut context,
                id,
                keys,
                serde_json::json!({"header_key_id":"fixture"}),
            );
        }
        let rows = extract(id, bytes, &context);
        let first = if id == "fc01/mrg" {
            b"123123123 123123123 321".as_slice()
        } else {
            b"1234567890".as_slice()
        };
        let second_name = if matches!(id, "gnu/gzip" | "french-bread/p") {
            "abc.xyz"
        } else {
            "abc.txt"
        };
        assert!(
            rows.iter()
                .any(|(name, data)| name == "123.txt" && data.as_slice() == first),
            "{id}:{path}: first payload"
        );
        assert!(
            rows.iter()
                .any(|(name, data)| name == second_name && data == b"abcdefghijklmnopqrstuvwxyz"),
            "{id}:{path}: second payload"
        );
        if id == "french-bread/p" {
            assert!(rows.iter().any(|(name, data)| name == "big.000"
                && data.len() == 0x3000
                && data.iter().all(|b| *b == 255)));
        }
        eprintln!("{id}:{path}: {} exact files", rows.len());
    }
    let p = std::path::Path::new(&root).join("tests/dec");
    let rows = extract(
        "entis/noa",
        std::fs::read(p.join("entis/files/noa/encrypted-erisan.noa")).unwrap(),
        &cx(),
    );
    assert_eq!(
        rows[0].1,
        std::fs::read(p.join("entis/files/noa/system.inf")).unwrap()
    );
    for (input, prefix, count) in [("BLIN3.MCA", "blin3", 5usize), ("OK.MCA", "ok", 4)] {
        let mut context = cx();
        profile(
            &mut context,
            "fc01/mca",
            vec![209],
            serde_json::json!({"key_id":"fixture"}),
        );
        let rows = extract(
            "fc01/mca",
            std::fs::read(p.join("fc01/files/mca").join(input)).unwrap(),
            &context,
        );
        assert_eq!(rows.len(), count);
        for (i, (_, bytes)) in rows.iter().enumerate() {
            let expected = image::open(
                p.join("fc01/files/mca")
                    .join(format!("{prefix}-out-{i:03}.png")),
            )
            .unwrap()
            .to_rgba8();
            assert_eq!(image::load_from_memory(bytes).unwrap().to_rgba8(), expected);
        }
    }
    let bytes = std::fs::read(p.join("libido/files/egr/test-zlib.EGR")).unwrap();
    let mut raw = Vec::new();
    std::io::Read::read_to_end(
        &mut flate2::read::ZlibDecoder::new(bytes.as_slice()),
        &mut raw,
    )
    .unwrap();
    let rows = extract("libido/egr", raw, &cx());
    for (i, (_, bytes)) in rows.iter().enumerate() {
        let expected = image::open(
            p.join("libido/files/egr")
                .join(format!("Image{i:03}-out.png")),
        )
        .unwrap()
        .to_rgba8();
        assert_eq!(image::load_from_memory(bytes).unwrap().to_rgba8(), expected);
    }
    for (id, path, out) in [(
        "cat-system/hg3",
        "cat_system/files/hg3/Tmic27s_00a.hg3",
        "cat_system/files/hg3/Tmic27s_00a-out.png",
    )] {
        let p = std::path::Path::new(&root).join("tests/dec");
        let actual = extract(id, std::fs::read(p.join(path)).unwrap(), &cx());
        let expected = image::open(p.join(out)).unwrap().to_rgba8();
        let got = image::load_from_memory(&actual[0].1).unwrap().to_rgba8();
        assert_eq!(got.dimensions(), expected.dimensions());
        // The pinned upstream test comparator ignores RGB when both alphas are
        // zero; its HG3 PNG fixture clears those otherwise preserved RGB bytes.
        let mismatches: Vec<_> = got
            .pixels()
            .zip(expected.pixels())
            .enumerate()
            .filter(|(_, (a, b))| a != b && !(a[3] == 0 && b[3] == 0))
            .map(|(i, (a, b))| (i, a.0, b.0))
            .collect();
        assert!(
            mismatches.is_empty(),
            "{id} {path}: {} mismatched pixels; first {:?}",
            mismatches.len(),
            &mismatches[..mismatches.len().min(10)]
        );
    }
}
#[test]
fn hg3_control_planes_canvas_offset() {
    fn chunk(name: &[u8], data: &[u8]) -> Vec<u8> {
        let mut b = name.to_vec();
        b.extend((if name==b"stdinfo\0" {16+data.len()as u32}else{0}).to_le_bytes());
        b.extend((data.len() as u32).to_le_bytes());
        b.extend(data);
        b
    }
    let mut info = Vec::new();
    for n in [1u32, 1, 32, 1, 0, 2, 1] {
        info.extend(n.to_le_bytes());
    }
    let mut bits = vec![1u8, 0, 0, 1, 0, 0, 0, 0, 1, 0, 0];
    while bits.len() % 8 != 0 {
        bits.push(0);
    }
    let ctl = bits
        .chunks(8)
        .map(|b| b.iter().enumerate().fold(0u8, |v, (i, b)| v | (b << i)))
        .collect::<Vec<_>>();
    let data = zlib(&[255; 4]);
    let compressed_ctl = zlib(&ctl);
    let mut image = vec![0; 8];
    image.extend((data.len() as u32).to_le_bytes());
    image.extend(4u32.to_le_bytes());
    image.extend((compressed_ctl.len() as u32).to_le_bytes());
    image.extend((ctl.len() as u32).to_le_bytes());
    image.extend(data);
    image.extend(compressed_ctl);
    let mut b = fixed(b"HG-3", 20);
    b.extend(chunk(b"stdinfo\0", &info));
    b.extend(chunk(b"img0000\0", &image));
    assert_eq!(
        png_pixel(&body("cat-system/hg3", b)),
        [0, 0, 0, 0, 128, 128, 128, 128]
    );
}
#[test]
fn noa_erisan_and_bshf_synthetic_zero_streams() {
    for flags in [0x80000010u32, 0x40000000, 0xc0000010] {
        let mut b = fixed(b"Entis\x1a\0\0\0\x04\0\x02\0\0\0\0ERISA-Archive file", 64);
        let mut t = 1u32.to_le_bytes().to_vec();
        t.extend(32u64.to_le_bytes());
        t.extend(0u32.to_le_bytes());
        t.extend(flags.to_le_bytes());
        t.extend(66u64.to_le_bytes());
        t.extend([0; 8]);
        t.extend(0u32.to_le_bytes());
        t.extend(6u32.to_le_bytes());
        t.extend(b"a.bin\0");
        b.extend(b"DirEntry");
        b.extend((t.len() as u64).to_le_bytes());
        b.extend(t);
        b.extend(b"filedata");
        b.extend(68u64.to_le_bytes());
        b.extend([0; 68]);
        let mut c = cx();
        profile(
            &mut c,
            "entis/noa",
            b"synthetic".to_vec(),
            serde_json::json!({"key_id":"fixture"}),
        );
        assert_eq!(extract("entis/noa", b, &c)[0].1, vec![0; 32]);
    }
}
#[test]
fn unity_nonembedded_assets_v14_v15() {
    for version in [14u32, 15] {
        let mut meta = b"5.0-fixture\0".to_vec();
        meta.extend(0u32.to_le_bytes());
        meta.push(0);
        meta.extend(1u32.to_le_bytes());
        meta.extend(1u32.to_le_bytes());
        meta.extend([0; 16]);
        meta.extend(1u32.to_le_bytes());
        while (meta.len() + 20) % 4 != 0 {
            meta.push(0);
        }
        meta.extend(7u64.to_le_bytes());
        meta.extend(0u32.to_le_bytes());
        meta.extend(3u32.to_le_bytes());
        meta.extend(1u32.to_le_bytes());
        meta.extend(1u16.to_le_bytes());
        meta.extend(0u16.to_le_bytes());
        if version == 15 {
            meta.push(0);
        }
        meta.extend(0u32.to_le_bytes());
        while (meta.len() + 20) % 4 != 0 {
            meta.push(0);
        }
        meta.extend(0u32.to_le_bytes());
        let base = 20 + meta.len();
        let mut b = (meta.len() as u32).to_be_bytes().to_vec();
        b.extend((base as u32 + 3).to_be_bytes());
        b.extend(version.to_be_bytes());
        b.extend((base as u32).to_be_bytes());
        b.extend([0; 4]);
        b.extend(meta);
        b.extend(b"ABC");
        assert_eq!(body("unity/assets", b), b"ABC");
    }
}
fn psb_array(values: &[usize]) -> Vec<u8> {
    let width = if values.iter().any(|n| *n > 255) {
        2
    } else {
        1
    };
    assert!(values.iter().all(|n| *n < 65536));
    let mut b = vec![14];
    b.extend((values.len() as u16).to_le_bytes());
    b.push(12 + width);
    for v in values {
        b.extend(&(*v as u32).to_le_bytes()[..width as usize]);
    }
    b
}
fn psb_names(names: &[&str]) -> Vec<u8> {
    let mut nodes = BTreeMap::<Vec<u8>, (usize, usize)>::new();
    nodes.insert(Vec::new(), (0, 0));
    let mut next = 1;
    for name in names {
        for n in 1..=name.len() {
            let part = name.as_bytes()[..n].to_vec();
            if !nodes.contains_key(&part) {
                let parent = nodes[&part[..n - 1]];
                let position = parent.1 * 256 + part[n - 1] as usize + 1;
                nodes.insert(part, (position, next));
                next += 1;
            }
        }
    }
    let max = nodes.values().map(|p| p.0).max().unwrap() + names.len() + 1;
    let mut a = vec![0; max];
    let mut p = vec![0; max];
    for (part, (index, ordinal)) in &nodes {
        a[*index] = ordinal * 256 + 1;
        if !part.is_empty() {
            p[*index] = nodes[&part[..part.len() - 1]].0;
        }
    }
    let base = max - names.len();
    let mut terms = Vec::new();
    for (i, name) in names.iter().enumerate() {
        p[base + i] = nodes[name.as_bytes()].0;
        terms.push(base + i);
    }
    let mut b = psb_array(&a);
    b.extend(psb_array(&p));
    b.extend(psb_array(&terms));
    b
}
#[test]
fn psb_embedded_png_resources() {
    let png = crysirror_image::encode_png_uncompressed(&crysirror_image::ImageSurface {
        width: 1,
        height: 1,
        rgba: vec![10, 20, 30, 40],
    })
    .unwrap();
    let names = psb_names(&["width", "height", "a.png"]);
    let mut b = fixed(b"PSB\0", 40);
    b[4..6].copy_from_slice(&2u16.to_le_bytes());
    put(&mut b, 12, 40);
    b.extend(names);
    let at = b.len();
    put(&mut b, 16, at as u32);
    b.extend(psb_array(&[]));
    let at = b.len();
    put(&mut b, 20, at as u32);
    put(&mut b, 24, at as u32);
    b.extend(psb_array(&[0]));
    let at = b.len();
    put(&mut b, 28, at as u32);
    b.extend(psb_array(&[png.len()]));
    let at = b.len();
    put(&mut b, 36, at as u32);
    b.push(33);
    b.extend(psb_array(&[0, 1, 2]));
    b.extend(psb_array(&[0, 2, 4]));
    b.extend([5, 1, 5, 1, 25, 0]);
    let at = b.len();
    put(&mut b, 32, at as u32);
    b.extend(png);
    let mut c = cx();
    c.source_name = Some("fixture.psb".into());
    let out = extract("yuzusoft/psb", b, &c);
    assert_eq!(out[0].0, "fixture_a.png");
    assert_eq!(png_pixel(&out[0].1), [10, 20, 30, 40]);
}

fn cyber_table(table: &[u8], digits: usize) -> Vec<u8> {
    let packed = literals(table);
    let mut out = decimal(table.len())[8 - digits..].to_vec();
    out.extend_from_slice(&decimal(packed.len())[8 - digits..]);
    out.extend(packed);
    out
}

fn cyber_context(parts: Vec<(&str, Vec<u8>)>) -> DecodeContext {
    let mut context = cx();
    let paths: Vec<_> = parts.iter().map(|(name, _)| *name).collect();
    context.parameters.insert(
        "cyberworks/dat".into(),
        serde_json::json!({"data_files": paths}),
    );
    deps(&mut context, "Arc01.dat", parts);
    context
}

fn cyber_record(width: u32, id: u32, off: u32, kind: &[u8]) -> Vec<u8> {
    let mut row: Vec<u8> = [width, id, 3, 3, off]
        .into_iter()
        .flat_map(u32::to_le_bytes)
        .collect();
    row.extend(kind);
    row.resize(width as usize + 4, 0xff);
    row
}

#[test]
fn cyberworks_mixed_short_and_split_records() {
    let context = cyber_context(vec![
        ("Arc04.dat", b"ABC".to_vec()),
        ("Arc04a.dat", b"DEF".to_vec()),
        ("Arc04b.dat", b"otherGHI".to_vec()),
    ]);
    let mut table = Vec::new();
    for width in 18..=22 {
        table.extend(cyber_record(width, width, 0, b"a0"));
    }
    table.extend(cyber_record(18, 25, 0, b"a\0"));
    let mut split = cyber_record(23, 35, 5, b"a0");
    *split.last_mut().unwrap() = 2;
    table.extend(split);
    let format = crysirror_formats_arc::legacy_archive("cyberworks/dat").unwrap();
    let archive = format.open(mem(cyber_table(&table, 8)), &context).unwrap();
    assert_eq!(archive.entries().len(), 7);
    for (i, e) in archive.entries().iter().enumerate() {
        assert_eq!(e.metadata["native_type"], if i == 5 { "a" } else { "a0" });
        let file = archive.open(e.id, &context).unwrap();
        assert_eq!(
            read_all(file.as_ref(), 3).unwrap(),
            if i == 6 { b"GHI" } else { b"ABC" }
        );
    }
}

#[test]
fn cyberworks_four_digit_single_type_binary_and_csv() {
    let mut data = b"--ABC".to_vec();
    data.extend(literals(b"DEF"));
    let context = cyber_context(vec![("Arc03.dat", data)]);
    let table = cyber_record(17, 5, 2, b"a");
    assert_eq!(
        extract("cyberworks/dat", cyber_table(&table, 4), &context),
        [("5.dat".to_owned(), b"ABC".to_vec())]
    );
    let text = b"\xef\xbb\xbf000005,3,3,2,a\r\nmenu.src,3,4,5,txt\r\n";
    assert_eq!(
        extract("cyberworks/dat", cyber_table(text, 4), &context),
        [
            ("5.dat".to_owned(), b"ABC".to_vec()),
            ("menu.txt".to_owned(), b"DEF".to_vec())
        ]
    );
}

#[test]
fn cyberworks_rejects_damaged_or_ambiguous_directories() {
    let mut context = cyber_context(vec![("Arc04.dat", b"ABC".to_vec())]);
    let format = crysirror_formats_arc::legacy_archive("cyberworks/dat").unwrap();
    let single = cyber_record(17, 7, 0, b"a");
    let double = cyber_record(18, 7, 0, b"a0");
    let mut truncated = cyber_record(23, 3, 0, b"a0");
    truncated.pop();
    let mut wrong_length = cyber_table(&single, 4);
    wrong_length.push(0);
    for bad in [
        wrong_length,
        cyber_table(&single, 8),
        cyber_table(&double, 4),
        cyber_table(&truncated, 8),
        cyber_table(&cyber_record(23, 3, 0, b"a0"), 8), // absent volume 255
        cyber_table(&cyber_record(24, 1, 0, b"a0"), 8),
        cyber_table(&cyber_record(18, 1, 1, b"a0"), 8),
        cyber_table(&cyber_record(17, 1, u32::MAX, b"a"), 4),
        cyber_table(b"../escape,3,3,0,a", 4),
        cyber_table(b"row,3,3,0,a,x", 4),
        cyber_table(b"row,3,3,0", 4),
        cyber_table(b"row,-1,3,0,a", 4),
        cyber_table(b"row,3,3,1,a", 4),
    ] {
        assert!(format.open(mem(bad), &context).is_err());
    }
    context.limits.max_entries = 1;
    let two = cyber_table(b"0,3,3,0,a\n1,3,3,0,a", 4);
    assert!(format.open(mem(two), &context).is_err());
    context.limits.max_entry_size = 3;
    let large = cyber_table(b"0,4,3,0,a", 4);
    assert!(format.open(mem(large), &context).is_err());
}

#[test]
fn cyberworks_path_table_preserves_id_width_order_and_volume_without_payloads() {
    use crysirror_formats_arc::{CyberworksPathEntry, cyberworks_path_entries};
    let mut table = cyber_record(22, 354, 0, b"h0");
    table.extend(cyber_record(22, 364, 3, b"x0"));
    let mut split = cyber_record(23, 12, 9, b"i0");
    *split.last_mut().unwrap() = 2;
    put(&mut split, 8, 6);
    table.extend(split);
    // Neither the media volume nor a resolver is available to this call.
    let source = mem(cyber_table(&table, 8));
    let paths = cyberworks_path_entries(source.as_ref(), &cx()).unwrap();
    assert_eq!(
        paths,
        [
            CyberworksPathEntry {
                width: 22,
                file_id: 354,
                kind: *b"h0",
                volume: 0,
                offset: 0,
                size: 3,
                stored_size: 3
            },
            CyberworksPathEntry {
                width: 23,
                file_id: 12,
                kind: *b"i0",
                volume: 2,
                offset: 9,
                size: 6,
                stored_size: 3
            },
        ]
    );
    let mut limits = cx();
    limits.limits.max_entries = 2;
    assert!(cyberworks_path_entries(source.as_ref(), &limits).is_err());
    limits = cx();
    limits.limits.max_entry_size = 5;
    assert!(cyberworks_path_entries(source.as_ref(), &limits).is_err());
    limits = cx();
    limits.limits.max_index_size = 12;
    assert!(cyberworks_path_entries(source.as_ref(), &limits).is_err());
}

#[test]
fn cyberworks_path_table_rejects_truncated_volume_and_unsupported_header() {
    use crysirror_formats_arc::cyberworks_path_entries;
    let mut row = cyber_record(23, 1, 0, b"h0");
    *row.last_mut().unwrap() = 0;
    let mut broken = cyber_table(&row, 8);
    // The extent is consistent but the last LZSS literal is absent. A
    // decoder accepting padding would silently invent volume number zero.
    broken.pop();
    let packed = decimal(broken.len() - 16);
    broken[8..16].copy_from_slice(&packed);
    let context = cyber_context(vec![("Arc06.dat", b"ABC".to_vec())]);
    let source = mem(broken);
    assert!(cyberworks_path_entries(source.as_ref(), &context).is_err());
    let format = crysirror_formats_arc::legacy_archive("cyberworks/dat").unwrap();
    assert!(format.open(source, &context).is_err());
    let old = mem(cyber_table(b"5,3,3,0,a", 4));
    assert!(cyberworks_path_entries(old.as_ref(), &context).is_err());
}

#[test]
fn cyberworks_plain_b_images_are_typed_and_pixels_survive_lzss() {
    use crysirror_image::bmp_encode::{BmpDepth, encode_bmp};
    let rgba = [17, 76, 224, 255];
    let png = crysirror_image::encode_png_uncompressed(&crysirror_image::ImageSurface {
        width: 1,
        height: 1,
        rgba: rgba.to_vec(),
    })
    .unwrap();
    let bmp = encode_bmp(1, 1, &rgba, BmpDepth::Bgr24).unwrap();
    for (width, kind, pixels, compressed) in [
        (17, b"b".as_slice(), &bmp, false),
        (22, b"b\0".as_slice(), &png, false),
        (22, b"b\0".as_slice(), &bmp, true),
        (23, b"b\0".as_slice(), &png, true),
        (22, b"b0".as_slice(), &png, false),
        (22, b"n0".as_slice(), &bmp, false),
        (22, b"o0".as_slice(), &png, false),
    ] {
        let data = if compressed {
            literals(pixels)
        } else {
            pixels.to_vec()
        };
        let mut entry = cyber_record(width, 2, 0, kind);
        put(&mut entry, 8, pixels.len() as u32);
        put(&mut entry, 12, data.len() as u32);
        if width == 23 {
            *entry.last_mut().unwrap() = 0;
        }
        let table = cyber_table(&entry, if width == 17 { 4 } else { 8 });
        let context = cyber_context(vec![("Arc05.dat", data)]);
        let files = extract("cyberworks/dat", table, &context);
        assert_eq!(files[0].0, "2.png");
        assert_eq!(png_pixel(&files[0].1), rgba);
    }
    let context = cyber_context(vec![("Arc05.dat", png.clone())]);
    let csv = format!("title.src,{0},{0},0,b", png.len());
    let files = extract("cyberworks/dat", cyber_table(csv.as_bytes(), 4), &context);
    assert_eq!(files, [("title.png".to_owned(), png)]);
}

#[test]
fn cyberworks_ordinary_media_keeps_unknown_bank_slots_and_reads_their_neighbors() {
    let png = crysirror_image::encode_png_uncompressed(&crysirror_image::ImageSurface {
        width: 1,
        height: 1,
        rgba: vec![13, 71, 19, 255],
    })
    .unwrap();
    // Mono, 8 kHz, one 16-bit PCM impulse.
    let mut wave = b"RIFF\x26\0\0\0WAVEfmt \x10\0\0\0\x01\0\x01\0".to_vec();
    wave.extend(8000u32.to_le_bytes());
    wave.extend(16000u32.to_le_bytes());
    wave.extend(b"\x02\0\x10\0data\x02\0\0\0\xff\x7f");
    // The first picture precedes the k0 marker that identifies a mixed table.
    // Native IDs are deliberately sparse and out of order within each bank.
    let members = [
        (37, "b0", "37.png", b"unknown image".as_slice()),
        (92, "k0", "92.dat", b"unknown sound".as_slice()),
        (11, "b0", "11.png", png.as_slice()),
        (18, "k0", "18.dat", wave.as_slice()),
    ];
    for (width, compress) in [(22, false), (23, true)] {
        let mut table = Vec::new();
        let mut volume = vec![0; 7];
        for (id, kind, _, data) in members {
            let stored = if compress {
                literals(data)
            } else {
                data.to_vec()
            };
            let mut row = cyber_record(width, id, volume.len() as u32, kind.as_bytes());
            put(&mut row, 8, data.len() as u32);
            put(&mut row, 12, stored.len() as u32);
            if width == 23 {
                *row.last_mut().unwrap() = 0;
            }
            table.extend(row);
            volume.extend(stored);
        }
        let mut context = cyber_context(vec![("Arc06.dat", volume)]);
        context.parameters.get_mut("cyberworks/dat").unwrap()["ordinary_media"] = true.into();
        let format = crysirror_formats_arc::legacy_archive("cyberworks/dat").unwrap();
        let archive = format.open(mem(cyber_table(&table, 8)), &context).unwrap();
        assert_eq!(archive.entries().len(), members.len());
        for (ordinal, (id, kind, path, data)) in members.into_iter().enumerate() {
            let entry = &archive.entries()[ordinal];
            assert_eq!(entry.id, ordinal as u32);
            assert_eq!(entry.metadata["file_id"], id);
            assert_eq!(entry.metadata["native_type"], kind);
            assert_eq!(entry.path, path);
            assert_eq!(entry.size, data.len() as u64);
            assert_eq!(entry.metadata["unsupported_audio"] == true, id == 92);
            let opened = archive.open(entry.id, &context);
            if ordinal < 2 {
                let error = opened.err().expect("unknown member must fail on open");
                let category = if kind == "b0" { "image" } else { "audio" };
                assert!(
                    error
                        .to_string()
                        .contains(&format!("Cyberworks {category} member"))
                );
            } else {
                let reader = opened.unwrap();
                assert_eq!(read_all(reader.as_ref(), entry.size).unwrap(), data);
            }
        }
        assert_eq!(context.resident_bytes(), 0);
    }
}

#[test]
fn cyberworks_plain_b_rejects_unknown_payload_without_retyping_other_members() {
    let context = cyber_context(vec![("Arc05.dat", b"XYZ".to_vec())]);
    let format = crysirror_formats_arc::legacy_archive("cyberworks/dat").unwrap();
    let table = cyber_table(&cyber_record(22, 0, 0, b"b\0"), 8);
    let error = format.open(mem(table), &context).err().unwrap();
    assert!(
        error
            .to_string()
            .contains("unsupported Cyberworks b image format")
    );
    let table = cyber_table(&cyber_record(22, 0, 0, b"c0"), 8);
    let files = extract("cyberworks/dat", table, &context);
    assert_eq!(files, [("0.dat".to_owned(), b"XYZ".to_vec())]);
}

#[test]
#[ignore = "requires CYBERWORKS_2005_GAME pointing to the original 2005 installation"]
fn cyberworks_installed_2005_directory_and_scenario_boundaries() -> anyhow::Result<()> {
    use anyhow::{Context, ensure};
    use crysirror_formats_arc::cyberworks_path_entries;
    use std::io::Read;

    let root = std::path::PathBuf::from(
        std::env::var_os("CYBERWORKS_2005_GAME").context("CYBERWORKS_2005_GAME")?,
    );
    let read = |name: &str| -> anyhow::Result<Vec<u8>> {
        let mut data = Vec::new();
        let limit = 4 << 20;
        std::fs::File::open(root.join(name))?
            .take(limit + 1)
            .read_to_end(&mut data)?;
        ensure!(data.len() as u64 <= limit, "unexpected 2005 volume size");
        Ok(data)
    };
    // No media volume is opened. Only ordinary path directory metadata
    // and counts of script record kinds are checked.
    let entries = cyberworks_path_entries(mem(read("Arc03.dat")?).as_ref(), &cx())?;
    assert_eq!(entries.len(), 23);
    for (i, entry) in entries.iter().enumerate() {
        assert_eq!((entry.width, entry.volume), (22, 0));
        assert_eq!(entry.file_id, 354 + i as u32);
        assert_eq!(entry.kind, if i < 22 { *b"h0" } else { *b"i0" });
        assert_eq!(entry.offset, 11 * i as u64);
        assert_eq!(entry.size, if i < 22 { 11 } else { 12 });
        assert_eq!(entry.stored_size, entry.size);
    }
    assert!(cyberworks_path_entries(mem(read("Arc02.dat")?).as_ref(), &cx())?.is_empty());
    let context = cyber_context(vec![("Arc04.dat", read("Arc04.dat")?)]);
    let format = crysirror_formats_arc::legacy_archive("cyberworks/dat").unwrap();
    let archive = format.open(mem(read("Arc01.dat")?), &context)?;
    assert_eq!(archive.entries().len(), 359);
    let mut ids = std::collections::BTreeSet::new();
    let mut counts = [0u32; 4];
    for entry in archive
        .entries()
        .iter()
        .filter(|e| e.metadata["native_type"] == "a0")
    {
        let id = entry.metadata["file_id"].as_u64().context("scenario ID")?;
        assert!(ids.insert(id));
        let scene = archive.open(entry.id, &context)?;
        let data = read_all(scene.as_ref(), 128 << 10)?;
        let mut rest = data.as_slice();
        while !rest.is_empty() {
            let (size, body) = rest
                .split_first_chunk::<4>()
                .context("short scenario header")?;
            let length = u32::from_le_bytes(*size) as usize;
            ensure!((1..=1024).contains(&length), "invalid scenario record size");
            let (record, tail) = body
                .split_at_checked(length)
                .context("truncated scenario record")?;
            let tag = match record {
                [b'M', b'#', b'N', ..] => 0,
                [b'M', b'$', b'N', ..] => 1,
                [b'M', b'L', b'N', ..] => 2,
                [b'S', ..] => 3,
                _ => anyhow::bail!("unexpected scenario record kind"),
            };
            counts[tag] += 1;
            rest = tail;
        }
    }
    assert!(ids.into_iter().eq(0u64..126));
    assert_eq!(counts, [42202, 6330, 935, 41000]);
    Ok(())
}
