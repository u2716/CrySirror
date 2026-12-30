// SPDX-License-Identifier: MPL-2.0
//! Synthetic, unprotected one-letter b entries in the old CSV layout.
use super::*;
use crysirror_core::{service::MemoryAssetReader, state::ClientId};
use crysirror_resource::{DependencyResolver, read_all};

struct Volume(Arc<dyn AssetReader>);
impl DependencyResolver for Volume {
    fn open(&self, path: &str) -> Result<Arc<dyn AssetReader>> {
        ensure!(path == "Arc05.dat", "unexpected picture volume");
        Ok(self.0.clone())
    }
}

fn literals(data: &[u8]) -> Vec<u8> {
    data.chunks(8)
        .flat_map(|chunk| std::iter::once(255).chain(chunk.iter().copied()))
        .collect()
}

fn picture(stored: &[u8], size: usize) -> Result<Vec<u8>> {
    // Neither neighbour is part of the logical PNG, even on the View path.
    let mut data = b"head".to_vec();
    data.extend_from_slice(stored);
    data.extend_from_slice(b"tail");
    let volume = Volume(Arc::new(MemoryAssetReader(data.into())));
    let mut cx = DecodeContext::new(ClientId(1));
    cx.resolver = Some(Arc::new(volume));
    cx.source_name = Some("Arc02.dat".into());
    cx.parameters.insert(
        "cyberworks/dat".into(),
        serde_json::json!({"data_files":["Arc05.dat"]}),
    );
    let table = format!("7,{size},{},4,b", stored.len());
    let packed = literals(table.as_bytes());
    let mut index: Vec<_> = format!("{:04}{:04}", table.len(), packed.len())
        .bytes()
        .map(|c| (c - b'0') ^ 127)
        .collect();
    index.extend(packed);
    let archive = crate::legacy_archive("cyberworks/dat")
        .unwrap()
        .open(Arc::new(MemoryAssetReader(index.into())), &cx)?;
    let entry = &archive.entries()[0];
    assert_eq!(entry.path, "7.png");
    let image = archive.open(entry.id, &cx)?;
    let png = read_all(image.as_ref(), cx.limits.max_entry_size)?;
    assert_eq!(entry.size, png.len() as u64);
    Ok(png)
}

fn sample() -> Result<Vec<u8>> {
    crysirror_image::encode_png_uncompressed(&crysirror_image::ImageSurface {
        width: 1,
        height: 1,
        rgba: vec![19, 31, 97, 223],
    })
}

#[test]
fn cyberworks_plain_b_wrapper_exposes_only_the_png() -> Result<()> {
    let png = sample()?;
    for declared in [0, png.len() as u32] {
        let mut raw = vec![b'c'];
        raw.extend(declared.to_be_bytes());
        raw.extend_from_slice(&png);
        assert_eq!(picture(&raw, raw.len())?, png);
        let packed = literals(&raw);
        assert!(packed.len() > raw.len());
        assert_eq!(picture(&packed, raw.len())?, png);
        assert!(picture(&packed[..packed.len() - 1], raw.len()).is_err());
    }
    Ok(())
}

#[test]
fn cyberworks_plain_b_wrapper_requires_immediate_png_and_valid_length() -> Result<()> {
    let png = sample()?;
    for prefix in [b"c\0\0\0\x01".as_slice(), b"c\0\0\0\0X", b"X\0\0\0\0"] {
        let data = [prefix, &png].concat();
        assert!(picture(&data, data.len()).is_err());
    }
    assert!(picture(b"c\0", 2).is_err());
    Ok(())
}
