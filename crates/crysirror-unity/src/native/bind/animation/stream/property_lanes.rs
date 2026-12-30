// SPDX-License-Identifier: MPL-2.0
//! A transform property handle and a TransformStreamHandle address the
//! same local pose. Keep the scene unchanged until the stream commits.
use super::*;

#[derive(Clone, Copy)]
pub(super) struct Lane {
    group: u8,
    axis: usize,
}

impl Lane {
    pub(super) fn parse(property: &str) -> Option<Self> {
        let (name, suffix) = property.rsplit_once('.')?;
        let axis = ["x", "y", "z", "w"].iter().position(|&v| v == suffix)?;
        let group = match name {
            "m_LocalPosition" if axis < 3 => 1,
            "m_LocalRotation" => 2,
            "m_LocalScale" if axis < 3 => 4,
            _ => return None,
        };
        Some(Self { group, axis })
    }
    pub(super) fn get(self, t: &Trs) -> f32 {
        match self.group {
            1 => t.position[self.axis],
            2 => t.rotation.to_array()[self.axis],
            _ => t.scale[self.axis],
        }
    }
    fn set(self, t: &mut Trs, v: f32) {
        match self.group {
            1 => t.position[self.axis] = v,
            2 => {
                let mut q = t.rotation.to_array();
                q[self.axis] = v;
                // Jobs can set all four components in separate calls.
                t.rotation = Quat::from_array(q);
            }
            _ => t.scale[self.axis] = v,
        }
        t.mask |= self.group;
    }
}

fn target(e: &Engine, b: &PropBind) -> R<Option<(i32, Lane)>> {
    if b.class != 4 {
        return Ok(None);
    }
    let lane = Lane::parse(&b.property).ok_or_else(|| {
        host(format!(
            "unsupported Transform stream property {}",
            b.property
        ))
    })?;
    Ok(Some((e.world()?.transform_of(b.go)?, lane)))
}

pub(super) fn read(e: &Engine, vm: &mut Runtime, id: isize, b: &PropBind) -> R<f32> {
    if let Some((t, lane)) = target(e, b)? {
        let pose =
            stream(e, id, |s| s.trs.get(&t).copied())?.map_or_else(|| scene_local(e, t), Ok)?;
        return Ok(lane.get(&pose));
    }
    let (animator, v) = stream(e, id, |s| (s.animator, s.props.get(&b.key()).copied()))?;
    if let Some(v) = v {
        return Ok(v);
    }
    if let Some(v) = weights::value(e, animator, &b.key())? {
        return Ok(v);
    }
    scene_prop(e, vm, b)
}

pub(super) fn masked(e: &Engine, id: isize, b: &PropBind) -> R<bool> {
    if let Some((t, lane)) = target(e, b)? {
        return stream(e, id, |s| {
            s.trs.get(&t).is_some_and(|v| v.mask & lane.group != 0)
        });
    }
    stream(e, id, |s| s.props.contains_key(&b.key()))
}

pub(super) fn write(e: &Engine, id: isize, b: &PropBind, v: f32) -> R<()> {
    if let Some((t, lane)) = target(e, b)? {
        let mut pose =
            stream(e, id, |s| s.trs.get(&t).copied())?.map_or_else(|| scene_local(e, t), Ok)?;
        lane.set(&mut pose, v);
        stream(e, id, |s| s.trs.insert(t, pose))?;
    } else {
        stream(e, id, |s| s.props.insert(b.key(), v))?;
    }
    Ok(())
}

pub(super) fn write_scene(e: &Engine, b: &PropBind, v: f32) -> R<()> {
    let Some((t, lane)) = target(e, b)? else {
        return Err(host("expected a Transform property"));
    };
    let mut pose = scene_local(e, t)?;
    lane.set(&mut pose, v);
    let mut world = e.world()?;
    match lane.group {
        1 => world.set_local_position(t, pose.position)?,
        2 => world.set_local_rotation(t, pose.rotation)?,
        _ => world.tr_mut(t)?.scale = pose.scale,
    }
    world.mark_animated(t, lane.group);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn vector_lanes_do_not_alias_w_and_rotation_is_written_as_a_group() {
        let mut t = Trs {
            position: Vec3::Y,
            rotation: Quat::IDENTITY,
            scale: Vec3::ONE,
            mask: 0,
        };
        assert!(Lane::parse("m_LocalPosition.w").is_none());
        assert!(Lane::parse("m_LocalScale.w").is_none());
        Lane::parse("m_LocalPosition.z").unwrap().set(&mut t, 4.);
        assert_eq!(t.position, Vec3::new(0., 1., 4.));
        assert_eq!(t.mask, 1);
        for (axis, v) in [("x", 0.5), ("y", -0.5), ("z", 0.5), ("w", -0.5)] {
            Lane::parse(&format!("m_LocalRotation.{axis}"))
                .unwrap()
                .set(&mut t, v);
        }
        assert_eq!(t.rotation.to_array(), [0.5, -0.5, 0.5, -0.5]);
        assert_eq!(t.mask, 3);
        assert_eq!(t.scale, Vec3::ONE);
    }
}
