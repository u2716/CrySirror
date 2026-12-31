// SPDX-License-Identifier: MPL-2.0
use super::*;
use crysirror_core::{Result as CoreResult, service::HostServices, state::Command};

#[derive(Default)]
struct Probe(Vec<Arc<[u8]>>);
impl crysirror_core::service::FileSystem for Probe {
    fn read(&mut self, _: ClientId, _: &VfsPath) -> CoreResult<Vec<u8>> {
        unreachable!()
    }
    fn write_atomic(&mut self, _: ClientId, _: &VfsPath, _: &[u8]) -> CoreResult<()> {
        unreachable!()
    }
}
impl HostServices for Probe {
    fn submit(&mut self, _: ClientId, _: &[Command]) -> CoreResult<()> {
        unreachable!()
    }
    fn now_ms(&self) -> u64 {
        0
    }
    fn upload_rgba_lease(
        &mut self,
        _: ClientId,
        id: u32,
        w: u32,
        h: u32,
        rgba: Arc<[u8]>,
    ) -> CoreResult<VfsPath> {
        assert_eq!(
            (id, w, h, rgba.len()),
            (0x54600007, 128, 256, 128 * 256 * 4)
        );
        self.0.push(rgba);
        VfsPath::new(Mount::Asset, &format!("noise/{}.png", self.0.len()))
    }
}
fn prepare(s: &mut State, h: &mut Probe, retire: &mut Vec<String>) -> Result<()> {
    s.neko.prepare_entry_maps(h, ClientId(7), retire, &s.scene)
}

#[test]
fn native_displacement_bytes_axes_and_replay() -> Result<()> {
    for (selector, axis, first) in [
        (42, 0, [144, 143, 142, 141, 140, 139]),
        (43, 1, [116, 115, 114, 113, 112, 138]),
    ] {
        let mut s = State::default();
        let mut h = Probe::default();
        let mut retired = vec![];
        run(
            &mut s,
            111,
            16,
            &[0, 0, 0, 7, 1, selector, 400, 1, 1],
            "sprite.bmp",
        )?;
        prepare(&mut s, &mut h, &mut retired)?;
        assert!(h.0.is_empty());
        assert_eq!(draw(&s)[&100009]["paint"]["tint"][3], 0);
        for _ in 0..6 {
            s.neko.advance(&mut s.scene, 17);
        }
        prepare(&mut s, &mut h, &mut retired)?;
        prepare(&mut s, &mut h, &mut retired)?;
        assert_eq!(h.0.len(), 1);
        // With seed 1, at phase 128, 42 skips 13 of radius 29.
        // 43 skips 28 of radius 16, then starts a run of radius 10.
        for (i, expected) in first.into_iter().enumerate() {
            let mut texel = [128; 4];
            texel[axis] = expected;
            assert_eq!(&h.0[0][i * 4..i * 4 + 4], &texel);
        }
        let layer = draw(&s).remove(&100009).unwrap();
        assert_eq!(layer["paint"]["tint"][3], 255);
        let spec: crysirror_scene::LayerSpec = serde_json::from_value(layer.clone())?;
        spec.filter.as_ref().unwrap().validate()?;
        let p = &layer["filter"]["program"];
        assert_eq!(p["images"], json!(["noise/1.png"]));
        assert_eq!(p["nearest"], true);
        let dims = [128., 101.];
        assert_eq!(
            p["params"],
            json!([100. / dims[axis], dims[1 - axis] / 256., axis as f32, 0.].map(f32::to_bits))
        );

        let snapshot = serde_json::to_vec(&s.neko)?;
        assert!(!String::from_utf8_lossy(&snapshot).contains("noise/1.png"));
        s.neko.advance(&mut s.scene, 17);
        prepare(&mut s, &mut h, &mut retired)?;
        assert_ne!(h.0[0], h.0[1]);
        s.neko.discard_entry_maps(&mut retired);
        assert_eq!(retired, ["noise/1.png", "noise/2.png"]);
        s.neko = serde_json::from_slice(&snapshot)?;
        assert!(s.neko.scene_valid());
        prepare(&mut s, &mut h, &mut retired)?;
        assert_eq!(h.0[0], h.0[2]);
        s.neko.advance(&mut s.scene, 17);
        prepare(&mut s, &mut h, &mut retired)?;
        assert_eq!(h.0[1], h.0[3]);
        for _ in 0..5 {
            s.neko.advance(&mut s.scene, 17);
        }
        prepare(&mut s, &mut h, &mut retired)?;
        assert!(draw(&s)[&100009]["filter"].is_null());
        assert_eq!(h.0.len(), 4);
    }
    Ok(())
}

#[test]
fn outgoing_noise_lease_survives_replacement_and_expires_after_transition() -> Result<()> {
    let mut s = State::default();
    let mut h = Probe::default();
    let mut retired = vec![];
    run(
        &mut s,
        111,
        16,
        &[0, 0, 0, 7, 1, 42, 400, 1, 1],
        "sprite.bmp",
    )?;
    s.neko.advance(&mut s.scene, 17);
    prepare(&mut s, &mut h, &mut retired)?;
    let shown = draw(&s);
    s.neko.release_active();
    run(&mut s, 111, 92, &[0, 0, 0, 7], "next.bmp")?;
    prepare(&mut s, &mut h, &mut retired)?;
    s.neko.media_transition(&mut s.scene, 1, 200, &shown);
    prepare(&mut s, &mut h, &mut retired)?;
    assert!(s.neko.frozen_entry_maps());
    s.scene.animate(100);
    prepare(&mut s, &mut h, &mut retired)?;
    assert!(retired.is_empty());
    s.scene.animate(100);
    prepare(&mut s, &mut h, &mut retired)?;
    assert_eq!(retired, ["noise/1.png"]);
    assert!(!s.neko.frozen_entry_maps());
    Ok(())
}
