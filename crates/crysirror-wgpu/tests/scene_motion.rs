// SPDX-License-Identifier: MPL-2.0
use crysirror_core::{service::InputFrame, state::ClientId};
use crysirror_runtime::Runtime;
use crysirror_scene::ServiceBatch;
use crysirror_wgpu::{Gpu, Renderer};
use serde_json::{Value, json};
use std::sync::Arc;

#[test]
#[ignore = "requires a real wgpu adapter"]
fn retained_scene_effects_use_the_previous_and_current_frames_in_order() {
    let root = tempfile::tempdir().unwrap();
    std::fs::create_dir(root.path().join("assets")).unwrap();
    let path = root.path().join("project.json");
    let project = json!({"schema":2,"name":"motion","content_revision":"1","canvas":[16,16],"assets":"assets",
        "clients":[{"name":"app","adapter":"crysirror-script-v1","game":"fixture"}]});
    std::fs::write(&path, project.to_string()).unwrap();
    let mut rt = Runtime::load(&path, &root.path().join("state")).unwrap();
    let gpu = Arc::new(pollster::block_on(Gpu::request(&wgpu::Instance::default(), None)).unwrap());
    let mut renderer = Renderer::new(gpu, wgpu::TextureFormat::Rgba8UnormSrgb);
    let mut capture = |color: [u8; 4], command: Value| {
        let batch: ServiceBatch = serde_json::from_value(json!({"layers":[
            {"op":"put","layer":{"id":1,"rect":[0,0,16,16],"paint":{"kind":"solid","color":color}}},
            command]}))
        .unwrap();
        rt.host.engine.submit(ClientId(1), &batch).unwrap();
        rt.tick(500, InputFrame::default()).unwrap();
        renderer
            .set_engine_frame(rt.host.engine.frame([16, 16]).unwrap())
            .unwrap();
        renderer
            .set_transition(rt.render_transition().unwrap())
            .unwrap();
        renderer
            .capture(&rt.host.scene, &mut rt.assets, [16, 16], [0, 0, 0, 255])
            .unwrap()
    };
    let old = [255, 0, 0, 255];
    let new = [0, 0, 255, 255];
    for effect in [
        json!({"kind":"band_reveal","width":4,"direction":0}),
        json!({"kind":"scene_motion","direction":[1,0],"incoming":true,"outgoing":true}),
        json!({"kind":"camera_hold","amplitude":0,"overscan":0,"negative":true}),
        json!({"kind":"scene_motion","incoming":true,"zoom_percent":100,"fade":true}),
    ] {
        capture(old, json!({"op":"end_transition"}));
        let frame = capture(
            new,
            json!({"op":"transition","transition":{"duration_ms":1000,"effect":effect}}),
        );
        for (x, y, pixel) in frame.enumerate_pixels() {
            let expected = match effect["kind"].as_str().unwrap() {
                "band_reveal" => {
                    if y % 4 < 2 {
                        new
                    } else {
                        old
                    }
                }
                "camera_hold" => [255, 255, 0, 255],
                _ if effect["fade"] == true => [128, 0, 128, 255],
                _ => {
                    if x < 8 {
                        new
                    } else {
                        old
                    }
                }
            };
            assert!(
                pixel
                    .0
                    .iter()
                    .zip(expected)
                    .all(|(a, b)| a.abs_diff(b) <= 1),
                "{effect} {x},{y} {pixel:?} expected {expected:?}"
            );
        }
    }
}
