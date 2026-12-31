// SPDX-License-Identifier: MPL-2.0
//! Synthetic files with identical geometry and animation across all four
//! X encodings. Construct records directly, independent of the X reader.
use super::*;

struct Binary(Vec<u8>, bool);
impl Binary {
    fn tag(&mut self, t: u16) {
        self.0.extend(t.to_le_bytes())
    }
    fn count(&mut self, n: usize) {
        self.0.extend((n as u32).to_le_bytes());
    }
    fn word(&mut self, name: &str) {
        self.tag(1);
        self.count(name.len());
        self.0.extend(name.as_bytes());
    }
    fn object(&mut self, ty: &str, name: &str) {
        self.word(ty);
        if !name.is_empty() {
            self.word(name);
        }
        self.tag(10);
    }
    fn ints(&mut self, ns: &[u32]) {
        if ns.len() == 1 {
            self.tag(3);
        } else {
            self.tag(6);
            self.count(ns.len());
        }
        for n in ns {
            self.0.extend(n.to_le_bytes());
        }
    }
    fn floats(&mut self, ns: &[f32]) {
        self.tag(7);
        self.count(ns.len());
        for &n in ns {
            if self.1 {
                self.0.extend(f64::from(n).to_le_bytes());
            } else {
                self.0.extend(n.to_le_bytes());
            }
        }
    }
    fn close(&mut self, n: usize) {
        for _ in 0..n {
            self.tag(11);
        }
    }
}
pub(super) fn mesh(wide: bool, texture: Option<&[u8]>) -> Vec<u8> {
    let mut b = Binary(
        if wide {
            b"xof 0303bin 0064".to_vec()
        } else {
            b"xof 0302bin 0032".to_vec()
        },
        wide,
    );
    b.tag(31);
    b.word("Dummy");
    b.tag(10);
    b.tag(5);
    b.0.extend([0x42; 16]);
    b.tag(41);
    b.word("field");
    b.tag(20);
    b.close(1);
    b.object("Frame", "root");
    b.object("FrameTransformMatrix", "");
    b.floats(&[
        1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1., 0., 0., 0., 4., 1.,
    ]);
    b.close(1);
    b.object("Frame", "moving");
    b.object("Mesh", "");
    b.ints(&[3]);
    b.floats(&[-2., 2., 0., 2., 2., 0., 0., -2., 0.]);
    b.ints(&[1, 3, 0, 1, 2]);
    b.object("MeshTextureCoords", "");
    b.ints(&[3]);
    b.floats(&[0., 0., 1., 0., 0.5, 1.]);
    b.close(1);
    b.object("MeshMaterialList", "");
    b.ints(&[1, 1, 0]);
    b.object("Material", "white");
    b.floats(&[1., 1., 1., 1., 0., 0., 0., 0., 0., 0., 0.]);
    if let Some(name) = texture {
        b.object("TextureFilename", "");
        b.tag(2);
        b.count(name.len());
        b.0.extend(name);
        b.tag(20);
        b.close(1);
    }
    b.close(5);
    b.object("AnimTicksPerSecond", "");
    b.ints(&[1000]);
    b.close(1);
    b.object("AnimationSet", "Walk");
    b.object("Animation", "");
    b.tag(10);
    b.word("moving");
    b.close(1);
    b.object("AnimationKey", "");
    b.ints(&[2, 2, 0, 3]);
    b.floats(&[0., 0., 0.]);
    b.ints(&[1000, 3]);
    b.floats(&[2., 0., 0.]);
    b.close(3);
    b.0
}

// A standard final stored DEFLATE block per MSZIP chunk. Split records
// across chunk boundaries, including the binary number lists.
fn compressed(bytes: &[u8]) -> Vec<u8> {
    let mut result = bytes[..16].to_vec();
    result[9..12].copy_from_slice(b"zip");
    result.extend((bytes.len() as u32).to_le_bytes());
    for block in bytes[16..].chunks(59) {
        let len = block.len() as u16;
        result.extend(len.to_le_bytes());
        result.extend((len + 7).to_le_bytes());
        result.extend(b"CK");
        result.push(1);
        result.extend(len.to_le_bytes());
        result.extend((!len).to_le_bytes());
        result.extend(block);
    }
    result
}
fn frames(bytes: &[u8]) -> Result<Vec<(Layers, Vec<u8>)>> {
    let mut s = State::default();
    assert!(matches!(cmd(&mut s, 0x329, &[17, 2])?, Output::LoadMesh));
    s.age.weather.cache(17, Mesh::parse(bytes)?)?;
    cmd(&mut s, 0x33d, &[90, 1, 32])?;
    cmd(&mut s, 0x32d, &[255, 0xffffff])?;
    cmd(&mut s, 0x330, &[7, 2])?;
    cmd(&mut s, 0x332, &[7, 2, 255, 0x125abc])?;
    let mut frames = vec![];
    for dt in [0, 500, 500] {
        s.age.advance_weather(dt);
        let layers = draw(&mut s)?;
        let pixels = image(&layers[&0x7200_0000])?;
        frames.push((layers, pixels));
    }
    Ok(frames)
}

#[test]
fn binary_and_mszip_match_animated_text_projection_and_pixels() -> Result<()> {
    let txt=format!("{X} AnimTicksPerSecond{{1000;}}
    AnimationSet Walk {{ Animation {{ {{moving}} AnimationKey {{ 2;2; 0;3;0;0;0;;,1000;3;2;0;0;;; }} }} }}");
    let expected = frames(txt.as_bytes())?;
    assert_ne!(expected[0].1, expected[1].1);
    assert_eq!(expected[0], expected[2]);
    assert_eq!(frames(&compressed(txt.as_bytes()))?, expected);
    for wide in [false, true] {
        let bin = mesh(wide, None);
        assert_eq!(frames(&bin)?, expected);
        assert_eq!(frames(&compressed(&bin))?, expected);
    }
    Ok(())
}

#[test]
fn binary_texture_name_is_cp932_and_lists_are_bounded() -> Result<()> {
    let name = encoding_rs::SHIFT_JIS.encode("石 壁.BMP").0;
    let data = mesh(false, Some(&name));
    let m = Mesh::parse(&data)?;
    assert_eq!(m.names[&0], "石 壁.BMP");
    assert_eq!(m.local[2].2, Vec2::new(0.5, 1.));
    assert!(Mesh::parse(&data[..data.len() - 1]).is_err());
    let mut zipped = compressed(&data);
    zipped.pop();
    assert!(Mesh::parse(&zipped).is_err());
    for tag in [6u16, 7] {
        let mut broken = b"xof 0303bin 0032".to_vec();
        broken.extend(tag.to_le_bytes());
        broken.extend(u32::MAX.to_le_bytes());
        assert!(Mesh::parse(&broken).is_err());
    }
    Ok(())
}

#[test]
fn named_x_material_binds_all_faces_without_losing_per_face_colour() -> Result<()> {
    let mut b = Binary(b"xof 0303bin 0032".to_vec(), false);
    b.object("Mesh", "square");
    b.ints(&[4]);
    b.floats(&[-2., 2., 4., 2., 2., 4., 2., -2., 4., -2., -2., 4.]);
    b.ints(&[2, 3, 0, 1, 2, 3, 2, 3, 0]);
    b.object("MeshMaterialList", "");
    b.ints(&[1, 1, 0]);
    b.tag(10);
    b.word("gold");
    b.close(3);
    assert!(Mesh::parse(&b.0).is_err());
    b.object("Material", "gold");
    b.floats(&[1., 0.5, 0., 1., 0., 0., 0., 0., 0., 0., 0.]);
    b.close(1);
    let model = Mesh::parse(&b.0)?;
    assert_eq!(model.groups.len(), 1);
    assert_eq!(model.groups[0].faces, 0..2);
    assert_eq!(model.materials[0].0, Vec4::new(1., 0.5, 0., 1.));
    let output = frames(&b.0)?;
    for i in [12 * 32 + 12, 20 * 32 + 20] {
        let pixel = &output[0].1[4 * i..4 * i + 4];
        assert_eq!([pixel[0], pixel[2], pixel[3]], [18, 0, 255]);
        assert_eq!(pixel[1], 45);
    }
    Ok(())
}
