// SPDX-License-Identifier: MPL-2.0
use crysirror_core::state::ClientId;
use crysirror_scene::layer::{BYTE_RULE_TRANSITION_CODE, LayerCommand, LayerSystem};
use serde_json::json;

#[test]
fn integer_percent_clock_keeps_two_truncations_and_mask_dependency() {
    let mut layers = LayerSystem::default();
    let command: LayerCommand = serde_json::from_value(json!({
        "op":"transition","transition":{"duration_ms":1000,"effect":{
            "kind":"percent_rule","asset":"trans/rule.png","feather":64,"per_channel":false
        }}
    }))
    .unwrap();
    layers
        .apply_batch(ClientId(3), std::slice::from_ref(&command))
        .unwrap();
    let mut paths = vec![];
    layers.visit_image_dependencies(&mut |client, path| paths.push((client, path.to_owned())));
    assert_eq!(paths, [(ClientId(3), "trans/rule.png".to_owned())]);
    let mut previous = 0;
    for (dt, phase, odd) in [(9, 0, 1), (1, 3, 0), (499, 160, 1), (490, 316, 0)] {
        layers.tick(dt);
        let frame = layers.transition_frame().unwrap();
        assert_eq!(frame.code, BYTE_RULE_TRANSITION_CODE);
        assert_eq!(frame.mask.as_deref(), Some("trans/rule.png"));
        assert_eq!(frame.options[..6], [phase, odd, 3, 64, previous, 1]);
        previous = phase;
        // Repainting and a save round trip cannot consume the next field.
        layers = serde_json::from_slice(&serde_json::to_vec(&layers).unwrap()).unwrap();
        layers.tick(0);
        assert_eq!(layers.transition_frame().unwrap(), frame);
    }
    layers.tick(1);
    assert!(layers.transition_frame().is_none());
    layers.apply_batch(ClientId(3), &[command]).unwrap();
    assert_eq!(
        layers.transition_frame().unwrap().options[..6],
        [0, 1, 3, 64, 0, 0]
    );
}

#[test]
fn existing_byte_rules_keep_their_own_clock_and_options() {
    let mut layers = LayerSystem::default();
    for soft in [false, true] {
        let command = serde_json::from_value(json!({
            "op":"transition","transition":{"duration_ms":200,"effect":{
                "kind":"byte_rule","asset":"mask.png","invert":true,"soft":soft,
                "numerator":7,"denominator":2,"step_ms":10
            }}
        }))
        .unwrap();
        layers.apply_batch(ClientId(1), &[command]).unwrap();
        layers.tick(37);
        let frame = layers.transition_frame().unwrap();
        assert_eq!(frame.code, BYTE_RULE_TRANSITION_CODE);
        assert_eq!(frame.options[..6], [10, 1, i32::from(soft), 0, 0, 0]);
        layers.tick(163);
        assert!(layers.transition_frame().is_none());
    }
}
