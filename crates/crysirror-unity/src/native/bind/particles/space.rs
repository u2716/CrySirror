// SPDX-License-Identifier: MPL-2.0
//! ParticleSystemSimulationSpace.Custom uses moveWithCustomTransform,
//! a PPtr<Transform>. The emitter shape has a separate origin and rotation.
//! Keep particle coordinates fixed in the requested simulation frame when
//! the anchor moves, and transform newly spawned rows from the emitter.
use super::*;
use glam::{Mat4, Quat, Vec3};

#[derive(Clone, Copy)]
pub(super) struct Anchor {
    target: i32,
    // Engine emitter coordinates to Unity simulation coordinates.
    from_engine: Mat4,
}

fn mirror() -> Mat4 {
    Mat4::from_scale(Vec3::new(-1., 1., 1.))
}

/// Engine simulation coordinates to Unity world. Contacts and both bake
/// surfaces must consume the same frame, including unpublished rows.
pub(super) fn to_world(frame: &Published) -> Mat4 {
    if frame.local {
        mirror() * frame.engine
    } else {
        mirror()
    }
}

fn checked(m: Mat4) -> R<Mat4> {
    let det = m.determinant();
    if !m.is_finite() || !det.is_finite() || det == 0. || !m.inverse().is_finite() {
        return Err(host("ParticleSystem: invalid simulation transform"));
    }
    Ok(m)
}

impl Anchor {
    fn new(target: i32, unity: Mat4, engine: Mat4) -> R<Self> {
        Ok(Self {
            target,
            from_engine: checked(unity)?.inverse() * mirror() * checked(engine)?,
        })
    }

    fn apply(self, frame: &mut Published, unity: Mat4) -> R<()> {
        frame.unity = checked(unity)?;
        frame.engine = checked(mirror() * frame.unity * self.from_engine)?;
        frame.local = true;
        Ok(())
    }
}

pub(super) fn emitter(e: &Engine, id: i32, fields: &Fields) -> R<(Mat4, Mat4)> {
    let unity = {
        let w = e.world()?;
        checked(w.world_matrix(w.transform_of(w.owner(id)?)?)?)?
    };
    let frame = crate::particles::emitter_frame(fields, unity);
    let rotation =
        Quat::from_array(crate::gltf::mirror_quat(frame.rotation.to_array())).normalize();
    let position = Vec3::from(crate::gltf::mirror_point(frame.position.to_array()));
    Ok((
        unity,
        checked(Mat4::from_rotation_translation(rotation, position))?,
    ))
}

pub(super) fn configure(
    e: &Engine,
    vm: &mut Runtime,
    id: i32,
    fields: &Fields,
    frame: &mut Published,
) -> R<()> {
    match fields.int("moveWithTransform") {
        None | Some(0 | 1) => {
            e.particles()?.anchors.remove(&id);
            return Ok(());
        }
        Some(2) => {}
        Some(_) => return Err(host("ParticleSystem: unknown simulation space")),
    }
    let file = props::with_fields(e, id, |_, file| file)?;
    let value = props::resolve_pointer(e, vm, file, fields.pptr("moveWithCustomTransform"))?;
    let (target, unity) = {
        let w = e.world()?;
        let target = w
            .try_id(&value)
            .ok_or_else(|| host("ParticleSystem: missing custom simulation Transform"))?;
        w.tr(target)?;
        (target, checked(w.world_matrix(target)?)?)
    };
    let mut state = e.particles()?;
    let anchor = match state.anchors.get(&id).copied() {
        Some(old) => Anchor { target, ..old },
        None => Anchor::new(target, unity, frame.engine)?,
    };
    anchor.apply(frame, unity)?;
    if let Some(sim) = state.scripted.get_mut(&id) {
        sim.set_frame(frame.engine);
    }
    state.anchors.insert(id, anchor);
    Ok(())
}

/// Re-read the hierarchy outside the particle state lock. The simulation
/// frame is shared by contacts, manual emission and data transfers.
pub(super) fn refresh(e: &Engine, id: i32, frame: &mut Published) -> R<()> {
    let anchor = e.particles()?.anchors.get(&id).copied();
    if let Some(anchor) = anchor {
        let unity = {
            let w = e.world()?;
            w.tr(anchor.target)?;
            w.world_matrix(anchor.target)?
        };
        anchor.apply(frame, unity)?;
    } else if frame.local {
        let (target, unity) = {
            let w = e.world()?;
            let target = w.transform_of(w.owner(id)?)?;
            (target, w.world_matrix(target)?)
        };
        if unity != frame.unity {
            Anchor::new(target, frame.unity, frame.engine)?.apply(frame, unity)?;
        }
    }
    if let Some(sim) = e.particles()?.scripted.get_mut(&id) {
        sim.set_frame(frame.engine);
    }
    Ok(())
}

/// A custom frame can move independently of the object hosting the shape.
/// Only the new birth needs this additional transform.
pub(super) fn birth(e: &Engine, vm: &mut Runtime, id: i32, frame: &Published) -> R<Option<Mat4>> {
    if !e.particles()?.anchors.contains_key(&id) {
        return Ok(None);
    }
    let fields = effective_fields(e, vm, id)?;
    let (_, source) = emitter(e, id, &fields)?;
    Ok(Some(checked(frame.engine.inverse() * source)?))
}

pub(super) fn needs_anchor(e: &Engine, id: i32) -> R<bool> {
    {
        let state = e.particles()?;
        if state.anchors.contains_key(&id) {
            return Ok(false);
        }
        if let Some((mode, _, _)) = state.values.get(&(id, "MainModule.simulationSpace".into())) {
            return Ok(mode.as_i32()? == 2);
        }
    }
    props::with_fields(e, id, |f, _| f.int("moveWithTransform") == Some(2))
}

pub(super) fn change(e: &Engine, id: i32, prop: &str, value: &Value) -> R<()> {
    if prop == "simulationSpace" {
        let mode = value.as_i32()?;
        if !(0..=2).contains(&mode) {
            return Err(host("ParticleSystem: unknown simulation space"));
        }
        let mut state = e.particles()?;
        if mode != 2 {
            state.anchors.remove(&id);
        }
        if let Some(frame) = state.published.get_mut(&id) {
            frame.local = mode != 1;
        }
        if let Some(sim) = state.scripted.get_mut(&id) {
            sim.set_local(mode != 1);
        }
        trails::changed(&mut state, id);
    } else {
        let target = if value.is_null() {
            None
        } else {
            let w = e.world()?;
            let target = w.id(value)?;
            w.tr(target)?;
            Some(target)
        };
        let mut state = e.particles()?;
        if let Some(target) = target {
            if let Some(anchor) = state.anchors.get_mut(&id) {
                anchor.target = target;
            }
        } else {
            state.anchors.remove(&id);
        }
        trails::changed(&mut state, id);
    }
    Ok(())
}

pub(super) fn map_birth(p: &mut crysirror_vfx::Particle, basis: Mat4, offset_only: bool) {
    let source = Vec3::from_array(p.position);
    let position = if offset_only {
        basis.transform_vector3(source)
    } else {
        basis.transform_point3(source)
    };
    p.position = position.to_array();
    p.previous_position = p.position;
    p.velocity = basis.transform_vector3(p.velocity.into()).to_array();
}

#[cfg(test)]
mod tests;
