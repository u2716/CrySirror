// SPDX-License-Identifier: MPL-2.0
use super::*;
use age::live::{Motion, Texture};
use crysirror_core::{Result as CoreResult, state::Command};

struct Host;
impl crysirror_core::service::FileSystem for Host {
    fn read(&mut self, _: ClientId, _: &VfsPath) -> CoreResult<Vec<u8>> {
        unreachable!()
    }
    fn write_atomic(&mut self, _: ClientId, _: &VfsPath, _: &[u8]) -> CoreResult<()> {
        unreachable!()
    }
}
impl HostServices for Host {
    fn submit_audio(&mut self, _: ClientId, _: AudioRequest) -> CoreResult<()> {
        unreachable!()
    }
    fn now_ms(&self) -> u64 {
        0
    }
    fn submit(&mut self, _: ClientId, _: &[Command]) -> CoreResult<()> {
        unreachable!()
    }
    fn upload_rgba_lease(
        &mut self,
        _: ClientId,
        id: u32,
        w: u32,
        h: u32,
        rgba: Arc<[u8]>,
    ) -> CoreResult<VfsPath> {
        assert_eq!((id, w, h), (0x59000002, 1, 1));
        assert_eq!(&*rgba, &[200, 100, 32, 255]);
        VfsPath::new(Mount::Asset, "live/2.png")
    }
}

// Minimal v11 MOC. One P-driven triangle, two poses, texture #2.
fn moc() -> Vec<u8> {
    let mut b = b"moc\x0b".to_vec();
    fn ints(b: &mut Vec<u8>, vs: &[i32]) {
        for v in vs {
            b.extend(v.to_be_bytes());
        }
    }
    fn floats(b: &mut Vec<u8>, vs: &[f32]) {
        for v in vs {
            b.extend(v.to_be_bytes());
        }
    }
    b.extend([129, 8, 129, 9, 15, 1, 129, 3]);
    floats(&mut b, &[0., 1., 0.]);
    b.extend([
        1, 1, b'P', 15, 1, 129, 5, 64, 1, 1, b'F', 15, 0, 15, 1, 70, 1, 1, b'M', 0,
    ]);
    b.extend([66, 15, 1, 67, 1, 1, b'P']);
    ints(&mut b, &[2]);
    b.extend([27, 2]);
    floats(&mut b, &[0., 1.]);
    ints(&mut b, &[0]);
    b.push(2);
    ints(&mut b, &[0, 0]);
    b.push(2);
    floats(&mut b, &[1., 1.]);
    b.push(0);
    ints(&mut b, &[2, 3, 1]);
    b.extend([16, 3]);
    ints(&mut b, &[0, 1, 2]);
    b.extend([15, 2, 27, 6]);
    floats(&mut b, &[0., 0., 10., 0., 0., 10.]);
    b.extend([27, 6]);
    floats(&mut b, &[10., 0., 20., 0., 10., 10.]);
    b.extend([27, 6]);
    floats(&mut b, &[0., 0., 1., 0., 0., 1.]);
    ints(&mut b, &[32, 100, 60]);
    b.extend([136; 4]);
    b
}
fn entry(file: u32) -> Motion {
    Motion {
        file,
        id: file,
        second: false,
        looping: true,
        fade_in: Some(0),
        fade_out: Some(0),
        start: 0,
        drawn: None,
        end: None,
        requested_fade: None,
        c3_start: None,
        c3_end: None,
    }
}
fn source() -> Live {
    let mut live = Live::default();
    let s = live.slots.entry(0).or_default();
    s.file = 17;
    s.textures.insert(
        2,
        Texture {
            file: 18,
            rgb: [1., 0.5, 0.],
        },
    );
    s.parts.insert("F".into(), 0.5);
    s.motions.push(entry(19));
    live.objects.entry(20).or_default().slot = Some(0);
    live
}
fn upload(r: &mut Runtime, l: &Live) -> Result<()> {
    let png = crysirror_image::encode_png_pixels(1, 1, &[200, 100, 32, 255])?;
    for (request, data) in [
        (
            Load::Model {
                cubism3: false,
                slot: 0,
                file: 17,
            },
            moc(),
        ),
        (
            Load::Texture {
                cubism3: false,
                slot: 0,
                file: 18,
                number: 2,
            },
            png,
        ),
        (
            Load::Motion {
                cubism3: false,
                slot: 0,
                file: 19,
            },
            b"$fps=10\r\n$fadein=1000\r\nP=0,0.25,1\nVISIBLE:F=0\nLAYOUT:X=40".to_vec(),
        ),
    ] {
        assert_eq!(r.missing(l), Some(request));
        r.apply(
            &mut Host,
            ClientId(1),
            l,
            decode(request, &data)?,
            &mut vec![],
        )?;
    }
    assert_eq!(r.missing(l), None);
    Ok(())
}
fn frame(r: &mut Runtime, l: &mut Live, t: u64) -> Result<PuppetFrame> {
    let mut layers = Layers::default();
    l.now = t;
    r.draw(l, &mut layers, [320, 200], [320, 200], None)?;
    let layer = &layers[&0x58000000];
    assert_eq!(layer["order"], json!([20, -6]));
    Ok(serde_json::from_value(layer["paint"]["frame"].clone())?)
}
#[test]
fn age_live2d_mesh_motion_projection_and_pose_restore() -> Result<()> {
    let mut r = Runtime::default();
    let mut live = source();
    upload(&mut r, &live)?;
    let mut layers = Layers::default();
    live.now = 450;
    r.draw(
        &mut live,
        &mut layers,
        [320, 200],
        [320, 200],
        Some((0, 20)),
    )?;
    assert!(layers.is_empty());
    assert_eq!(live.slots[&0].motions[0].drawn, None);
    let f = frame(&mut r, &mut live, 500)?;
    assert_eq!(f.textures, ["live/2.png"]);
    let p = &f.parts[0];
    assert_eq!(p.texture, 0);
    assert_eq!(p.positions, [[110., 140.], [120., 140.], [110., 150.]]);
    assert_eq!(p.indices, [0, 1, 2]);
    assert_eq!(p.uvs, [[0., 0.], [1., 0.], [0., 1.]]);
    assert_eq!(p.colors[0], [1., 127. / 255., 0., 127. / 255.]);
    assert_eq!(
        frame(&mut r, &mut live, 550)?.parts[0].positions[0],
        [111.25, 140.]
    );
    // Between .25 and 1 the jump exceeds 40% of the range.
    assert_eq!(
        frame(&mut r, &mut live, 650)?.parts[0].positions[0],
        [112.5, 140.]
    );
    assert!(live.slots[&0].pose.contains_key("VISIBLE:F"));
    assert!(!live.slots[&0].pose.contains_key("LAYOUT:X"));
    let mut restored: Live = serde_json::from_slice(&serde_json::to_vec(&live)?)?;
    let mut other = Runtime::default();
    upload(&mut other, &restored)?;
    assert_eq!(
        frame(&mut other, &mut restored, 800)?.parts[0].positions[0],
        [120., 140.]
    );
    assert_eq!(
        frame(&mut other, &mut restored, 800)?.parts[0].positions[0],
        [110., 140.]
    );
    Ok(())
}
#[test]
fn age_live2d_crossfade_order_deadline_and_persistent_final_pose() -> Result<()> {
    let mut live = source();
    let s = live.slots.get_mut(&0).unwrap();
    let mut m = Model2::new(Arc::new(Moc2::parse(&moc())?));
    let tracks = BTreeMap::from([
        (19, motion::Data::parse(b"$fps=10\nP=1,1,1,1,1")?),
        (20, motion::Data::parse(b"$fps=10\n$fadein:P=100\nP=0")?),
    ]);
    s.motions[0].fade_out = Some(300);
    motion::sample(&mut m, &tracks, s, 10)?;
    assert_eq!(m.param(0), 1.);
    s.motions.push(Motion {
        second: true,
        looping: false,
        start: 20,
        ..entry(20)
    });
    motion::sample(&mut m, &tracks, s, 20)?;
    assert_eq!(m.param(0), 1.);
    motion::sample(&mut m, &tracks, s, 70)?;
    assert!((m.param(0) - 0.5).abs() < 0.001);
    motion::sample(&mut m, &tracks, s, 120)?;
    assert_eq!(m.param(0), 0.);
    assert_eq!(s.motions.len(), 1);
    assert_eq!(s.motions[0].end, Some(320));
    motion::sample(&mut m, &tracks, s, 321)?;
    assert!(s.motions.is_empty());
    assert_eq!(s.pose["P"], 0.);
    Ok(())
}
#[test]
fn age_live2d_retains_shown_lease_across_slot_replacement() -> Result<()> {
    let mut live = source();
    let mut r = Runtime::default();
    upload(&mut r, &live)?;
    let mut shown = Layers::default();
    r.draw(&mut live, &mut shown, [320, 200], [320, 200], None)?;
    live.slots.get_mut(&0).unwrap().serial += 1;
    let mut retired = Vec::new();
    r.sync(&live, &mut retired);
    assert_eq!(
        r.missing(&live),
        Some(Load::Model {
            cubism3: false,
            slot: 0,
            file: 17
        })
    );
    r.collect(&shown, &mut retired);
    assert!(retired.is_empty());
    shown.clear();
    r.collect(&shown, &mut retired);
    r.clear(&mut retired);
    assert_eq!(retired, ["live/2.png"]);
    Ok(())
}
#[test]
fn age_live2d_rejects_wrong_resource_kinds() {
    assert!(
        decode(
            Load::Model {
                cubism3: false,
                slot: 0,
                file: 1
            },
            b"MOC3"
        )
        .is_err()
    );
    assert!(
        decode(
            Load::Texture {
                cubism3: false,
                slot: 0,
                file: 2,
                number: 1
            },
            &moc()
        )
        .is_err()
    );
    assert!(
        decode(
            Load::Motion {
                cubism3: false,
                slot: 0,
                file: 3
            },
            b"# comment\n$fps=30"
        )
        .is_err()
    );
    assert!(
        decode(
            Load::Motion {
                cubism3: false,
                slot: 0,
                file: 3
            },
            b"P=1e10"
        )
        .is_err()
    );
}

// An independent little-endian v2 MOC3: one additive, double-sided
// triangle with two keyforms. ID and section payloads are original.
fn moc3() -> Vec<u8> {
    let mut b = vec![0u8; 0x2c0];
    b[..5].copy_from_slice(b"MOC3\x02");
    fn section(b: &mut Vec<u8>, n: usize, data: &[u8]) {
        let pos = 0x40 + n * 4;
        let offset = b.len() as u32;
        b[pos..pos + 4].copy_from_slice(&offset.to_le_bytes());
        b.extend(data);
        b.resize(b.len().next_multiple_of(4), 0);
    }
    fn ints(b: &mut Vec<u8>, n: usize, data: &[i32]) {
        section(
            b,
            n,
            &data
                .iter()
                .flat_map(|v| v.to_le_bytes())
                .collect::<Vec<_>>(),
        )
    }
    fn floats(b: &mut Vec<u8>, n: usize, data: &[f32]) {
        section(
            b,
            n,
            &data
                .iter()
                .flat_map(|v| v.to_le_bytes())
                .collect::<Vec<_>>(),
        )
    }
    ints(
        &mut b,
        0,
        &[
            0, 0, 0, 0, 1, 1, 0, 0, 0, 2, 12, 1, 1, 1, 2, 6, 3, 0, 0, 0, 0, 0, 0,
        ],
    );
    floats(&mut b, 1, &[200., 160., 100., 320., 200., 0.]);
    let mut id = [0; 64];
    id[0] = b'M';
    section(&mut b, 33, &id);
    for (i, v) in [0, 0, 2, 1, 1, -1, -1, 2, 5, 3, 0, 0, 3, -1, 0]
        .into_iter()
        .enumerate()
    {
        ints(&mut b, 34 + i, &[v]);
    }
    id[0] = b'P';
    section(&mut b, 50, &id);
    floats(&mut b, 51, &[1.]);
    for (i, v) in [0, 0, 0, 3, 0, 1].into_iter().enumerate() {
        ints(&mut b, 52 + i, &[v]);
    }
    floats(&mut b, 68, &[1., 0.5]);
    floats(&mut b, 69, &[0., 0.]);
    ints(&mut b, 70, &[0, 6]);
    floats(
        &mut b,
        71,
        &[0., 0., 0.25, 0., 0., 0.25, 0.5, 0., 0.75, 0., 0.5, 0.25],
    );
    for (i, v) in [0, 0, 1, 0, 2].into_iter().enumerate() {
        ints(&mut b, 72 + i, &[v]);
    }
    floats(&mut b, 77, &[0., 1.]);
    floats(&mut b, 78, &[0., 0., 1., 0., 0., 1.]);
    section(&mut b, 79, &[0, 0, 1, 0, 2, 0]);
    b.resize(b.len().next_multiple_of(64), 0);
    b
}

#[test]
fn age_live2d_moc3_first_draw_then_hidden_motion_and_two_draw_release() -> Result<()> {
    let mut l = source();
    let slot = l.slots.get_mut(&0).unwrap();
    slot.cubism3 = true;
    slot.rgb = [0.25, 0.5, 1.];
    slot.held[0] = Some(slot.motions[0]);
    let mut r = Runtime::default();
    for bytes in [
        moc3(),
        crysirror_image::encode_png_pixels(1,1,&[200,100,32,255])?,
        br#"{"Meta":{"Duration":1,"CurveCount":1},"Curves":[{"Target":"Parameter","Id":"P","Segments":[0,1,0,1,0]}]}"#.to_vec(),
    ]{
        let request=r.missing(&l).unwrap();
        r.apply(&mut Host,ClientId(1),&l,decode(request,&bytes)?,&mut vec![])?;
    }
    assert!(r.missing(&l).is_none());
    l.now = 500;
    r.update(&mut l)?;
    assert!(!l.slots[&0].activated);
    let first = frame(&mut r, &mut l, 500)?;
    let p = &first.parts[0];
    assert_eq!(p.positions, [[160., 100.], [210., 100.], [160., 150.]]);
    assert_eq!(p.colors[0], [0.25, 0.5, 1., 1.]);
    assert_eq!(p.uvs, [[0., 0.], [1., 0.], [0., 1.]]);
    assert_eq!(p.indices, [2, 1, 0]);
    assert_eq!(p.blend, crysirror_puppet::PartBlend::Add);
    let o = l.objects.remove(&20).unwrap();
    l.now = 516;
    r.update(&mut l)?;
    assert_eq!(l.slots[&0].pose["P"], 1.);
    l.now = 1016;
    r.update(&mut l)?;
    l.objects.insert(20, o);
    let f = frame(&mut r, &mut l, 1016)?;
    assert!((f.parts[0].positions[0][0] - 210.).abs() < 0.001);
    assert!((f.parts[0].colors[0][3] - 0.75).abs() < 0.001);
    l.slots.get_mut(&0).unwrap().release = 2;
    for remaining in [1, 0] {
        let mut layers = Layers::default();
        r.draw(&mut l, &mut layers, [320, 200], [320, 200], None)?;
        assert!(layers.is_empty());
        assert_eq!(l.slots.get(&0).map_or(0, |s| s.release), remaining);
    }
    assert!(!l.slots.contains_key(&0));
    Ok(())
}

#[test]
fn age_live2d_moc3_rejects_later_core_and_unaligned_size() {
    let mut data = moc3();
    data[4] = 4;
    assert!(cubism::model(&data).is_err());
    data[4] = 2;
    data.pop();
    assert!(cubism::model(&data).is_err());
}
