// SPDX-License-Identifier: MPL-2.0
//! `LightProbes` over the baked asset `LightmapSettings.m_LightProbes`
//! names (class 258: `m_Data.m_Positions`, `m_Data.m_Tetrahedralization`,
//! `m_BakedCoefficients`, `m_BakedLightOcclusion`).
//!
//! Interpolation follows the 2019.4 player: the tetrahedron walk starts at
//! the renderer's last cell (else 0) and moves across the face opposite the
//! smallest weight; inner cells weigh by the stored 3x4 matrix applied to
//! `p - v3`; outer cells (index 3 < 0) solve the hull-ray polynomial (cubic
//! for -1, quadratic otherwise), move the face along its hull rays and take
//! the triangle's barycentric weights. The SH is the weighted sum of baked
//! coefficients; occlusion sums each probe's occlusion into its shadow-mask
//! channel and leaves unused channels at 1. Without probes the ambient probe
//! is returned. Realtime (Enlighten) probe contributions are not added.
use super::on;
use crate::managed::{self, Fields};
use crate::native::bind::{auto, props};
use crate::native::math::{boolean, put};
use crate::native::{Engine, R, Shared, host};
use crysirror_dotnet::clr::{Runtime, Value};
use glam::Vec3;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

mod modern_self;
mod batch;
mod data;
mod arrays;
mod contexts;
mod selection;
mod scene;

const LP: &str = "UnityEngine.LightProbes";
const SH: &str = "UnityEngine.Rendering.SphericalHarmonicsL2";
const QUERY: &str = "UnityEngine.LightProbesQuery";
const QUERY_SINGLE: &str = "CalculateInterpolatedLightAndOcclusionProbe_Injected";

pub(crate) type ProbeSample = ([f32; 27], [f32; 4]);

#[derive(Clone, Copy)]
struct Tet {
    indices: [i32; 4],
    neighbors: [i32; 4],
    matrix: [f32; 12],
}

#[derive(Default)]
pub(crate) struct Probes {
    positions: Vec<Vec3>,
    coefficients: Vec<[f32; 27]>,
    /// (occlusion, mask channel) × 4 per probe.
    occlusion: Vec<[(f32, i8); 4]>,
    tets: Vec<Tet>,
    rays: Vec<Vec3>,
    // The same renderer ID can refer to a different component in another
    // engine, and a cell index only makes sense for this tetrahedralization.
    hints: Mutex<HashMap<i32, i32>>,
}

fn vec3(v: &managed::Value) -> R<Vec3> {
    props::floats(Some(v), 3)
        .and_then(|v| <[f32; 3]>::try_from(v).ok())
        .map(Vec3::from_array)
        .ok_or_else(|| host("invalid baked light probe Vector3"))
}

fn ints(s: &Fields, name: &str) -> [i32; 4] {
    let mut out = [-1; 4];
    for (i, o) in out.iter_mut().enumerate() {
        if let Some(v) = s.int(&format!("{name}[{i}]")) {
            *o = v as i32;
        }
    }
    out
}

fn array<'a>(f: &'a Fields, path: &str) -> &'a [managed::Value] {
    match props::field(f, path) {
        Some(managed::Value::Array(v)) => v,
        _ => &[],
    }
}

// Reading a count must not decode all coefficients or discard cells whose
// matrices are not materialized yet while an asset is being constructed.
const POSITIONS: &str = "m_Data.m_Positions";
const CELLS: &str = "m_Data.m_Tetrahedralization.m_Tetrahedra";

fn row_count(f: &Fields, path: &str) -> R<usize> {
    match props::field(f, path) {
        Some(managed::Value::Array(rows)) => Ok(rows.len()),
        None => Ok(0),
        _ => Err(host(format!("invalid light probe array {path}"))),
    }
}

fn count_value(e: &Engine, id: i32, path: &str) -> R<Option<Value>> {
    let count = props::with_fields(e, id, |f, _| row_count(f, path))??;
    Ok(Some(Value::I32(i32::try_from(count).map_err(|_| host("light probe count overflow"))?)))
}

// TypeTree packs float[] and SInt8[] in baked assets. Script-written
// LightProbeOcclusion rows use scalar arrays. Keep -1 as the unused channel.
fn occlusion_value(f: &Fields, i: usize) -> Option<f32> {
    match f.get("m_Occlusion")? {
        managed::Value::Floats(v) => v.get(i).copied(),
        managed::Value::Array(v) => props::num(v.get(i)).map(|x| x as f32),
        _ => None,
    }
}

fn occlusion_channel(f: &Fields, i: usize) -> Option<i8> {
    match f.get("m_OcclusionMaskChannel").or_else(|| f.get("m_ShadowMaskChannel"))? {
        managed::Value::Bytes(v) => v.get(i).map(|&x| x as i8),
        managed::Value::Array(v) => props::num(v.get(i)).map(|x| x as i8),
        _ => None,
    }
}

// Type trees store named e00..e23 in row order. The native flat cell
// and weights() use four columns of three elements (including translation).
fn cell_matrix(s: &Fields) -> Option<[f32; 12]> {
    let value = s.get("matrix")?;
    if let managed::Value::Struct(m) = value && m.get("e00").is_some() {
        const COLUMNS: [&str; 12] = [
            "e00","e10","e20", "e01","e11","e21", "e02","e12","e22", "e03","e13","e23",
        ];
        let mut out = [0.; 12];
        for (v, name) in out.iter_mut().zip(COLUMNS) {
            *v = m.float(name)? as f32;
        }
        return Some(out);
    }
    props::floats(Some(value), 12)?.get(..12)?.try_into().ok()
}

#[cfg(test)]
fn parse(f: &Fields) -> Probes {
    try_parse(f).expect("well-formed LightProbes fixture")
}

fn try_parse(f: &Fields) -> R<Probes> {
    let positions = array(f, POSITIONS).iter().map(vec3).collect::<R<Vec<_>>>()?;
    let rays = array(f, "m_Data.m_Tetrahedralization.m_HullRays").iter().map(vec3).collect::<R<Vec<_>>>()?;
    let tets = array(f, CELLS)
        .iter()
        .filter_map(|t| {
            let managed::Value::Struct(s) = t else { return None };
            let matrix = cell_matrix(s)?;
            Some(Tet { indices: ints(s, "indices"), neighbors: ints(s, "neighbors"), matrix })
        })
        .collect();
    let coefficients = array(f, "m_BakedCoefficients")
        .iter()
        .map(super::sh::baked_row)
        .collect::<R<Vec<_>>>()?;
    let occlusion = array(f, "m_BakedLightOcclusion")
        .iter()
        .map(|o| {
            let mut out = [(0.0, -1i8); 4];
            if let managed::Value::Struct(s) = o {
                for (i, slot) in out.iter_mut().enumerate() {
                    *slot = (occlusion_value(s, i).unwrap_or(0.), occlusion_channel(s, i).unwrap_or(-1));
                }
            }
            out
        })
        .collect();
    Ok(Probes { positions, coefficients, occlusion, tets, rays, hints: Mutex::default() })
}

/// The LightProbes object `LightmapSettings` currently uses.
fn current(e: &Engine, vm: &mut Runtime) -> R<Option<i32>> {
    let active = e.world()?.active_scene;
    scene::resolve(e, vm, active, false)
}

fn probes(e: &Engine, id: i32) -> R<Probes> {
    props::with_fields(e, id, |f, _| try_parse(f))?
}

fn barycentric(a: Vec3, b: Vec3, c: Vec3, p: Vec3) -> [f32; 3] {
    let (v0, v1, v2) = (b - a, c - a, p - a);
    let (d00, d01, d11) = (v0.dot(v0), v0.dot(v1), v1.dot(v1));
    let (d20, d21) = (v2.dot(v0), v2.dot(v1));
    let denom = d00 * d11 - d01 * d01;
    if denom == 0.0 {
        return [1.0, 0.0, 0.0];
    }
    let v = (d11 * d20 - d01 * d21) / denom;
    let w = (d00 * d21 - d01 * d20) / denom;
    [1.0 - v - w, v, w]
}

/// The roots of `t³ + a t² + b t + c` (one or three), as the player solves it.
fn cubic(a: f64, b: f64, c: f64) -> Vec<f64> {
    let a3 = a / 3.0;
    let p = b / 3.0 - a3 * a3;
    let q = a3 * a3 * a3 - a3 * b * 0.5 + c * 0.5;
    let p3 = p * p * p;
    let d = q * q + p3;
    if d <= 0.0 {
        let r = (-p3).sqrt();
        let phi = (-(q / r)).clamp(-1.0, 1.0).acos();
        let s = r.powf(1.0 / 3.0);
        let k = s - p / s;
        let tau = f64::from(std::f32::consts::TAU);
        vec![(phi / 3.0).cos() * k - a3, ((phi + tau) / 3.0).cos() * k - a3, ((phi + 2.0 * tau) / 3.0).cos() * k - a3]
    } else {
        let u = d.sqrt() - q;
        let s = if u <= 0.0 { -(-u).powf(1.0 / 3.0) } else { u.powf(1.0 / 3.0) };
        vec![s - (p / s + a3)]
    }
}

fn outer_weights(pr: &Probes, t: &Tet, p: Vec3) -> [f32; 4] {
    let pos = |i: i32| pr.positions.get(i as usize).copied().unwrap_or(Vec3::ZERO);
    let ray = |i: i32| pr.rays.get(i as usize).copied().unwrap_or(Vec3::ZERO);
    let (a, b, c) = (pos(t.indices[0]), pos(t.indices[1]), pos(t.indices[2]));
    if (c - a).cross(b - a).dot(p - a) < 0.0 {
        return [0.0, 0.0, 0.0, -1.0];
    }
    let m = &t.matrix;
    let coef = |r: usize| p.x * m[r] + p.y * m[3 + r] + p.z * m[6 + r] + m[9 + r];
    let (k2, k1, k0) = (coef(0), coef(1), coef(2));
    let s = if t.indices[3] == -1 {
        let roots = cubic(f64::from(k2), f64::from(k1), f64::from(k0));
        if roots.len() == 1 {
            roots[0] as f32
        } else {
            let mut best = roots.iter().copied().fold(f64::MIN, f64::max);
            for r in &roots {
                if *r >= 0.0 {
                    best = r.min(best);
                }
            }
            best as f32
        }
    } else if k2.abs() >= 1e-5 {
        let disc = k1 * k1 - 4.0 * k2 * k0;
        if disc >= 0.0 { (disc.sqrt() - k1) * (0.5 / k2) } else { 0.0 }
    } else if k1.abs() > 1e-5 {
        -(k0 / k1)
    } else {
        0.0
    };
    let w = barycentric(a + s * ray(t.indices[0]), b + s * ray(t.indices[1]), c + s * ray(t.indices[2]), p);
    [w[0], w[1], w[2], 0.0]
}

fn weights(pr: &Probes, t: &Tet, p: Vec3) -> [f32; 4] {
    if t.indices[3] < 0 {
        return outer_weights(pr, t, p);
    }
    let v3 = pr.positions.get(t.indices[3] as usize).copied().unwrap_or(Vec3::ZERO);
    let d = p - v3;
    let m = &t.matrix;
    let w = |r: usize| d.x * m[r] + d.y * m[3 + r] + d.z * m[6 + r];
    let (w0, w1, w2) = (w(0), w(1), w(2));
    [w0, w1, w2, 1.0 - w0 - w1 - w2]
}

/// The cell containing `p` and its weights, walking from `start`.
fn locate(pr: &Probes, p: Vec3, start: i32) -> (i32, [f32; 4]) {
    let n = pr.tets.len() as i32;
    let mut cell = if start < 0 || start >= n { 0 } else { start };
    let (mut prev, mut before) = (-1, -1);
    let mut w = [0f32; 4];
    for _ in 0..n {
        let t = &pr.tets[cell as usize];
        w = weights(pr, t, p);
        if w.iter().all(|x| *x >= 0.0) || cell == before {
            break;
        }
        before = prev;
        prev = cell;
        let next = if w[1] > w[0] && w[2] > w[0] && w[3] > w[0] {
            0
        } else if w[2] > w[1] && w[3] > w[1] {
            1
        } else if w[3] <= w[2] {
            3
        } else {
            2
        };
        cell = t.neighbors[next];
        if cell < 0 || cell >= n {
            break;
        }
    }
    (cell, w)
}

/// Return the cell and its sample together. A query's incoming cell can be
/// in a disconnected probe set that a fresh walk from zero cannot reach.
fn query(e: &Engine, pr: &Probes, p: Vec3, start: i32) -> R<(i32, ProbeSample)> {
    if pr.tets.is_empty() {
        return Ok((start, (super::extras::ambient_sh(e)?, [1.0; 4])));
    }
    let (cell, w) = locate(pr, p, start);
    let mut sh = [0f32; 27];
    let mut occlusion = [0f32; 4];
    let mut used = [false; 4];
    let Some(t) = pr.tets.get(cell as usize) else { return Ok((cell, (sh, [1.0; 4]))) };
    let count = if t.indices[3] < 0 { 3 } else { 4 };
    for k in 0..count {
        let i = t.indices[k] as usize;
        if let Some(c) = pr.coefficients.get(i) {
            for (s, v) in sh.iter_mut().zip(c) {
                *s += w[k] * v;
            }
        }
        for &(value, channel) in pr.occlusion.get(i).map_or(&[][..], |o| &o[..]) {
            if (0..4).contains(&channel) {
                occlusion[channel as usize] += w[k] * value;
                used[channel as usize] = true;
            }
        }
    }
    for (o, u) in occlusion.iter_mut().zip(used) {
        if !u {
            *o = 1.0;
        }
    }
    Ok((cell, (sh, occlusion)))
}

fn interpolate(e: &Engine, pr: &Probes, p: Vec3, renderer: Option<i32>) -> R<ProbeSample> {
    let Some(renderer) = renderer.filter(|_| !pr.tets.is_empty()) else {
        return Ok(query(e, pr, p, -1)?.1);
    };
    let hints = || pr.hints.lock().map_err(|_| host("light probe hint lock"));
    let start = hints()?.get(&renderer).copied().unwrap_or(-1);
    let (cell, sample) = query(e, pr, p, start)?;
    hints()?.insert(renderer, cell);
    Ok(sample)
}

impl Probes {
    pub(crate) fn sample_renderer(&self, e: &Engine, vm: &mut Runtime, id: i32) -> R<Option<ProbeSample>> {
        if self.tets.is_empty() || self.coefficients.is_empty() {
            return Ok(None);
        }
        let Some(anchor) = selection::blend_anchor(e, id)? else { return Ok(None) };
        let p = match props::object_id(e, vm, id, anchor)? {
            Some(tr) => e.world()?.world_position(tr)?,
            None => super::renderer::world_bounds(e, vm, id)?.0,
        };
        Ok(Some(interpolate(e, self, p, Some(id))?))
    }
}

/// One parsed tetrahedralization per live probe asset. Script writes through
/// update_fields advance the object revision even when the ID is unchanged.
#[derive(Default)]
pub(crate) struct ProbeCache {
    key: Option<(i32, u64)>,
    data: Arc<Probes>,
}

impl ProbeCache {
    pub(crate) fn read(&mut self, e: &Engine, vm: &mut Runtime) -> R<Arc<Probes>> {
        self.resolve(e, current(e, vm)?)
    }

    fn resolve(&mut self, e: &Engine, id: Option<i32>) -> R<Arc<Probes>> {
        let key = match id {
            Some(id) => Some((id, e.world()?.obj(id)?.rev)),
            None => None,
        };
        if self.key != key {
            self.data = match key {
                Some((id, _)) => Arc::new(probes(e, id)?),
                None => Default::default(),
            };
            self.key = key;
        }
        Ok(self.data.clone())
    }
}

// Resolve PPtrs before taking the probe lock: asset loading may invoke
// managed callbacks. Cache only the most recently sampled asset per engine.
fn script_probes(e: &Engine, id: Option<i32>) -> R<Arc<Probes>> {
    let mut state = e.probes.lock().map_err(|_| host("probe lock"))?;
    state.baked.resolve(e, id)
}

pub(crate) fn current_probes(e: &Engine, vm: &mut Runtime) -> R<Arc<Probes>> {
    script_probes(e, current(e, vm)?)
}

fn get_interpolated(e: &Engine, vm: &mut Runtime, position: &Value, renderer: &Value, out: &Value) -> R<Option<Value>> {
    let p = e.layouts.vec3(vm, position)?;
    let renderer = e.world()?.try_id(renderer);
    let pr = current_probes(e, vm)?;
    let (sh, _) = interpolate(e, &pr, p, renderer)?;
    let v = e.layouts.make(vm, SH, &sh)?;
    put(vm, out, v)?;
    Ok(None)
}

fn query_single(e: &Engine, vm: &mut Runtime, a: &[Value]) -> R<Option<Value>> {
    let [context, position, index, light, shade] = a else {
        return Err(host("unexpected LightProbesQuery sample ABI"));
    };
    contexts::require(e, context)?;
    let p = e.layouts.vec3(vm, position)?;
    let pr = current_probes(e, vm)?;
    let start = crate::native::math::deref(vm, index)?.as_i32()?;
    let (cell, (sh, occlusion)) = query(e, &pr, p, start)?;
    if !pr.tets.is_empty() {
        put(vm, index, Value::I32(cell))?;
    }
    let v = e.layouts.make(vm, SH, &sh)?;
    put(vm, light, v)?;
    let v = e.layouts.make(vm, "UnityEngine.Vector4", &occlusion)?;
    put(vm, shade, v)?;
    Ok(None)
}

// From 2023 the wrapper planner binds the by-value Vector3 method instead
// of its underlying icall. This particular icall can share the handler:
// vec3() also reads a byref, and the other four arguments are unchanged.
fn install_query_single(vm: &mut Runtime, e: &Shared) {
    use crysirror_dotnet::clr::{metadata::TypeSig, runtime::MethodKey};
    on(vm, e, QUERY, &[QUERY_SINGLE], 5, true, query_single);
    // The ABI is fully described by the static byref signature below.
    // Reject contradictory platform metadata without requiring a single player build.
    if props::mono6::conflicting_core_target(vm, e) { return; }
    let Some((asm, _)) = vm.assemblies().find(|(_, a)| a.name == "UnityEngine.CoreModule") else { return };
    let (Ok(owner), Ok(v3), Ok(sh), Ok(v4)) = (
        vm.find_type(asm, QUERY), vm.find_type(asm, "UnityEngine.Vector3"),
        vm.find_type(asm, SH), vm.find_type(asm, "UnityEngine.Vector4"),
    ) else { return };
    let byref = |t| TypeSig::ByRef(Box::new(t));
    let params = [
        TypeSig::I, byref(TypeSig::ValueType(v3.token)), byref(TypeSig::I4),
        byref(TypeSig::ValueType(sh.token)), byref(TypeSig::ValueType(v4.token)),
    ];
    if !vm.find_method(asm, QUERY, QUERY_SINGLE, params.len())
        .and_then(|m| vm.assembly(asm)?.method(m.token))
        .is_ok_and(|m| m.owner == owner.token && super::matches_static_icall(m, &params, &TypeSig::Void))
    {
        return;
    }
    let key = MethodKey::new(QUERY, QUERY_SINGLE, &[
        "System.IntPtr", "UnityEngine.Vector3&", "System.Int32&",
        "UnityEngine.Rendering.SphericalHarmonicsL2&", "UnityEngine.Vector4&",
    ], true);
    if !vm.has_exact_binding(&key) {
        let e = e.clone();
        vm.bind(key, move |vm, args| query_single(&e, vm, args));
    }
}

pub(crate) fn install(vm: &mut Runtime, e: &Shared) {
    modern_self::install(vm, e);
    data::install(vm, e);
    selection::install(vm, e);
    // 2018.1.9f2 Win64 CoreModule, MethodDefs 1472/1473. This is the
    // editor's authoring component, separate from the baked LightProbes.
    // https://docs.unity3d.com/2018.1/Documentation/ScriptReference/LightProbeGroup-probePositions.html
    // The Player exposes an empty Vector3[] and leaves authoring data
    // untouched on assignment. Win64 name slot 1404220 maps via 1404238
    // to RVA 943130 (ret 0) for the setter. Override the serialized getter too.
    if e.unity_version == "2018.1.9f2" && e.build_target == Some(19) {
        const GROUP: &str = "UnityEngine.LightProbeGroup";
        on(vm, e, GROUP, &["get_probePositions"], 0, false, |e, vm, _| {
            let ty = e.managed_type(vm, "UnityEngine.Vector3")?;
            Ok(Some(Value::Object(vm.new_array(ty, Vec::new())?)))
        });
        on(vm, e, GROUP, &["set_probePositions"], 1, false, |_, _, _| Ok(None));
    }
    // Pre-SphericalHarmonicsL2 versions pass all 27 coefficients in a
    // flat Single[] and select the probe set with an explicit receiver.
    on(vm, e, LP, &["get_coefficients"], 0, false, |e, vm, a| {
        let id = e.world()?.id(&a[0])?;
        let flat = probes(e, id)?.coefficients.into_iter().flatten().map(Value::F32).collect();
        Ok(Some(Value::Object(vm.new_array(crysirror_dotnet::clr::TypeHandle::builtin(12), flat)?)))
    });
    on(vm, e, LP, &["set_coefficients"], 1, false, |e, vm, a| {
        let id = e.world()?.id(&a[0])?;
        let count = props::with_fields(e, id, |f, _| row_count(f, POSITIONS))??;
        let values = vm.array_values(&a[1])?;
        if count.checked_mul(27) != Some(values.len()) {return Err(host("LightProbes requires 27 floats per probe"));}
        let mut rows = Vec::with_capacity(count);
        for row in values.chunks_exact(27) {
            let floats = row.iter().map(crate::native::math::f32_arg).collect::<R<Vec<_>>>()?;
            rows.push(managed::Value::Floats(floats));
        }
        props::update_fields(e, id, |f| props::set_field(f, "m_BakedCoefficients", managed::Value::Array(rows)))?;
        Ok(None)
    });
    on(vm, e, LP, &["INTERNAL_CALL_GetInterpolatedLightProbe"], 4, true, |e, vm, a| {
        let p = e.layouts.vec3(vm, &a[1])?;
        let renderer = e.world()?.try_id(&a[2]);
        let array = a[3].as_object()?;
        if vm.array_values(&a[3])?.len() < 27 {return Err(host("Light probe output needs 27 floats"));}
        let pr = if a[0].is_null() {current_probes(e, vm)?} else {
            let id = e.world()?.id(&a[0])?;
            script_probes(e, Some(id))?
        };
        let (sh, _) = interpolate(e, &pr, p, renderer)?;
        for (index, x) in sh.into_iter().enumerate() {
            vm.write_byref(&crysirror_dotnet::clr::value::ManagedByRef::ArrayElement {array, index}, Value::F32(x))?;
        }
        Ok(None)
    });
    on(vm, e, LP, &["GetInterpolatedProbe_Injected", "INTERNAL_CALL_GetInterpolatedProbe"], 3, true, |e, vm, a| {
        get_interpolated(e, vm, &a[0], &a[1], &a[2])
    });
    on(vm, e, LP, &[
        "Internal_CalculateInterpolatedLightAndOcclusionProbes",
        "CalculateInterpolatedLightAndOcclusionProbes_Internal",
    ], 4, true, batch::calculate);
    // `LightProbesQuery` (2022.2+): the same samples through plain memory,
    // with the enclosing cell carried between calls.
    on(vm, e, QUERY, &["Create"], 0, true, contexts::create);
    on(vm, e, QUERY, &["Destroy"], 1, true, contexts::destroy);
    install_query_single(vm, e);
    on(vm, e, QUERY, &["CalculateInterpolatedLightAndOcclusionProbes"], 6, true, contexts::batch);
    on(vm, e, LP, &["GetCount"], 0, true, |e, vm, _| Ok(Some(Value::I32(current_probes(e, vm)?.positions.len() as i32))));
    // A renderer without lightmaps may use probes; lightmapped renderers
    // only in the player's mixed-lighting configurations, not modelled here.
    on(vm, e, LP, &["AreLightProbesAllowed"], 1, true, |e, _, a| {
        let Some(id) = e.world()?.try_id(&a[0]) else { return Ok(boolean(false)) };
        let unlit = |v: f64| matches!(v as i64 & 0xFFFF, 0xFFFE | 0xFFFF);
        let index = props::get_num(e, id, "m_LightmapIndex", 65535.0)?;
        let dynamic = props::get_num(e, id, "m_LightmapIndexDynamic", 65535.0)?;
        Ok(boolean(unlit(index) && unlit(dynamic)))
    });
    // Baked tetrahedralization is used as loaded; there is no additive
    // probe set to merge.
    on(vm, e, LP, &["Tetrahedralize", "TetrahedralizeAsync"], 0, true, |_, _, _| Ok(None));
    scene::install(vm, e);
    on(vm, e, LP, &["get_positions"], 0, false, |e, vm, a| {
        let id = e.world()?.id(&a[0])?;
        let pr = probes(e, id)?;
        let ty = e.managed_type(vm, "UnityEngine.Vector3")?;
        let items = pr.positions.iter().map(|p| e.layouts.make(vm, "UnityEngine.Vector3", &p.to_array())).collect::<R<Vec<_>>>()?;
        Ok(Some(Value::Object(vm.new_array(ty, items)?)))
    });
    on(vm, e, LP, &["get_bakedProbes", "GetSHCoefficientsSelf"], 0, false, |e, vm, a| {
        let id = e.world()?.id(&a[0])?;
        let pr = probes(e, id)?;
        let ty = e.managed_type(vm, SH)?;
        let items = pr.coefficients.iter().map(|c| e.layouts.make(vm, SH, c)).collect::<R<Vec<_>>>()?;
        Ok(Some(Value::Object(vm.new_array(ty, items)?)))
    });
    on(vm, e, LP, &["set_bakedProbes"], 1, false, |e, vm, a| {
        let id = e.world()?.id(&a[0])?;
        let count = props::with_fields(e, id, |f, _| row_count(f, POSITIONS))??;
        let items = if a[1].is_null() { Vec::new() } else { vm.array_values(&a[1])? };
        if items.len() != count {
            e.warn(format!("LightProbes.bakedProbes: {} coefficients for {count} probes; ignored", items.len()));
            return Ok(None);
        }
        let mut rows = Vec::with_capacity(items.len());
        for item in &items {
            let sh = super::sh::read(vm, item)?;
            rows.push(managed::Value::Floats(sh.to_vec()));
        }
        props::update_fields(e, id, |f| props::set_field(f, "m_BakedCoefficients", managed::Value::Array(rows)))?;
        Ok(None)
    });
    on(vm, e, LP, &["get_count"], 0, false, |e, _, a| {
        let id = e.world()?.id(&a[0])?;
        count_value(e, id, POSITIONS)
    });
    on(vm, e, LP, &["get_cellCount"], 0, false, |e, _, a| {
        let id = e.world()?.id(&a[0])?;
        count_value(e, id, CELLS)
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cell_count_does_not_drop_partially_constructed_cells() -> anyhow::Result<()> {
        use crate::managed::Value as Field;
        let mut f = Fields::default();
        let cell = Field::Struct(Fields::default());
        props::set_field(&mut f, CELLS, Field::Array(vec![cell.clone(), cell]));
        props::set_field(&mut f, "m_BakedCoefficients", Field::Array(vec![Field::Floats(vec![0.; 4])]));
        assert_eq!(row_count(&f, CELLS)?, 2);
        assert_eq!(row_count(&f, POSITIONS)?, 0);
        props::set_field(&mut f, CELLS, Field::Int(2));
        assert!(row_count(&f, CELLS).is_err());
        Ok(())
    }

    #[test]
    fn cubic_roots_match_the_polynomial() {
        // (t - 1)(t - 2)(t - 3) = t³ - 6t² + 11t - 6
        let mut roots = cubic(-6.0, 11.0, -6.0);
        roots.sort_by(f64::total_cmp);
        for (r, want) in roots.iter().zip([1.0, 2.0, 3.0]) {
            assert!((r - want).abs() < 1e-6, "{roots:?}");
        }
        let one = cubic(0.0, 0.0, -8.0);
        assert_eq!(one.len(), 1);
        assert!((one[0] - 2.0).abs() < 1e-9);
    }

    #[test]
    fn named_probe_cell_matches_native_columns_under_shear() {
        use managed::Value as F;
        let rows = [[0.5, -0.25, 0., 7.], [0., 0.5, 0., -8.], [0., 0., 0.25, 9.]];
        let mut named = Fields::default();
        for (r, row) in rows.iter().enumerate() {
            for (c, &v) in row.iter().enumerate() {
                named.0.push((format!("e{r}{c}"), F::Float(v)));
            }
        }
        let matrix = |v| cell_matrix(&Fields(vec![("matrix".to_string(), v)])).unwrap();
        let m = matrix(F::Struct(named));
        let native = [0.5,0.,0., -0.25,0.5,0., 0.,0.,0.25, 7.,-8.,9.];
        assert_eq!(m, matrix(F::Floats(native.to_vec())));
        let base = Vec3::new(5., 8., 3.);
        let pr = Probes {
            positions: vec![base+Vec3::X*2.,base+Vec3::new(1.,2.,0.),base+Vec3::Z*4.,base],
            ..Default::default()
        };
        let t = Tet { indices:[0,1,2,3], neighbors:[-1;4], matrix:m };
        for (i, &v) in pr.positions.iter().enumerate() {
            assert_eq!(weights(&pr, &t, v), std::array::from_fn(|k| u8::from(k==i) as f32));
        }
    }

    #[test]
    fn renderer_walk_hint_belongs_to_one_baked_topology() -> anyhow::Result<()> {
        let e = crate::native::session::empty_engine("2022.2.23f1", [64, 64]);
        // Two cells overlap, so both are valid at x=.75. Only the second
        // contains x=1.25. Its hint must not escape into a replacement set.
        let probes = || {
            let matrix = [1., 0., 0., 0., 1., 0., 0., 0., 1., 0., 0., 0.];
            let vertices = [Vec3::X, Vec3::Y, Vec3::Z, Vec3::ZERO];
            let shifted = vertices.map(|p| p + Vec3::X * 0.25);
            Probes {
                positions: [vertices, shifted].concat(),
                coefficients: [[[2.; 27]; 4], [[7.; 27]; 4]].concat(),
                tets: vec![
                    Tet { indices: [0, 1, 2, 3], neighbors: [-1, -1, -1, 1], matrix },
                    Tet { indices: [4, 5, 6, 7], neighbors: [-1; 4], matrix },
                ],
                ..Default::default()
            }
        };
        let original = probes();
        let sample = |pr: &Probes, x: f32, renderer| {
            interpolate(&e, pr, Vec3::X * x, Some(renderer)).map(|v| v.0)
        };
        assert_eq!(sample(&original, 1.25, 9)?, [7.; 27]);
        assert_eq!(sample(&original, 0.75, 9)?, [7.; 27]);
        assert_eq!(sample(&original, 0.75, 8)?, [2.; 27]);
        assert_eq!(sample(&probes(), 0.75, 9)?, [2.; 27]);
        Ok(())
    }

    #[test]
    fn inner_cell_weights_reproduce_vertices() {
        // Unit tetrahedron with v3 at the origin: weights are p's coordinates.
        let pr = Probes {
            positions: vec![Vec3::X, Vec3::Y, Vec3::Z, Vec3::ZERO],
            tets: vec![Tet { indices: [0, 1, 2, 3], neighbors: [-1; 4], matrix: [1., 0., 0., 0., 1., 0., 0., 0., 1., 0., 0., 0.] }],
            ..Default::default()
        };
        let (cell, w) = locate(&pr, Vec3::new(0.25, 0.25, 0.25), 0);
        assert_eq!(cell, 0);
        assert_eq!(w, [0.25, 0.25, 0.25, 0.25]);
    }
}

#[cfg(test)]
mod skinned_tests;
