// SPDX-License-Identifier: MPL-2.0
use super::*;
use crysirror_scene::{EngineSystems, ServiceBatch, WorldCommand, components::NodePose};
use std::sync::Arc;

fn rig(nodes: usize) -> AnimationState {
    let mut state = AnimationState::default();
    state.morphs.insert("blink".into(), 0.375);
    for i in (0..nodes).rev() {
        state.nodes.insert(format!("骨-{i:03}"), NodePose {
            translation: Some([i as f32, 0., 1.]),
            rotation: Some([0., 0., 0., 1.]),
            scale: Some([1.; 3]),
        });
    }
    state
}

fn changed(old: &AnimationState) -> Arc<AnimationState> {
    let mut next = old.clone();
    next.nodes.get_mut("骨-006").unwrap().translation = Some([-0.125, 1e-6, 3.]);
    next.nodes.get_mut("骨-001").unwrap().rotation = Some([0., 0., 1., 0.]);
    Arc::new(next)
}

fn initial(state: &AnimationState) -> Result<EngineSystems> {
    let mut engine = EngineSystems::default();
    let entity = serde_json::from_value(json!({"name":"rig", "id":29, "animation":state}))?;
    engine.world.install(ClientId(1), &[entity])?;
    Ok(engine)
}

fn submit(engine: &mut EngineSystems, batch: &WorldBatch) -> Result<()> {
    for bytes in batch.encode()? {
        let decoded: ServiceBatch = serde_json::from_slice(&bytes)?;
        engine.submit(ClientId(1), &decoded)?;
    }
    Ok(())
}

#[test]
fn sparse_pose_matches_full_animation_through_scene_submit() -> Result<()> {
    let old = rig(64);
    let mut next = changed(&old);
    Arc::make_mut(&mut next).nodes.get_mut("骨-003").unwrap().scale = Some([-1., 2., 0.25]);
    let packet = |delta| {
        let mut b = WorldBatch::default();
        b.push(json!({"op":"set_visible","id":29,"visible":false}));
        b.revise_animation(29, Some(&old), Some(&next), delta);
        b.push(json!({"op":"set_visible","id":29,"visible":true}));
        b
    };
    let full = packet(false);
    let patch = packet(true);
    let encoded = patch.encode()?;
    assert_eq!(encoded.len(), 1);
    assert!(encoded[0].len() * 4 < full.encode()?[0].len());
    let wire: ServiceBatch = serde_json::from_slice(&encoded[0])?;
    let [WorldCommand::SetVisible { visible:false, .. }, updates @ ..,
        WorldCommand::SetVisible { visible:true, .. }] = wire.world.as_slice()
    else { panic!("commands reordered") };
    assert_eq!(updates.len(), 3);
    for (op, key) in updates.iter().zip(["骨-001", "骨-003", "骨-006"]) {
        let WorldCommand::SetNodePose { id:29, name, pose:Some(pose) } = op
        else { panic!("expected a complete node update") };
        assert_eq!(name, key);
        assert_eq!(pose, &next.nodes[key]);
    }
    let mut reference = initial(&old)?;
    let mut actual = reference.clone();
    submit(&mut reference, &full)?;
    submit(&mut actual, &patch)?;
    let handle = actual.world.handle(ClientId(1), 29)?;
    let entity = actual.world.entity(handle)?;
    assert_eq!(entity.animation.as_ref(), Some(next.as_ref()));
    assert_eq!(serde_json::to_vec(entity)?, serde_json::to_vec(reference.world.entity(handle)?)?);
    Ok(())
}

#[test]
fn sparse_pose_falls_back_for_rig_morph_state_and_dense_changes() -> Result<()> {
    let old = rig(8);
    let full = |state: Option<Arc<AnimationState>>, same_rig| -> Result<()> {
        let mut batch = WorldBatch::default();
        batch.revise_animation(29, Some(&old), state.as_ref(), same_rig);
        let wire: ServiceBatch = serde_json::from_slice(&batch.encode()?[0])?;
        let [WorldCommand::SetAnimation { id:29, animation }] = wire.world.as_slice()
        else { panic!("expected a single full snapshot") };
        assert_eq!(animation.as_ref(), state.as_deref());
        Ok(())
    };
    full(None, true)?;
    full(Some(changed(&old)), false)?;
    let mut morph = changed(&old);
    Arc::make_mut(&mut morph).morphs.clear();
    full(Some(morph), true)?;
    let mut extra = changed(&old);
    Arc::make_mut(&mut extra).opacity = Some(0.5);
    full(Some(extra), true)?;
    let mut swapped = changed(&old);
    let nodes = &mut Arc::make_mut(&mut swapped).nodes;
    let old_node = nodes.remove("骨-007").unwrap();
    nodes.insert("replacement".into(), old_node);
    full(Some(swapped), true)?;
    let mut dense = changed(&old);
    for node in Arc::make_mut(&mut dense).nodes.values_mut() {
        node.scale = Some([0.75; 3]);
    }
    full(Some(dense), true)?;
    let many = rig(256);
    let mut over = many.clone();
    for node in over.nodes.values_mut().take(65) { node.scale = Some([2.; 3]); }
    assert!(sparse_poses(&many, &over).is_none());
    Ok(())
}

#[test]
fn sparse_pose_stays_atomic_across_byte_and_command_limits() -> Result<()> {
    let old = rig(8);
    let next = changed(&old);
    let append = |b: &mut WorldBatch| b.revise_animation(29, Some(&old), Some(&next), true);
    let mut patch = WorldBatch::default();
    append(&mut patch);
    let first = serde_json::to_vec(&patch.world[0])?.len() + 1;
    for by_size in [false, true] {
        let mut b = WorldBatch::default();
        if by_size {
            // Leave room for just the first update. Each extra u32::MAX
            // occupies ten decimal digits and a comma in a nonempty block.
            let block = |block, len| WorldOp::Block {
                op: "set_program_block", block, words: Some(Arc::new(vec![u32::MAX; len])),
            };
            b.world.push(block(1, 200_000));
            b.world.push(block(2, 1));
            let extra = (BATCH_BYTES - first - b.encode()?[0].len()) / 11;
            b.world[1] = block(2, 1 + extra);
        } else {
            for _ in 1..BATCH_COMMANDS {
                b.push(json!({"op":"set_visible","id":29,"visible":true}));
            }
        }
        append(&mut b);
        let encoded = b.encode()?;
        assert_eq!(encoded.len(), 2);
        assert!(encoded.iter().all(|bytes| bytes.len() <= BATCH_BYTES));
        assert_eq!(encoded[1], patch.encode()?[0]);
        let mut engine = initial(&old)?;
        let h = engine.world.handle(ClientId(1), 29)?;
        for (i, bytes) in encoded.iter().enumerate() {
            let packet = serde_json::from_slice::<ServiceBatch>(bytes)?;
            assert!(packet.world.len() <= BATCH_COMMANDS);
            engine.submit(ClientId(1), &packet)?;
            let expected = if i == 0 { &old } else { next.as_ref() };
            assert_eq!(engine.world.entity(h)?.animation.as_ref(), Some(expected));
        }
    }
    Ok(())
}
