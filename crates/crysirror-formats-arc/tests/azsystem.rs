// SPDX-License-Identifier: MPL-2.0
use anyhow::{Context, Result};
use crysirror_core::{service::MemoryAssetReader, state::ClientId};
use crysirror_formats_arc::{images_c, legacy_archive};
use crysirror_image::{DecoderRegistry, ImageDecodeContext};
use crysirror_resource::{DecodeContext, io::read_all};
use std::{io::Write, sync::Arc};

fn sum(bytes: &[u8]) -> [u8; 4] {
    let mut crc = flate2::Crc::new();
    crc.update(bytes);
    crc.sum().to_le_bytes()
}
fn checked(body: Vec<u8>) -> Vec<u8> {
    [&sum(&body)[..], &body].concat()
}
fn words(values: &[u32]) -> Vec<u8> {
    values.iter().flat_map(|v| v.to_le_bytes()).collect()
}
/// A stream of one literal run and then one match.
fn lz(run: &[u8], back: u16, count: u16) -> Vec<u8> {
    let head = words(&[1, 2, run.len() as u32 + 1, run.len() as u32 + u32::from(count)]);
    let mut body = vec![0x40];
    body.extend(((count - 3) << 13 | (back - 1)).to_le_bytes());
    body.push(run.len() as u8 - 1);
    body.extend(run);
    [&sum(&body)[..], &head, &body].concat()
}
fn decode(id: &str, bytes: &[u8]) -> Result<crysirror_image::ImageSurface> {
    images_c::decode(id, bytes, &ImageDecodeContext::new("x", &DecoderRegistry::default()))
}

#[test]
fn pictures_of_both_packings_put_planes_in_order() -> Result<()> {
    let zlib = |bytes: &[u8]| -> Result<Vec<u8>> {
        let mut out = flate2::write::ZlibEncoder::new(vec![], flate2::Compression::default());
        out.write_all(bytes)?;
        Ok(checked(out.finish()?))
    };
    let planes: [Vec<u8>; 4] = [zlib(&[1; 4])?, zlib(&[2; 4])?, zlib(&[3; 4])?, zlib(&[4, 5, 6, 7])?];
    let mut picture = b"CPB\x1a\x01\x20\0\0\x02\0\x02\0\0\0\0\0".to_vec();
    picture.extend(planes.iter().flat_map(|p| (p.len() as u32).to_le_bytes()));
    picture.extend(planes.concat());
    let image = decode("azsystem/cpb", &picture)?;
    assert_eq!(image.rgba, [1, 2, 3, 4, 1, 2, 3, 5, 1, 2, 3, 6, 1, 2, 3, 7]);

    let plane = lz(&[9], 1, 3);
    let mut picture = b"CPB\x1a\x03\x18\0\0\x04\0\x01\0\0\0\0\0".to_vec();
    picture.extend(words(&[plane.len() as u32; 3]));
    picture.extend([0; 4]);
    picture.extend(plane.repeat(3));
    assert_eq!(decode("azsystem/cpb", &picture)?.rgba, [9, 9, 9, 255].repeat(4));
    let last = picture.len() - 1;
    picture[last] ^= 1;
    assert!(decode("azsystem/cpb", &picture).is_err(), "a changed plane fails its checksum");
    Ok(())
}

#[test]
fn typed_pictures_are_whole_pixels_or_blocks() -> Result<()> {
    let zlib = |bytes: &[u8]| -> Result<Vec<u8>> {
        let mut out = flate2::write::ZlibEncoder::new(vec![], flate2::Compression::default());
        out.write_all(bytes)?;
        Ok(out.finish()?)
    };
    let picture = |kind: &[u8; 4], depth: u8, flag: u8, extra: &[u8], data: &[u8]| -> Result<Vec<u8>> {
        let data = zlib(data)?;
        let size = (data.len() as u32).to_le_bytes();
        Ok([&kind[..], &[depth, flag, 2, 0, 2, 0], &size, extra, &data].concat())
    };
    let pixels = [3, 2, 1, 9].repeat(4);
    assert_eq!(decode("azsystem/cpb", &picture(b"TYP1", 32, 0, &[], &pixels)?)?.rgba, [1, 2, 3, 9].repeat(4));
    assert_eq!(decode("azsystem/cpb", &picture(b"TYP1", 24, 0, &[], &pixels)?)?.rgba, [1, 2, 3, 255].repeat(4));
    let mut palette = [0; 1024];
    palette[4..8].copy_from_slice(&[3, 2, 1, 7]);
    assert_eq!(decode("azsystem/cpb", &picture(b"TYP1", 8, 1, &palette, &[1; 4])?)?.rgba, [1, 2, 3, 7].repeat(4));
    assert_eq!(decode("azsystem/cpb", &picture(b"TYP1", 8, 0, &palette, &[1; 4])?)?.rgba, [1, 1, 1, 255].repeat(4));
    // A grey block with a brighter left side.
    let blocks = [[0, 0, 20, 85], [0, 0, 10, 0], [0; 4], [0; 4]].concat();
    let left = [90, 90, 90, 255];
    let right = [30, 30, 30, 255];
    assert_eq!(decode("azsystem/cpb", &picture(b"TYP2", 32, 0, &[], &blocks)?)?.rgba, [left, right, left, right].concat());
    Ok(())
}

#[test]
fn a_wipe_mask_copies_pairs_from_before() -> Result<()> {
    let mut mask = b"MAP\x1a".to_vec();
    mask.extend(words(&[4, 2, 1, 2, 2]));
    // One new pair, itself again, then both pairs from the row above.
    mask.extend([0x3F, 0x01, 0x44, 10, 20]);
    let grey: Vec<u8> = decode("azsystem/map", &mask)?.rgba.iter().step_by(4).copied().collect();
    assert_eq!(grey, [10, 20, 10, 20, 10, 20, 10, 20]);
    Ok(())
}

#[test]
fn an_archive_names_its_files() -> Result<()> {
    let mut entry = words(&[0, 3, 0, 0]);
    entry.extend(b"a.cpb");
    entry.resize(64, 0);
    let body = [&[0, 63][..], &entry].concat();
    let index = [&sum(&body)[..], &words(&[1, 0, 65, 64]), &body].concat();
    let mut file = b"ARC\x1a".to_vec();
    file.extend(words(&[1, 1, index.len() as u32]));
    file.resize(48, 0);
    file.extend(index);
    file.extend(b"xyz");
    let cx = DecodeContext::new(ClientId(1));
    let format = legacy_archive("azsystem/arc").context("format")?;
    let archive = format.open(Arc::new(MemoryAssetReader(file.into())), &cx)?;
    assert_eq!(archive.entries()[0].path, "a.cpb");
    assert_eq!(read_all(archive.open(0, &cx)?.as_ref(), 9)?, b"xyz");
    Ok(())
}

#[cfg(unix)]
#[derive(Debug)]
struct File(std::fs::File);
#[cfg(unix)]
impl crysirror_core::service::AssetReader for File {
    fn len(&self) -> crysirror_core::Result<u64> {
        self.0.metadata().map(|m| m.len()).map_err(|e| crysirror_core::Error::Io(e.to_string()))
    }
    fn read_at(&self, offset: u64, out: &mut [u8]) -> crysirror_core::Result<usize> {
        std::os::unix::fs::FileExt::read_at(&self.0, out, offset).map_err(|e| crysirror_core::Error::Io(e.to_string()))
    }
}

/// Decodes every picture of the game installed at `AZSYSTEM_GAME`.
#[cfg(unix)]
#[test]
#[ignore = "needs an installed game"]
fn every_installed_picture_decodes() -> Result<()> {
    let root = std::env::var("AZSYSTEM_GAME").context("AZSYSTEM_GAME")?;
    let cx = DecodeContext::new(ClientId(1));
    let formats = ["azsystem/arc", "azsystem/arc2"].map(legacy_archive);
    let mut jobs = vec![];
    for file in std::fs::read_dir(root)? {
        let path = file?.path();
        if path.extension().is_some_and(|e| e == "arc") {
            let reader: Arc<dyn crysirror_core::service::AssetReader> = Arc::new(File(std::fs::File::open(&path)?));
            let mut kinds = formats.iter().flatten();
            let format = kinds.find(|f| f.probe(reader.as_ref()).is_ok_and(|p| p.confidence > 0)).context("no format")?;
            let archive: Arc<dyn crysirror_resource::Archive> = format.open(reader, &cx)?.into();
            for entry in archive.entries() {
                let id = match entry.path.rsplit('.').next() {
                    Some("cpb") => "azsystem/cpb",
                    Some("map") => "azsystem/map",
                    _ => continue,
                };
                jobs.push((archive.clone(), entry.id, entry.path.clone(), id));
            }
        }
    }
    assert!(!jobs.is_empty());
    std::thread::scope(|scope| {
        let threads: Vec<_> = (jobs.chunks(jobs.len().div_ceil(8)))
            .map(|jobs| {
                scope.spawn(move || -> Result<()> {
                    let cx = DecodeContext::new(ClientId(1));
                    for (archive, entry, name, id) in jobs {
                        let bytes = read_all(archive.open(*entry, &cx)?.as_ref(), 64 << 20)?;
                        let image = decode(id, &bytes).with_context(|| name.clone())?;
                        if let Ok(dir) = std::env::var("AZSYSTEM_OUT") && *id == "azsystem/map" {
                            image::save_buffer(format!("{dir}/{name}.png"), &image.rgba, image.width, image.height, image::ColorType::Rgba8)?;
                        }
                    }
                    Ok(())
                })
            })
            .collect();
        threads.into_iter().try_for_each(|thread| thread.join().expect("decoder thread"))
    })
}
