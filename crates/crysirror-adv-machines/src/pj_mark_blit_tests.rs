// SPDX-License-Identifier: MPL-2.0
use super::*;

fn program(words: &[u32]) -> Result<Mark> {
    let mut bytes = b"ANM1".to_vec();
    for v in [1, 48, 48 + words.len() as u32 * 4] {
        bytes.extend(v.to_le_bytes());
    }
    bytes.extend(b"\x03atlas.epa");
    bytes.resize(48, 0);
    bytes.extend(words.iter().flat_map(|n| n.to_le_bytes()));
    let mut m = Mark::read(&bytes, [24, 10])?;
    m.images()[0].1 = [3, 2];
    if m.needs_blits() {
        let rgba = vec![
            80, 32, 240, 96, 10, 20, 30, 40, 0, 0, 0, 0, 1, 2, 3, 4, 160, 200, 40, 128, 255, 255,
            255, 255,
        ];
        m.raster = Some(Box::new(Raster {
            slot: 0,
            images: vec![Bitmap {
                size: [3, 2],
                rgba: rgba.into(),
            }],
            target: None,
        }));
    }
    Ok(m)
}
fn bytes(m: &Mark) -> &[u8] {
    &m.raster.as_ref().unwrap().target.as_ref().unwrap().1.rgba
}

#[test]
fn pj_mark_blit_41_preserves_destination_and_uses_the_eighth_operand() -> Result<()> {
    for (mode, pixel) in [
        (0, [137, 154, 93, 176]),
        (5, [240, 232, 255, 96]),
        (9, [160, 200, 40, 128]),
        (10, [80, 32, 240, 128]),
        (11, [80, 32, 240, 48]),
        (12, [117, 110, 144, 136]),
    ] {
        let mut m = program(&[
            24, 3, 2, 3, 2, 1, 0, 0, 41, 3, 2, 3, 1, 1, 1, 1, mode, 5, 50, 0,
        ])?;
        assert!(m.valid());
        assert!(m.tick(17));
        assert_eq!(&bytes(&m)[..4], &pixel);
        assert_eq!(&bytes(&m)[4..], &[10, 20, 30, 40]);
        assert_eq!(m.wait_ms, 0);
        let mut layers = Layers::new();
        m.draw(&mut layers);
        assert_eq!(
            layers[&MARK_LAYER]["rect"],
            serde_json::json!([26, 13, 2, 1])
        );
        m.tick(17);
        assert_eq!(m.wait_ms, 50);
    }
    Ok(())
}

#[test]
fn pj_mark_blit_42_continues_in_same_tick_with_snapshot_copy_on_write() -> Result<()> {
    let mut m = program(&[
        6, 3, 0, 0, 2, 1, 0, 0, 42, 3, 1, 0, 1, 1, 1, 1, 10, 5, 20, 0,
    ])?;
    assert!(m.tick(17));
    let frozen = m.clone();
    let mut restored: Mark = serde_json::from_slice(&serde_json::to_vec(&m)?)?;
    assert!(restored.valid());
    for live in [&mut restored, &mut m] {
        assert!(live.tick(17));
        assert_eq!(live.wait_ms, 20);
        assert_eq!(bytes(live), &[80, 32, 240, 96, 10, 20, 30, 128]);
    }
    assert_eq!(bytes(&frozen), &[80, 32, 240, 96, 10, 20, 30, 40]);
    m.reset();
    assert!(m.raster.as_ref().unwrap().target.is_none());
    assert!(m.tick(17));
    assert_eq!(bytes(&m), bytes(&frozen));
    Ok(())
}

#[test]
fn pj_mark_blit_rejects_unknown_missing_or_uninitialized_input() -> Result<()> {
    assert!(program(&[41, 3, 0, 0, 1, 1, 0, 0, 13]).is_err());
    assert!(program(&[42, 3, 0, 0, 1, 1, 0, 0]).is_err());
    assert!(program(&[42, 2, 0, 0, 1, 1, 0, 0, 9]).is_err());
    assert!(!program(&[41, 3, 0, 0, 1, 1, 3, 0, 9])?.valid());
    let mut m = program(&[41, 3, 0, 0, 1, 1, 1, 1, 1])?;
    assert!(m.advance_checked(17, &mut (1, 1), 17).is_err());
    let mut m = program(&[41, 3, 0, 0, 1, 1, 0, 0, 9, 42, 3, 1, 0, 1, 1, 1, 1, 1])?;
    assert!(m.tick(17));
    assert!(m.advance_checked(17, &mut (1, 1), 34).is_err());
    assert_eq!(bytes(&m), &[80, 32, 240, 96]);
    assert!(!program(&[6, 3, 0, 0, 1, 1, 0, 0, 0])?.needs_blits());
    Ok(())
}

#[derive(Default)]
struct Uploads(Vec<Vec<u8>>);
impl crysirror_core::service::FileSystem for Uploads {
    fn read(&mut self, _: ClientId, _: &VfsPath) -> crysirror_core::Result<Vec<u8>> {
        panic!("unexpected texture read during draw")
    }
    fn write_atomic(&mut self, _: ClientId, _: &VfsPath, _: &[u8]) -> crysirror_core::Result<()> {
        panic!("unexpected file write")
    }
}
impl HostServices for Uploads {
    fn now_ms(&self) -> u64 {
        0
    }
    fn submit(
        &mut self,
        _: ClientId,
        _: &[crysirror_core::state::Command],
    ) -> crysirror_core::Result<()> {
        panic!("unexpected submit")
    }
    fn upload_rgba_lease(
        &mut self,
        id: ClientId,
        _: u32,
        w: u32,
        h: u32,
        data: Arc<[u8]>,
    ) -> crysirror_core::Result<VfsPath> {
        assert_eq!(id, ClientId(7));
        assert_eq!([w, h], [1, 1]);
        self.0.push(data.to_vec());
        VfsPath::new(Mount::Asset, &format!("mark-{}.png", self.0.len()))
    }
}
#[test]
fn pj_mark_blit_publishes_rgba_only_on_change_and_retires_previous_lease() -> Result<()> {
    let mut marks = [
        Some(program(&[
            41, 3, 0, 0, 1, 1, 0, 0, 9, 41, 3, 0, 0, 1, 1, 1, 1, 5, 0,
        ])?),
        None,
    ];
    let mut lease = None;
    let mut retire = Vec::new();
    let mut host = Uploads::default();
    for (tick, expected) in [
        (true, "mark-1.png"),
        (false, "mark-1.png"),
        (true, "mark-2.png"),
    ] {
        let m = marks[0].as_mut().unwrap();
        if tick {
            m.tick(17);
        }
        let mut layers = Layers::new();
        m.draw(&mut layers);
        publish_blit(
            &marks,
            &mut layers,
            &mut host,
            ClientId(7),
            &mut lease,
            &mut retire,
        )?;
        let paint = &layers[&MARK_LAYER]["paint"];
        assert_eq!(paint["asset"], expected);
        assert!(paint.get("pj_mark_slot").is_none());
    }
    assert_eq!(host.0, vec![vec![80, 32, 240, 96], vec![240, 232, 255, 96]]);
    publish_blit(
        &marks,
        &mut Layers::new(),
        &mut host,
        ClientId(7),
        &mut lease,
        &mut retire,
    )?;
    assert_eq!(retire, vec!["mark-1.png", "mark-2.png"]);
    assert!(lease.is_none());
    Ok(())
}

#[test]
fn pj_mark_blit_dialects_preserve_their_native_selector_limits() -> Result<()> {
    for mode in [0, 8, 9, 12] {
        let m = program(&[24, 3, 0,0,3,2,0,0,41,3,0,0,3,2,0,0,mode,0])?;
        assert!(m.check_blends(None).is_err());
        assert_eq!(m.check_blends(Some(8)).is_ok(), mode <= 8);
        m.check_blends(Some(12))?;
    }
    Ok(())
}
