// SPDX-License-Identifier: MPL-2.0
//! Explicit and automatic real-time reflection probe requests from the Unity player.
//! The World renderer captures and filters the scene when this revision is visible.
use super::{on, props};
use crate::native::{Engine, Shared, host, world::Kind};
use crysirror_core::{service::HostServices, state::ClientId};
use crysirror_dotnet::clr::{Runtime, Value, metadata::TypeSig};
use crysirror_scene::{components::ReflectionProbeSpec, world::Transform};
use glam::Vec3;
use serde_json::json;
use std::collections::BTreeMap;

mod geometry;
mod refresh;
pub(crate) use geometry::{bounds, intensity};

#[cfg(test)]
mod core2018_tests;

const OWNER: &str = "UnityEngine.ReflectionProbe";

#[derive(Default)]
pub(crate) struct Probes {
    pub(super) baked: super::light_probes::ProbeCache,
    pub(super) queries: std::collections::HashSet<isize>,
    next_render_id: i32,
    requests: BTreeMap<i32, i32>,
    automatic: BTreeMap<i32, i32>,
    completed: BTreeMap<i32, i32>,
    published: BTreeMap<i32, (Transform, ReflectionProbeSpec)>,
}

impl Probes {
    fn next_ticket(&mut self) -> crate::native::R<i32> {
        let next = self
            .next_render_id
            .checked_add(1)
            .ok_or_else(|| host("ReflectionProbe render id space exhausted"))?;
        self.next_render_id = next;
        Ok(next)
    }
    fn schedule(&mut self, probe: i32) -> crate::native::R<i32> {
        let next = self.next_ticket()?;
        // A new explicit render can follow a mode change before the next
        // update. An automatic request is claimed by refresh after scheduling.
        self.automatic.remove(&probe);
        self.requests.insert(probe, next);
        Ok(next)
    }
}

const SYSTEM: &str = "UnityEngine.Experimental.Rendering.BuiltinRuntimeReflectionSystem";

// TickRealtimeProbes calls this static Boolean InternalCall. Keep a more
// specific framework binding if one has already installed the same hook.
pub(super) fn install_builtin(vm: &mut Runtime, e: &Shared) {
    let Ok(owner) = e.managed_type(vm, SYSTEM) else { return };
    let asm = owner.assembly;
    if !vm.has_any_binding(SYSTEM, "BuiltinUpdate", 0, true)
        && vm.find_method(asm, SYSTEM, "BuiltinUpdate", 0)
            .and_then(|m| vm.assembly(asm)?.method(m.token))
            .is_ok_and(|m| m.owner == owner.token && super::matches_static_icall(m, &[], &TypeSig::Bool))
    {
        on(vm, e, SYSTEM, &["BuiltinUpdate"], 0, true, |e, _, _| {
            Ok(crate::native::math::boolean(update_realtime(e)?))
        });
    }
}

pub(crate) fn texture_slot(mode: i64) -> crate::native::R<&'static str> {
    match mode {
        0 => Ok("m_BakedTexture"),
        1 => Ok("m_RealtimeTexture"),
        2 => Ok("m_CustomBakedTexture"),
        _ => Err(host("unknown ReflectionProbeMode")),
    }
}

fn install_probe(vm: &mut Runtime, e: &Shared) {
    let Ok(owner) = e.managed_type(vm, OWNER) else { return };
    let asm = owner.assembly;
    // The read-only texture is a view of the mode-specific reference.
    // An explicit RenderProbe(target) never reassigns any of these slots.
    if let Ok(texture) = vm.find_type(asm, "UnityEngine.Texture")
        && vm.find_method(asm, OWNER, "get_texture", 0)
            .and_then(|m| vm.assembly(asm)?.method(m.token))
            .is_ok_and(|m| m.owner == owner.token && m.signature.has_this
                && m.signature.return_type == TypeSig::Class(texture.token))
    {
        on(vm, e, OWNER, &["get_texture"], 0, false, |e, vm, a| {
            let id = e.world()?.id(&a[0])?;
            let mode = props::with_fields(e, id, |f, _| f.int("m_Mode"))?;
            // Fresh components omit the zero-valued Baked enum field.
            let key = texture_slot(mode.unwrap_or(0))?;
            props::get_object(e, vm, id, key).map(Some)
        });
    }
    // A render is finished once the probe was published at (or after) that
    // render id.
    on(vm, e, OWNER, &["IsFinishedRendering"], 1, false, |e, _, a| {
        let id = e.world()?.id(&a[0])?;
        let render = a[1].as_i32()?;
        if render <= 0 { return Ok(crate::native::math::boolean(false)); }
        let probes = e.probes.lock().map_err(|_| host("reflection probe lock"))?;
        let published = probes.published.get(&id).is_some_and(|(_, s)| i64::from(s.revision) >= i64::from(render));
        let explicit = probes.completed.get(&id).is_some_and(|&last| render <= last)
            && probes.requests.get(&id) != Some(&render);
        Ok(crate::native::math::boolean(published || explicit))
    });
    // The older RenderProbe(RenderTexture) is itself native. Its successor
    // is a managed wrapper that passes the slicing mode to ScheduleRender.
    let Ok(target) = vm.find_type(asm, "UnityEngine.RenderTexture") else { return };
    let target = TypeSig::Class(target.token);
    let (name, arity) = if super::native_entry(vm, asm, OWNER, "RenderProbe", 1)
        .is_some_and(|s| s.has_this && s.params == std::slice::from_ref(&target)
            && s.return_type == TypeSig::I4)
    {
        ("RenderProbe", 1)
    } else {
        let Ok(mode) = vm.find_type(asm, "UnityEngine.Rendering.ReflectionProbeTimeSlicingMode") else { return };
        if !vm.find_method(asm, OWNER, "ScheduleRender", 2)
            .and_then(|m| vm.assembly(asm)?.method(m.token))
            .is_ok_and(|m| m.owner == owner.token && m.signature.has_this
                && m.signature.params == [TypeSig::ValueType(mode.token), target]
                && m.signature.return_type == TypeSig::I4)
        {
            return;
        }
        ("ScheduleRender", 2)
    };
    on(vm, e, OWNER, &[name], arity, false, move |e, vm, a| {
        let id = e.world()?.id(&a[0])?;
        if !a[arity].is_null() {
            let target = e.world()?.id(&a[arity])?;
            if !super::camera::cubemap::capture(e, vm, id, target, 63, 2, true)? {
                return Err(host("ReflectionProbe needs a square cubemap RenderTexture"));
            }
            // Explicit targets do not replace the probe's own environment.
            let mut p = e.probes.lock().map_err(|_| host("reflection probe lock"))?;
            let ticket = p.next_ticket()?;
            p.completed.insert(id, ticket);
            return Ok(Some(Value::I32(ticket)));
        }
        let mut probes = e.probes.lock().map_err(|_| host("reflection probe lock"))?;
        Ok(Some(Value::I32(probes.schedule(id)?)))
    });
}

pub(crate) fn install(vm: &mut Runtime, e: &Shared) {
    install_probe(vm, e);
    for ty in [
        "UnityEngine.Experimental.Rendering.ScriptableRuntimeReflectionSystemSettings",
        "UnityEngine.Rendering.ScriptableRuntimeReflectionSystemSettings",
    ] {
        on(
            vm,
            e,
            ty,
            &["ScriptingDirtyReflectionSystemInstance"],
            0,
            true,
            |_, _, _| Ok(None),
        );
    }
}

/// Advance the built-in reflection system without publishing mid-frame.
pub(crate) fn update_realtime(e: &Engine) -> crate::native::R<bool> {
    let enabled = e.settings()?.quality.real_time_probes();
    let frame = e.clock()?.frame;
    let mut probes = e.probes.lock().map_err(|_| host("reflection probe lock"))?;
    let w = e.world()?;
    probes.refresh(&w, enabled, frame)
}

pub(crate) fn present(
    e: &Engine,
    host: &mut dyn HostServices,
    client: ClientId,
) -> anyhow::Result<()> {
    let mut probes = e
        .probes
        .lock()
        .map_err(|_| anyhow::anyhow!("reflection probe lock"))?;
    let enabled = e.settings()?.quality.real_time_probes();
    let frame = e.clock()?.frame;
    let w = e.world()?;
    probes.refresh(&w, enabled, frame)?;
    probes.requests.retain(|id, _| w.objects.contains_key(id));
    probes.completed.retain(|id, _| w.objects.contains_key(id));
    if probes.requests.is_empty() && probes.published.is_empty() {
        return Ok(());
    }
    let mut visible = BTreeMap::new();
    let mut commands = Vec::new();
    for (&id, &revision) in &probes.requests {
        let obj = w.obj(id)?;
        let Kind::Component(c) = &obj.kind else {
            continue;
        };
        if !enabled || !c.enabled || !w.active_in_hierarchy(c.go)
            || w.go(c.go)?.scene == crate::native::loader::ASSET_SCENE {
            continue;
        }
        let matrix = w.world_matrix(w.transform_of(c.go)?)?;
        let (center,size) = bounds(&c.fields, matrix)?;
        if size.min_element() <= 0.0 {
            continue;
        }
        let transform = Transform {
            translation: crate::gltf::mirror_point(center.to_array()),
            ..Transform::identity()
        };
        let spec = ReflectionProbeSpec {
            extent: size
                .clamp(Vec3::splat(0.01), Vec3::splat(100000.))
                .to_array(),
            intensity: intensity(&c.fields).min(16.),
            blend_distance: c
                .fields
                .float("m_BlendDistance")
                .unwrap_or(1.)
                .clamp(0., 100000.) as f32,
            revision: revision as u32,
            source: None,
            influence: None,
            parallax: c.fields.bool("m_BoxProjection").unwrap_or(false),
        };
        match probes.published.get(&id) {
            None => commands.push(json!({"op":"spawn","entity":{"id":id as u32,"name":crate::native::world::entity_label(&w.obj(c.go)?.name, id),"transform":transform,"reflection_probe":spec}})),
            Some((old_pos,old)) => {
                if old_pos != &transform { commands.push(json!({"op":"set_transform","id":id as u32,"transform":transform})); }
                if old != &spec { commands.push(json!({"op":"set_reflection_probe","id":id as u32,"probe":spec})); }
            }
        }
        visible.insert(id, (transform, spec));
    }
    for id in probes
        .published
        .keys()
        .filter(|id| !visible.contains_key(id))
    {
        commands.push(json!({"op":"despawn","id":*id as u32}));
    }
    drop(w);
    if !commands.is_empty() {
        host.submit_engine(client, 1, &serde_json::to_vec(&json!({"world":commands}))?)?;
    }
    // Disabling a probe should not make a finished ticket pending again.
    for (&id, (_, spec)) in &visible {
        let latest = probes.completed.entry(id).or_insert(spec.revision as i32);
        *latest = (*latest).max(spec.revision as i32);
    }
    probes.published = visible;
    Ok(())
}


#[cfg(test)]
#[path = "probes/runtime_tests.rs"]
mod runtime_tests;
