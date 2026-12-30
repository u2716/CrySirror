// SPDX-License-Identifier: MPL-2.0
//! Animation constraints (Position, Rotation, Scale, Parent, Aim, LookAt):
//! properties and sources as serialized component state, evaluated each
//! in the ConstraintManagerUpdate step (after LateUpdate by default).
//!
//! An active constraint blends its rest pose (local values, used at weight
//! 0) towards the weighted average of its sources: positions plus a world
//! offset, rotations followed by a local offset, scales times an offset,
//! parent transforms through per-source offsets, and aim/look-at rotations
//! facing the weighted source position. Unaffected axes keep the object's
//! own value. Source weights are normalized; all-zero sources leave the
//! object unchanged.
use super::*;
use crate::managed;
use crate::native::math::{bool_arg, boolean, f32_arg};
use glam::{EulerRot, Mat3, Quat, Vec3};
use std::collections::HashMap;

#[derive(Clone, Copy, PartialEq, Debug)]
enum C {
    Position,
    Rotation,
    Scale,
    Parent,
    Aim,
    LookAt,
}

const OWNERS: [(&str, C); 6] = [
    ("UnityEngine.Animations.PositionConstraint", C::Position),
    ("UnityEngine.Animations.RotationConstraint", C::Rotation),
    ("UnityEngine.Animations.ScaleConstraint", C::Scale),
    ("UnityEngine.Animations.ParentConstraint", C::Parent),
    ("UnityEngine.Animations.AimConstraint", C::Aim),
    ("UnityEngine.Animations.LookAtConstraint", C::LookAt),
];

// Instance IDs and membership revisions can coincide across player sessions.
#[derive(Default)]
pub(super) struct Registry {
    kinds: HashMap<crysirror_dotnet::clr::TypeHandle, Option<C>>,
    cached: Option<(u64, Vec<(i32, C)>)>,
}

fn euler(v: Vec3) -> Quat {
    Quat::from_euler(EulerRot::YXZ, v.y.to_radians(), v.x.to_radians(), v.z.to_radians())
}

/// Keep each serialized index: a missing transform still owns its offset slot.
fn sources(e: &Engine, vm: &mut Runtime, id: i32) -> R<Vec<(usize, i32, f32)>> {
    let (list, file) = props::with_fields(e, id, |f, file| (match props::field(f, "m_Sources") { Some(managed::Value::Array(v)) => v.clone(), _ => Vec::new() }, file))?;
    let mut out = Vec::new();
    for (slot, s) in list.into_iter().enumerate() {
        let managed::Value::Struct(s) = s else { continue };
        let weight = props::num(props::field(&s, "weight")).unwrap_or(1.0) as f32;
        let tr = match props::field(&s, "sourceTransform") {
            Some(managed::Value::PPtr(p)) if p.file_id == props::INSTANCE_FILE => Some(p.path_id as i32),
            Some(managed::Value::PPtr(p)) if p.path_id != 0 => match file {
                Some(file) => {
                    let source = crate::native::loader::load_pptr(e, vm, file, *p)?;
                    e.world()?.try_id(&source)
                }
                None => None,
            },
            _ => None,
        };
        if let Some(tr) = tr.filter(|t| e.world().is_ok_and(|w| w.tr(*t).is_ok())) {
            out.push((slot, tr, weight));
        }
    }
    Ok(out)
}

fn source_value(e: &Engine, tr: Option<i32>, weight: f32) -> R<managed::Value> {
    let mut f = managed::Fields::default();
    let p = tr.map_or(crate::PPtr::default(), |t| crate::PPtr { file_id: props::INSTANCE_FILE, path_id: i64::from(t) });
    let _ = e;
    props::set_field(&mut f, "sourceTransform", managed::Value::PPtr(p));
    props::set_field(&mut f, "weight", managed::Value::Float(f64::from(weight)));
    Ok(managed::Value::Struct(f))
}

fn read_source(e: &Engine, vm: &mut Runtime, v: &Value) -> R<managed::Value> {
    let v = crate::native::math::deref(vm, v)?;
    let tr = super::super::extras::get_field(vm, &v, "m_SourceTransform")?;
    let weight = f32_arg(&super::super::extras::get_field(vm, &v, "m_Weight")?)?;
    let tr = e.world()?.try_id(&tr);
    source_value(e, tr, weight)
}

fn make_source(e: &Engine, vm: &mut Runtime, s: &managed::Value, file: Option<usize>) -> R<Value> {
    let managed::Value::Struct(s) = s else { return Err(host("constraint source")) };
    let tr = match props::field(s, "sourceTransform") {
        Some(managed::Value::PPtr(p)) if p.file_id == props::INSTANCE_FILE => e.world()?.wrapper_opt(Some(p.path_id as i32)),
        Some(managed::Value::PPtr(p)) if p.path_id != 0 => match file { Some(file) => crate::native::loader::load_pptr(e, vm, file, *p)?, None => Value::Null },
        _ => Value::Null,
    };
    let weight = props::num(props::field(s, "weight")).unwrap_or(1.0) as f32;
    let ty = e.managed_type(vm, "UnityEngine.Animations.ConstraintSource")?;
    let Value::Struct(mut rec) = vm.default_value(&ty)? else { return Err(host("ConstraintSource layout")) };
    let names: Vec<(crysirror_dotnet::clr::value::FieldHandle, String)> = rec.fields.iter().map(|(f, _)| (f.clone(), vm.assembly(f.assembly).and_then(|a| a.field(f.token)).map(|d| d.name.clone()).unwrap_or_default())).collect();
    for (f, n) in names {
        match n.as_str() {
            "m_SourceTransform" => { rec.fields.insert(f, tr.clone()); }
            "m_Weight" => { rec.fields.insert(f, Value::F32(weight)); }
            _ => {}
        }
    }
    Ok(Value::Struct(rec))
}

fn source_list(e: &Engine, id: i32) -> R<(Vec<managed::Value>, Option<usize>)> {
    props::with_fields(e, id, |f, file| (match props::field(f, "m_Sources") { Some(managed::Value::Array(v)) => v.clone(), _ => Vec::new() }, file))
}

fn store_sources(e: &Engine, id: i32, kind: C, list: Vec<managed::Value>, removed: Option<usize>) -> R<()> {
    props::update_fields(e, id, |fields| {
        if kind == C::Parent {
            for key in ["m_TranslationOffsets", "m_RotationOffsets"] {
                let mut values = match props::field(fields, key) {
                    Some(managed::Value::Array(v)) => v.clone(),
                    _ => Vec::new(),
                };
                if let Some(i) = removed.filter(|i| *i < values.len()) {
                    values.remove(i);
                }
                values.resize_with(list.len(), || managed::Value::Floats(vec![0.; 3]));
                props::set_field(fields, key, managed::Value::Array(values));
            }
        }
        props::set_field(fields, "m_Sources", managed::Value::Array(list))
    })
}

fn masked_rotation(axes: [bool; 3], new: Quat, old: Quat) -> Quat {
    if axes == [true; 3] { return new; }
    if axes == [false; 3] { return old; }
    let (ny, nx, nz) = new.to_euler(EulerRot::YXZ);
    let (oy, ox, oz) = old.to_euler(EulerRot::YXZ);
    let xyz = pick(axes, Vec3::new(nx, ny, nz), Vec3::new(ox, oy, oz));
    Quat::from_euler(EulerRot::YXZ, xyz.y, xyz.x, xyz.z)
}

/// Per-axis flags (x, y, z) of `prefix` (m_AffectTranslation…).
fn axes(e: &Engine, id: i32, prefix: &str) -> R<[bool; 3]> {
    let mut out = [true; 3];
    for (i, a) in ["X", "Y", "Z"].iter().enumerate() {
        out[i] = props::get_num(e, id, &format!("{prefix}{a}"), 1.0)? != 0.0;
    }
    Ok(out)
}

fn pick(axes: [bool; 3], new: Vec3, old: Vec3) -> Vec3 {
    Vec3::new(if axes[0] { new.x } else { old.x }, if axes[1] { new.y } else { old.y }, if axes[2] { new.z } else { old.z })
}

/// Rotation mapping `aim` to `dir` with `up` towards `world_up`.
fn aim_rotation(aim: Vec3, up: Vec3, dir: Vec3, world_up: Option<Vec3>) -> Quat {
    let (aim, dir) = (aim.normalize_or(Vec3::Z), dir.normalize_or(Vec3::Z));
    let base = Quat::from_rotation_arc(aim, dir);
    let Some(world_up) = world_up else { return base };
    // Twist about `dir` so the rotated `up` is closest to `world_up`.
    let cur = (base * up).reject_from(dir).normalize_or_zero();
    let want = world_up.reject_from(dir).normalize_or_zero();
    if cur == Vec3::ZERO || want == Vec3::ZERO {
        return base;
    }
    let angle = cur.cross(want).dot(dir).atan2(cur.dot(want));
    Quat::from_axis_angle(dir, angle) * base
}

fn evaluate_one(e: &Engine, vm: &mut Runtime, id: i32, kind: C) -> R<()> {
    if props::get_num(e, id, "m_IsContraintActive", 1.0)? == 0.0 || props::get_num(e, id, "m_Enabled", 1.0)? == 0.0 {
        return Ok(());
    }
    let weight = props::get_num(e, id, "m_Weight", 1.0)?.clamp(0.0, 1.0) as f32;
    let sources = sources(e, vm, id)?;
    let total: f32 = sources.iter().map(|s| s.2.max(0.0)).sum();
    if total <= 0.0 {
        return Ok(());
    }
    let (tr, parent) = {
        let w = e.world()?;
        let tr = w.transform_of(w.owner(id)?)?;
        (tr, w.parent_matrix(tr)?)
    };
    let pose = |t: i32| -> R<(Vec3, Quat, Vec3)> {
        let w = e.world()?;
        Ok((w.world_position(t)?, w.world_rotation(t)?, w.lossy_scale(t)?))
    };
    let mut position = Vec3::ZERO;
    let mut scale = Vec3::ZERO;
    let mut rotation = glam::Vec4::ZERO;
    for &(_, t, wgt) in &sources {
        let k = wgt.max(0.0) / total;
        let (p, q, s) = pose(t)?;
        position += p * k;
        scale += s * k;
        let q4 = glam::Vec4::from(q);
        rotation += if rotation.dot(q4) < 0.0 { -q4 } else { q4 } * k;
    }
    let average_rotation = Quat::from_vec4(rotation).normalize();
    let (own_p, own_q, _) = pose(tr)?;
    // A rotated child below a nonuniformly scaled parent may be sheared.
    // Resolve rotations from Transform quaternions rather than decomposing
    // that matrix. Keep the matrix for position offsets.
    let rest_rotation = |angles: Vec3| e.world()?.rotation_from_local(tr, euler(angles));
    let v3 = |path: &str, d: [f32; 3]| -> R<Vec3> { let f = props::get_floats(e, id, path, &d)?; Ok(Vec3::new(f[0], f[1], f[2])) };
    // props reads the component through the same non-reentrant world lock.
    // Acquire it only for the final pose writes below.
    match kind {
        C::Position => {
            let rest = parent.transform_point3(v3("m_TranslationAtRest", [0.0; 3])?);
            let target = position + v3("m_TranslationOffset", [0.0; 3])?;
            let a = axes(e, id, "m_AffectTranslation")?;
            e.world()?.set_world_position(tr, pick(a, rest.lerp(target, weight), own_p))?;
        }
        C::Rotation | C::Aim | C::LookAt => {
            let rest = rest_rotation(v3("m_RotationAtRest", [0.0; 3])?)?;
            let target = match kind {
                C::Rotation => average_rotation * euler(v3("m_RotationOffset", [0.0; 3])?),
                C::Aim => {
                    let up_type = props::get_num(e, id, "m_UpType", 0.0)? as i32;
                    let up_object = props::object_id(e, vm, id, "m_WorldUpObject")?;
                    let world_up_vector = v3("m_WorldUpVector", [0.0, 1.0, 0.0])?;
                    let world_up = match (up_type, up_object) {
                        (0, _) => Some(Vec3::Y),
                        (1, Some(o)) => Some(pose(o)?.0 - own_p),
                        (2, Some(o)) => Some(pose(o)?.1 * world_up_vector),
                        (3, _) => Some(world_up_vector),
                        _ => None,
                    };
                    aim_rotation(v3("m_AimVector", [0.0, 0.0, 1.0])?, v3("m_UpVector", [0.0, 1.0, 0.0])?, position - own_p, world_up)
                        * euler(v3("m_RotationOffset", [0.0; 3])?)
                }
                _ => {
                    let use_up = props::get_num(e, id, "m_UseUpObject", 0.0)? != 0.0;
                    let up_object = props::object_id(e, vm, id, "m_WorldUpObject")?;
                    let world_up = match (use_up, up_object) { (true, Some(o)) => pose(o)?.1 * Vec3::Y, _ => Vec3::Y };
                    let roll = props::get_num(e, id, "m_Roll", 0.0)? as f32;
                    let dir = (position - own_p).normalize_or(Vec3::Z);
                    Quat::from_axis_angle(dir, roll.to_radians()) * aim_rotation(Vec3::Z, Vec3::Y, dir, Some(world_up)) * euler(v3("m_RotationOffset", [0.0; 3])?)
                }
            };
            let q = rest.slerp(target, weight);
            let a = axes(e, id, "m_AffectRotation")?;
            e.world()?.set_world_rotation(tr, masked_rotation(a, q, own_q))?;
        }
        C::Scale => {
            let rest = v3("m_ScaleAtRest", [1.0; 3])?;
            let target = scale * v3("m_ScaleOffset", [1.0; 3])?;
            // Invert the same projection that Transform.lossyScale uses.
            // This also keeps mirrored axes signed and singular axes finite.
            let projected = {
                let w = e.world()?;
                let basis = Mat3::from_mat4(parent) * Mat3::from_quat(w.tr(tr)?.rotation);
                crate::native::world::World::projected_scale(own_q, basis)
            };
            let inv = crate::native::world::World::inverse_scale_axes(projected);
            let local = rest.lerp(target * inv, weight);
            let a = axes(e, id, "m_AffectScaling")?;
            let mut w = e.world()?;
            let own = w.tr(tr)?.scale;
            w.tr_mut(tr)?.scale = pick(a, local, own);
            w.mark_scale_changed(tr);
        }
        C::Parent => {
            let translations = props::with_fields(e, id, |f, _| match props::field(f, "m_TranslationOffsets") { Some(managed::Value::Array(v)) => v.iter().map(|x| props::floats(Some(x), 3).map_or(Vec3::ZERO, |c| Vec3::new(c[0], c[1], c[2]))).collect(), _ => Vec::new() })?;
            let rotations = props::with_fields(e, id, |f, _| match props::field(f, "m_RotationOffsets") { Some(managed::Value::Array(v)) => v.iter().map(|x| props::floats(Some(x), 3).map_or(Vec3::ZERO, |c| Vec3::new(c[0], c[1], c[2]))).collect::<Vec<_>>(), _ => Vec::new() })?;
            let mut p = Vec3::ZERO;
            let mut r = glam::Vec4::ZERO;
            for &(i, t, wgt) in &sources {
                let k = wgt.max(0.0) / total;
                let w = e.world()?;
                let offset = translations.get(i).copied().unwrap_or(Vec3::ZERO);
                let pos = w.world_matrix(t)?.transform_point3(offset);
                let rotation = euler(rotations.get(i).copied().unwrap_or(Vec3::ZERO));
                let q = w.world_rotation(t)? * rotation;
                p += pos * k;
                let q4 = glam::Vec4::from(q);
                r += if r.dot(q4) < 0.0 { -q4 } else { q4 } * k;
            }
            let rest_p = parent.transform_point3(v3("m_TranslationAtRest", [0.0; 3])?);
            let rest_q = rest_rotation(v3("m_RotationAtRest", [0.0; 3])?)?;
            let at = axes(e, id, "m_AffectTranslation")?;
            let new_p = pick(at, rest_p.lerp(p, weight), own_p);
            let ar = axes(e, id, "m_AffectRotation")?;
            let new_q = masked_rotation(ar, rest_q.slerp(Quat::from_vec4(r).normalize(), weight), own_q);
            let mut w = e.world()?;
            w.set_world_position(tr, new_p)?;
            w.set_world_rotation(tr, new_q)?;
        }
    }
    Ok(())
}

/// Constraint components by world membership revision: the list is
/// rebuilt only when objects were added or removed.
fn live(e: &Engine, vm: &Runtime) -> R<Vec<(i32, C)>> {
    let w = e.world()?;
    let mut animators = e.animators()?;
    let registry = &mut animators.constraints;
    if let Some((membership, ids)) = &registry.cached
        && *membership == w.membership
    {
        return Ok(ids.clone());
    }
    let mut out = Vec::new();
    for &id in &w.order {
        let Some(o) = w.objects.get(&id) else { continue };
        if !matches!(o.kind, Kind::Component(_) | Kind::Script(_)) {
            continue;
        }
        // type_name only reads metadata. Release both guards before resolving
        // any sources, which can in turn load objects into this world.
        let kind = match registry.kinds.get(&o.ty) {
            Some(k) => *k,
            None => {
                let name = vm.type_name(&o.ty)?;
                let k = OWNERS.iter().find(|(n, _)| *n == name).map(|(_, k)| *k);
                registry.kinds.insert(o.ty.clone(), k);
                k
            }
        };
        if let Some(kind) = kind {
            out.push((id, kind));
        }
    }
    registry.cached = Some((w.membership, out.clone()));
    Ok(out)
}

/// Both the experimental (2018.1–2019.2) and stable player loops have a
/// separate PreLateUpdate.ConstraintManagerUpdate system.
pub(crate) fn evaluate(e: &Engine, vm: &mut Runtime) -> R<()> {
    if !e.since(2018, 1) {
        return Ok(());
    }
    for (id, kind) in live(e, vm)? {
        let active = {
            let w = e.world()?;
            w.objects.get(&id).is_some_and(|o| match &o.kind {
                Kind::Component(c) => c.enabled,
                Kind::Script(s) => s.enabled,
                _ => false,
            }) && w.owner(id).is_ok_and(|g| w.active_in_hierarchy(g))
        };
        if active {
            evaluate_one(e, vm, id, kind)?;
        }
    }
    Ok(())
}

pub(super) fn install(vm: &mut Runtime, e: &Shared) {
    for (owner, kind) in OWNERS {
        // Components are created by AddComponent; the constructor's create
        // call finds them registered.
        on(vm, e, owner, &["Internal_Create"], 1, true, move |e, _, a| {
            if e.world()?.try_id(&a[0]).is_none() {
                return Err(host(format!("{owner} must be added with AddComponent")));
            }
            Ok(None)
        });
        props::table(vm, e, owner, &[
            ("weight", "m_Weight", props::P::Float(1.0)),
            ("constraintActive", "m_IsContraintActive", props::P::Bool(true)),
            ("locked", "m_IsLocked", props::P::Bool(false)),
        ]);
        on(vm, e, owner, &["GetSourceCountInternal"], 1, true, |e, _, a| {
            let id = e.world()?.id(&a[0])?;
            Ok(Some(Value::I32(source_list(e, id)?.0.len() as i32)))
        });
        on(vm, e, owner, &["GetSourceInternal_Injected"], 2, false, |e, vm, a| {
            let id = e.world()?.id(&a[0])?;
            let (list, file) = source_list(e, id)?;
            let s = list.get(a[1].as_i32()? as usize).ok_or_else(|| host("constraint source index out of range"))?.clone();
            let v = make_source(e, vm, &s, file)?;
            crate::native::math::put(vm, &a[2], v)?;
            Ok(None)
        });
        on(vm, e, owner, &["GetSources"], 1, false, |e, vm, a| {
            let id = e.world()?.id(&a[0])?;
            let (list, file) = source_list(e, id)?;
            let values = list.iter().map(|s| make_source(e, vm, s, file)).collect::<R<Vec<_>>>()?;
            if let Value::Object(l) = &a[1] {
                vm.list_assign(*l, values)?;
            }
            Ok(None)
        });
        on(vm, e, owner, &["SetSourcesInternal"], 2, true, move |e, vm, a| {
            let id = e.world()?.id(&a[0])?;
            let items = if a[1].is_null() { Vec::new() } else { vm.list_values(a[1].as_object()?)? };
            let list = items.iter().map(|v| read_source(e, vm, v)).collect::<R<Vec<_>>>()?;
            store_sources(e, id, kind, list, None)?;
            Ok(None)
        });
        on(vm, e, owner, &["AddSource_Injected"], 1, false, move |e, vm, a| {
            let id = e.world()?.id(&a[0])?;
            let s = read_source(e, vm, &a[1])?;
            let (mut list, _) = source_list(e, id)?;
            list.push(s);
            let n = list.len() as i32 - 1;
            store_sources(e, id, kind, list, None)?;
            Ok(Some(Value::I32(n)))
        });
        on(vm, e, owner, &["SetSourceInternal_Injected"], 2, false, move |e, vm, a| {
            let id = e.world()?.id(&a[0])?;
            let s = read_source(e, vm, &a[2])?;
            let (mut list, _) = source_list(e, id)?;
            *list.get_mut(a[1].as_i32()? as usize).ok_or_else(|| host("constraint source index out of range"))? = s;
            store_sources(e, id, kind, list, None)?;
            Ok(None)
        });
        on(vm, e, owner, &["RemoveSourceInternal"], 1, false, move |e, _, a| {
            let id = e.world()?.id(&a[0])?;
            let (mut list, _) = source_list(e, id)?;
            let i = a[1].as_i32()? as usize;
            if i >= list.len() {
                return Err(host("constraint source index out of range"));
            }
            list.remove(i);
            store_sources(e, id, kind, list, Some(i))?;
            Ok(None)
        });
    }
    use props::P;
    const PC: &str = "UnityEngine.Animations.PositionConstraint";
    const RC: &str = "UnityEngine.Animations.RotationConstraint";
    const SC: &str = "UnityEngine.Animations.ScaleConstraint";
    const PAC: &str = "UnityEngine.Animations.ParentConstraint";
    const AC: &str = "UnityEngine.Animations.AimConstraint";
    const LC: &str = "UnityEngine.Animations.LookAtConstraint";
    props::table(vm, e, PC, &[("translationAtRest", "m_TranslationAtRest", P::Vec3([0.0; 3])), ("translationOffset", "m_TranslationOffset", P::Vec3([0.0; 3]))]);
    props::table(vm, e, RC, &[("rotationAtRest", "m_RotationAtRest", P::Vec3([0.0; 3])), ("rotationOffset", "m_RotationOffset", P::Vec3([0.0; 3]))]);
    props::table(vm, e, SC, &[("scaleAtRest", "m_ScaleAtRest", P::Vec3([1.0; 3])), ("scaleOffset", "m_ScaleOffset", P::Vec3([1.0; 3]))]);
    props::table(vm, e, PAC, &[("translationAtRest", "m_TranslationAtRest", P::Vec3([0.0; 3])), ("rotationAtRest", "m_RotationAtRest", P::Vec3([0.0; 3]))]);
    props::table(vm, e, AC, &[
        ("rotationAtRest", "m_RotationAtRest", P::Vec3([0.0; 3])), ("rotationOffset", "m_RotationOffset", P::Vec3([0.0; 3])),
        ("aimVector", "m_AimVector", P::Vec3([0.0, 0.0, 1.0])), ("upVector", "m_UpVector", P::Vec3([0.0, 1.0, 0.0])),
        ("worldUpVector", "m_WorldUpVector", P::Vec3([0.0, 1.0, 0.0])), ("worldUpObject", "m_WorldUpObject", P::Object),
        ("worldUpType", "m_UpType", P::Int(0)),
    ]);
    props::table(vm, e, LC, &[
        ("rotationAtRest", "m_RotationAtRest", P::Vec3([0.0; 3])), ("rotationOffset", "m_RotationOffset", P::Vec3([0.0; 3])),
        ("roll", "m_Roll", P::Float(0.0)), ("useUpObject", "m_UseUpObject", P::Bool(false)), ("worldUpObject", "m_WorldUpObject", P::Object),
    ]);
    // Axis flags (Axis.X 1, Y 2, Z 4) over the per-axis serialized booleans.
    for (owner, prop, prefix) in [
        (PC, "translationAxis", "m_AffectTranslation"), (RC, "rotationAxis", "m_AffectRotation"), (SC, "scalingAxis", "m_AffectScaling"),
        (PAC, "translationAxis", "m_AffectTranslation"), (PAC, "rotationAxis", "m_AffectRotation"), (AC, "rotationAxis", "m_AffectRotation"),
    ] {
        let get: &'static str = Box::leak(format!("get_{prop}").into_boxed_str());
        let set: &'static str = Box::leak(format!("set_{prop}").into_boxed_str());
        on(vm, e, owner, &[get], 0, false, move |e, _, a| {
            let id = e.world()?.id(&a[0])?;
            let f = axes(e, id, prefix)?;
            Ok(Some(Value::I32(f.iter().enumerate().map(|(i, b)| i32::from(*b) << i).sum())))
        });
        on(vm, e, owner, &[set], 1, false, move |e, _, a| {
            let id = e.world()?.id(&a[0])?;
            let v = a[1].as_i32()?;
            props::update_fields(e, id, |f| {
                for (i, x) in ["X", "Y", "Z"].iter().enumerate() {
                    props::set_field(f, &format!("{prefix}{x}"), managed::Value::Bool(v & (1 << i) != 0));
                }
            })?;
            Ok(None)
        });
    }
    // ParentConstraint per-source offsets.
    for (prop, field) in [("translationOffsets", "m_TranslationOffsets"), ("rotationOffsets", "m_RotationOffsets")] {
        let get: &'static str = Box::leak(format!("get_{prop}").into_boxed_str());
        let set: &'static str = Box::leak(format!("set_{prop}").into_boxed_str());
        on(vm, e, PAC, &[get], 0, false, move |e, vm, a| {
            let id = e.world()?.id(&a[0])?;
            let values: Vec<Vec3> = props::with_fields(e, id, |f, _| match props::field(f, field) { Some(managed::Value::Array(v)) => v.iter().map(|x| props::floats(Some(x), 3).map_or(Vec3::ZERO, |c| Vec3::new(c[0], c[1], c[2]))).collect(), _ => Vec::new() })?;
            let items = values.into_iter().map(|v| e.layouts.new_vec3(vm, v)).collect::<R<Vec<_>>>()?;
            let ty = e.managed_type(vm, "UnityEngine.Vector3")?;
            Ok(Some(Value::Object(vm.new_array(ty, items)?)))
        });
        on(vm, e, PAC, &[set], 1, false, move |e, vm, a| {
            let id = e.world()?.id(&a[0])?;
            let items = if a[1].is_null() { Vec::new() } else { vm.array_values(&a[1])? };
            let values = items.iter().map(|v| e.layouts.vec3(vm, v).map(|v| managed::Value::Floats(v.to_array().to_vec()))).collect::<R<Vec<_>>>()?;
            props::update_fields(e, id, |f| props::set_field(f, field, managed::Value::Array(values)))?;
            Ok(None)
        });
        let get_one: &'static str = if prop.starts_with("translation") { "GetTranslationOffsetInternal_Injected" } else { "GetRotationOffsetInternal_Injected" };
        let set_one: &'static str = if prop.starts_with("translation") { "SetTranslationOffsetInternal_Injected" } else { "SetRotationOffsetInternal_Injected" };
        on(vm, e, PAC, &[get_one], 2, false, move |e, vm, a| {
            let id = e.world()?.id(&a[0])?;
            let i = a[1].as_i32()? as usize;
            let v = props::with_fields(e, id, |f, _| match props::field(f, field) { Some(managed::Value::Array(v)) => v.get(i).and_then(|x| props::floats(Some(x), 3)), _ => None })?;
            let v = v.map_or(Vec3::ZERO, |c| Vec3::new(c[0], c[1], c[2]));
            e.layouts.put_vec3(vm, &a[2], v)?;
            Ok(None)
        });
        on(vm, e, PAC, &[set_one], 2, false, move |e, vm, a| {
            let id = e.world()?.id(&a[0])?;
            let i = a[1].as_i32()? as usize;
            if i >= source_list(e, id)?.0.len() {
                return Err(host("constraint offset index out of range"));
            }
            let v = e.layouts.vec3(vm, &a[2])?;
            props::update_fields(e, id, |f| {
                let mut list = match props::field(f, field) { Some(managed::Value::Array(v)) => v.clone(), _ => Vec::new() };
                if list.len() <= i {
                    list.resize(i + 1, managed::Value::Floats(vec![0.0; 3]));
                }
                list[i] = managed::Value::Floats(v.to_array().to_vec());
                props::set_field(f, field, managed::Value::Array(list));
            })?;
            Ok(None)
        });
    }
    let _ = (bool_arg, boolean);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::native::{bind::{core, playerloop}, lifecycle, session};

    fn setup() -> anyhow::Result<(Shared, Runtime, i32)> {
        let dir = std::path::PathBuf::from(std::env::var("UNITY_FRAMEWORK_DIR")?);
        let version = std::env::var("UNITY_FRAMEWORK_VERSION")?;
        let mut vm = Runtime::with_game_config(Default::default());
        for name in ["UnityEngine.CoreModule.dll", "UnityEngine.AnimationModule.dll"] {
            vm.load_assembly(&std::fs::read(dir.join(name))?)?;
        }
        let e = session::empty_engine(&version, [64, 64]);
        crate::native::bind::install(&mut vm, &e);
        let scene = e.world()?.new_scene("Constraints", "Constraints.unity", 0);
        e.world()?.active_scene = scene;
        let go = core::create_game_object(&e, &mut vm, None, "source", false)?;
        let source = e.world()?.transform_of(go)?;
        Ok((e, vm, source))
    }

    fn attach(e: &Engine, vm: &mut Runtime, source: i32, kind: C) -> R<(i32, i32)> {
        let name = OWNERS.iter().find(|(_, k)| *k == kind).unwrap().0;
        let ty = e.managed_type(vm, name)?;
        let go = core::create_game_object(e, vm, None, "target", false)?;
        let id = core::add_component(e, vm, go, &ty)?;
        store_sources(e, id, kind, vec![source_value(e, Some(source), 1.)?], None)?;
        Ok((id, e.world()?.transform_of(go)?))
    }

    #[test]
    #[ignore = "set UNITY_FRAMEWORK_DIR and UNITY_FRAMEWORK_VERSION to an original Mono player"]
    fn constraint_poses_apply_in_default_lifecycle_without_reentrant_world_lock() -> anyhow::Result<()> {
        let (e, mut vm, source) = setup()?;
        let mut targets = Vec::new();
        for (_, kind) in OWNERS {
            let (_, tr) = attach(&e, &mut vm, source, kind)?;
            targets.push((kind, tr));
        }
        let p = Vec3::X * 4.;
        let q = Quat::from_rotation_y(0.6);
        let s = Vec3::new(2., 3., 4.);
        {
            let mut w = e.world()?;
            w.set_world_position(source, p)?;
            w.set_world_rotation(source, q)?;
            w.tr_mut(source)?.scale = s;
            w.mark_scale_changed(source);
        }
        super::super::frame(&e, &mut vm)?;
        for &(_, tr) in &targets {
            let w = e.world()?;
            assert_eq!(w.world_position(tr)?, Vec3::ZERO);
            assert_eq!(w.world_rotation(tr)?, Quat::IDENTITY);
            assert_eq!(w.tr(tr)?.scale, Vec3::ONE);
        }
        lifecycle::frame(&e, &mut vm)?;
        let w = e.world()?;
        for (kind, tr) in targets {
            let position = if matches!(kind, C::Position | C::Parent) { p } else { Vec3::ZERO };
            let forward = match kind {
                C::Rotation | C::Parent => q * Vec3::Z,
                C::Aim | C::LookAt => Vec3::X,
                _ => Vec3::Z,
            };
            let scale = if kind == C::Scale { s } else { Vec3::ONE };
            assert!(w.world_position(tr)?.abs_diff_eq(position, 1e-5), "{kind:?}");
            assert!((w.world_rotation(tr)? * Vec3::Z).abs_diff_eq(forward, 1e-5), "{kind:?}");
            assert!(w.tr(tr)?.scale.abs_diff_eq(scale, 1e-5), "{kind:?}");
        }
        Ok(())
    }

    #[test]
    #[ignore = "set UNITY_FRAMEWORK_DIR and UNITY_FRAMEWORK_VERSION to an original Mono player"]
    fn constraint_pose_respects_mirrored_and_sheared_parent_frames() -> anyhow::Result<()> {
        let (e, mut vm, source) = setup()?;
        let (_, child) = attach(&e, &mut vm, source, C::Parent)?;
        let (_, scaled) = attach(&e, &mut vm, source, C::Scale)?;
        let pivot = core::create_game_object(&e, &mut vm, None, "rotated", false)?;
        let pivot = e.world()?.transform_of(pivot)?;
        let ancestor = core::create_game_object(&e, &mut vm, None, "ancestor", false)?;
        let ancestor = e.world()?.transform_of(ancestor)?;
        {
            let mut w = e.world()?;
            w.tr_mut(ancestor)?.scale = Vec3::new(-3., 1.4, 2.);
            w.mark_scale_changed(ancestor);
            w.set_parent(pivot, Some(ancestor), false)?;
            w.set_local_rotation(pivot, Quat::from_rotation_z(0.63))?;
            w.set_parent(source, Some(pivot), false)?;
            w.set_local_position(source, Vec3::new(0.3,-1.,0.4))?;
            w.set_local_rotation(source, Quat::from_rotation_y(0.42))?;
            w.set_parent(scaled, Some(pivot), false)?;
            w.set_local_rotation(scaled, Quat::from_rotation_x(-0.58))?;
        }
        lifecycle::frame(&e, &mut vm)?;
        let w = e.world()?;
        assert!(w.world_rotation(child)?.dot(w.world_rotation(source)?).abs() > 0.99999);
        assert!(w.world_position(child)?.abs_diff_eq(w.world_position(source)?, 1e-5));
        assert!(w.lossy_scale(scaled)?.abs_diff_eq(w.lossy_scale(source)?, 1e-5));
        Ok(())
    }

    #[test]
    #[ignore = "set UNITY_FRAMEWORK_DIR and UNITY_FRAMEWORK_VERSION to an original Mono player"]
    fn constraint_pose_parent_masks_and_offsets_follow_source_slots() -> anyhow::Result<()> {
        let (e, mut vm, source) = setup()?;
        let (id, target) = attach(&e, &mut vm, source, C::Parent)?;
        let owner = "UnityEngine.Animations.ParentConstraint";
        let asm = e.managed_type(&vm, owner)?.assembly;
        let this = e.world()?.wrapper(id)?;
        let call = |vm: &mut Runtime, method: &str, args: &[Value]| -> anyhow::Result<_> {
            let m = vm.find_method(asm, owner, method, args.len())?;
            let mut params = vec![this.clone()];
            params.extend_from_slice(args);
            Ok(vm.invoke(m, &params)?)
        };
        // A null first source cannot contribute, but still owns offset 0.
        store_sources(&e, id, C::Parent, vec![
            source_value(&e, None, 1.)?, source_value(&e, Some(source), 1.)?
        ], None)?;
        for (slot, offset) in [(0, Vec3::X * 7.), (1, Vec3::Y * 3.)] {
            let value = e.layouts.new_vec3(&mut vm, offset)?;
            call(&mut vm, "SetTranslationOffset", &[Value::I32(slot), value])?;
        }
        let base = Quat::from_rotation_z(0.4);
        let yaw = Quat::from_rotation_y(0.65);
        e.world()?.set_world_rotation(target, base)?;
        e.world()?.set_world_rotation(source, yaw)?;
        call(&mut vm, "set_rotationAxis", &[Value::I32(2)])?;
        for count in [2, 1] {
            lifecycle::frame(&e, &mut vm)?;
            assert_eq!(source_list(&e, id)?.0.len(), count);
            let p = e.world()?.world_position(target)?;
            let q = e.world()?.world_rotation(target)?;
            assert!(p.abs_diff_eq(Vec3::Y * 3., 1e-5), "{p:?}");
            assert!(q.dot(yaw * base).abs() > 0.99999, "{q:?}");
            if count == 2 {
                call(&mut vm, "RemoveSource", &[Value::I32(0)])?;
                let v = call(&mut vm, "GetTranslationOffset", &[Value::I32(0)])?.unwrap();
                assert!(e.layouts.vec3(&mut vm, &v)?.abs_diff_eq(Vec3::Y * 3., 1e-5));
            }
        }
        call(&mut vm, "set_rotationAxis", &[Value::I32(0)])?;
        e.world()?.set_world_rotation(target, base)?;
        lifecycle::frame(&e, &mut vm)?;
        assert!(e.world()?.world_rotation(target)?.dot(base).abs() > 0.99999);
        Ok(())
    }

    #[test]
    #[ignore = "set UNITY_FRAMEWORK_DIR and UNITY_FRAMEWORK_VERSION to an original Mono player"]
    fn constraint_pose_follows_player_loop_phase_and_delegate() -> anyhow::Result<()> {
        const LATE: &str = "ScriptRunBehaviourLateUpdate";
        const SOLVE: &str = "ConstraintManagerUpdate";
        let (e, mut vm, source) = setup()?;
        let (id, target) = attach(&e, &mut vm, source, C::Position)?;
        let entry = |name: &str, children: i32| playerloop::Entry {
            name: name.into(), ty: None, delegate: None, update_fn: 1, condition_fn: 0, children,
        };
        // A foreign late callback observes the pose and changes the source.
        // Moving the native step relative to it must change the result.
        for (order, replace, observed, result) in [
            (vec![LATE, SOLVE], false, 0., 7.),
            (vec![SOLVE, LATE], false, 4., 4.),
            (vec![LATE, SOLVE], true, 0., 0.),
            (vec![LATE], false, 0., 0.),
        ] {
            e.world()?.set_world_position(target, Vec3::ZERO)?;
            e.world()?.set_world_position(source, Vec3::X * 4.)?;
            let n = order.len() as i32;
            let mut entries = vec![entry("", n + 1), entry("PreLateUpdate", n)];
            entries.extend(order.iter().map(|name| entry(name, 0)));
            let mut seen = None;
            playerloop::run_entries(&e, &mut vm, &entries, &mut |index, _| {
                match entries[index].name.as_str() {
                    LATE => {
                        seen = Some(e.world()?.world_position(target)?.x);
                        e.world()?.set_world_position(source, Vec3::X * 7.)?;
                        Ok(true)
                    }
                    SOLVE => Ok(replace),
                    _ => Ok(false),
                }
            })?;
            assert_eq!(seen, Some(observed));
            assert_eq!(e.world()?.world_position(target)?, Vec3::X * result);
        }
        // A loop with animation and late scripts but no constraint step
        // must not run either an implicit solve or a default-loop fallback.
        e.player_loop()?.custom = Some(vec![
            entry("", 3), entry("PreLateUpdate", 2),
            entry("DirectorUpdateAnimationBegin", 0), entry(LATE, 0),
        ]);
        lifecycle::frame(&e, &mut vm)?;
        assert_eq!(e.world()?.world_position(target)?, Vec3::ZERO);
        e.player_loop()?.custom = Some(vec![entry("", 2), entry("PreLateUpdate", 1), entry(SOLVE, 0)]);
        core::set_behaviour_enabled(&e, &mut vm, id, false, false)?;
        lifecycle::frame(&e, &mut vm)?;
        assert_eq!(e.world()?.world_position(target)?, Vec3::ZERO);
        core::set_behaviour_enabled(&e, &mut vm, id, true, false)?;
        lifecycle::frame(&e, &mut vm)?;
        assert_eq!(e.world()?.world_position(target)?, Vec3::X * 7.);
        Ok(())
    }

    #[test]
    fn aim_rotation_points_the_aim_axis_and_keeps_up() {
        let q = aim_rotation(Vec3::Z, Vec3::Y, Vec3::X, Some(Vec3::Y));
        assert!((q * Vec3::Z).abs_diff_eq(Vec3::X, 1e-5));
        assert!((q * Vec3::Y).abs_diff_eq(Vec3::Y, 1e-5));
        let q = aim_rotation(Vec3::X, Vec3::Y, Vec3::new(0.0, 0.0, -1.0), Some(Vec3::Y));
        assert!((q * Vec3::X).abs_diff_eq(Vec3::NEG_Z, 1e-5));
        assert!((q * Vec3::Y).abs_diff_eq(Vec3::Y, 1e-5));
    }
}
