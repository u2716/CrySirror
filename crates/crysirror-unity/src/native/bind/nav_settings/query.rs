// SPDX-License-Identifier: MPL-2.0
//! `UnityEngine.Experimental.AI` NavMeshWorld and NavMeshQuery over the
//! baked surfaces. A `PolygonId` packs the surface instance key (high 32
//! bits; scene surfaces have the top bit) and the polygon index + 1.
//! Queries own a bounded open list and advance across UpdateFindPath calls.
//! Off-mesh links are not yet represented as polygons here.
mod path;
use path::Query;
use super::{baked, on};
use crate::native::{
    Engine, R, Shared, host,
    bind::extras::get_field,
    math::{boolean, put},
};
use crysirror_dotnet::clr::{Runtime, Value};
use glam::{Mat4, Vec3};
use std::collections::HashMap;
use std::sync::atomic::{AtomicIsize, Ordering};

const Q: &str = "UnityEngine.Experimental.AI.NavMeshQuery";
const W: &str = "UnityEngine.Experimental.AI.NavMeshWorld";
const FAILURE: i32 = 1 << 31;
const SUCCESS: i32 = 1 << 30;
const IN_PROGRESS: i32 = 1 << 29;
const INVALID_PARAM: i32 = 8;
const BUFFER_TOO_SMALL: i32 = 16;
const PARTIAL: i32 = 64;

// The process allocates distinct opaque tokens, but worlds, searches
// and result buffers belong to a single Engine and die with that engine.
#[derive(Default)]
pub(super) struct Store {
    world: Option<isize>,
    handles: HashMap<isize, Query>,
}

fn token() -> R<isize> {
    static NEXT: AtomicIsize = AtomicIsize::new(1);
    NEXT.fetch_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_add(1))
        .map_err(|_| host("NavMeshQuery handle space exhausted"))
}

impl Store {
    fn world(&mut self) -> R<isize> {
        if let Some(world) = self.world { return Ok(world); }
        let world = token()?;
        self.world = Some(world);
        Ok(world)
    }

    fn create(&mut self, world: isize, limit: usize) -> R<isize> {
        if self.world != Some(world) { return Err(host("foreign NavMeshWorld")); }
        let h = token()?;
        self.handles.insert(h, Query::new(limit));
        Ok(h)
    }

    fn get(&mut self, h: isize) -> R<&mut Query> {
        self.handles.get_mut(&h).ok_or_else(|| host("invalid NavMeshQuery handle"))
    }
}

#[test]
fn worlds_and_searches_are_owned_by_one_runtime() {
    let mut a = Store::default();
    let mut b = Store::default();
    let world = a.world().unwrap();
    assert_eq!(a.world().unwrap(), world);
    assert_ne!(b.world().unwrap(), world);
    assert!(b.create(world, 10).is_err());
    let handle = a.create(world, 10).unwrap();
    assert!(a.get(handle).is_ok());
    assert!(b.get(handle).is_err());
    a.handles.remove(&handle);
    assert!(a.get(handle).is_err());
}

fn on_query(
    vm: &mut Runtime, e: &Shared, names: &[&str], arity: usize,
    f: impl Fn(&Engine, &mut Runtime, &[Value]) -> R<Option<Value>> + Send + Sync + 'static,
) {
    on(vm, e, Q, names, arity, true, move |e, vm, a| {
        super::data(e)?.queries.get(a[0].as_native_int()?)?;
        f(e, vm, a)
    });
}

fn poly_id(key: u32, index: usize) -> u64 {
    (u64::from(key) << 32) | (index as u64 + 1)
}

/// Surface and polygon of a PolygonId.
fn resolve(surfaces: &[baked::QuerySurface], id: u64) -> Option<(&baked::QuerySurface, usize)> {
    let (key, index) = ((id >> 32) as u32, (id & 0xffff_ffff) as usize);
    let s = surfaces.iter().find(|s| s.key == key)?;
    let i = index.checked_sub(1)?;
    (i < s.surface.polygon_count()).then_some((s, i))
}

fn to_local(s: &baked::QuerySurface, p: Vec3) -> Vec3 {
    s.rotation.conjugate() * (p - s.position)
}

fn to_world(s: &baked::QuerySurface, p: Vec3) -> Vec3 {
    s.position + s.rotation * p
}

fn polygon_arg(vm: &mut Runtime, v: &Value) -> R<u64> {
    let p = crate::native::math::deref(vm, v)?;
    Ok(get_field(vm, &p, "polyRef")?.as_i64()? as u64)
}

fn location_arg(e: &Engine, vm: &mut Runtime, v: &Value) -> R<(u64, Vec3)> {
    let l = crate::native::math::deref(vm, v)?;
    let poly = get_field(vm, &l, "<polygon>k__BackingField")?;
    let id = get_field(vm, &poly, "polyRef")?.as_i64()? as u64;
    let pos = get_field(vm, &l, "<position>k__BackingField")?;
    Ok((id, e.layouts.vec3(vm, &pos)?))
}

fn polygon_value(e: &Engine, vm: &mut Runtime, id: u64) -> R<Value> {
    super::super::text::make_struct(e, vm, "UnityEngine.Experimental.AI.PolygonId", &[("polyRef", Value::I64(id as i64))])
}

fn location_value(e: &Engine, vm: &mut Runtime, id: u64, p: Vec3) -> R<Value> {
    let poly = polygon_value(e, vm, id)?;
    let pos = e.layouts.new_vec3(vm, p)?;
    super::super::text::make_struct(e, vm, "UnityEngine.Experimental.AI.NavMeshLocation", &[("<polygon>k__BackingField", poly), ("<position>k__BackingField", pos)])
}

// A50970 and A5113C use the current project area costs if no array
// was passed. Otherwise the filter receives exactly 32 native floats.
fn costs(e: &Engine, vm: &mut Runtime, ptr: &Value) -> R<[f32; 32]> {
    let p = if ptr.is_null() { 0 } else { ptr.as_native_int()? };
    if p == 0 {
        return Ok(super::data(e)?.path_costs(None));
    }
    let raw = vm.read_native(p as usize, 128)?;
    let mut out = [0.; 32];
    for (slot, chunk) in out.iter_mut().zip(raw.chunks_exact(4)) {
        *slot = f32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]);
        if !slot.is_finite() || *slot < 0. {
            return Err(host("negative or non-finite NavMeshQuery cost"));
        }
    }
    Ok(out)
}

// A50DA4..A50DD8 copies PolygonId followed by Vector3. A50F65
// advances by the record stride, leaving any trailing alignment untouched.
fn location_stride(e: &Engine, vm: &mut Runtime) -> R<usize> {
    let location = e.layouts.get(vm, "UnityEngine.Experimental.AI.NavMeshLocation")?;
    let polygon = e.layouts.get(vm, "UnityEngine.Experimental.AI.PolygonId")?;
    let vector = e.layouts.get(vm, "UnityEngine.Vector3")?;
    let stride = vm.unmanaged_size(&location.ty)?.ok_or_else(|| host("managed NavMeshLocation"))?;
    if stride < 20 || vm.unmanaged_size(&polygon.ty)? != Some(8)
        || vm.unmanaged_size(&vector.ty)? != Some(12) {
        return Err(host("unsupported NavMeshLocation size"));
    }
    for (fields, names, offsets) in [
        (&location.fields[..], &["<polygon>k__BackingField", "<position>k__BackingField"][..], &[0, 8][..]),
        (&polygon.fields[..], &["polyRef"][..], &[0][..]),
        (&vector.fields[..], &["x", "y", "z"][..], &[0, 4, 8][..]),
    ] {
        if fields.len() != names.len() { return Err(host("unexpected NavMeshLocation fields")); }
        for ((field, &name), &offset) in fields.iter().zip(names).zip(offsets) {
            if vm.assembly(field.assembly)?.field(field.token)?.name != name
                || vm.field_native_offset(field)? != Some(offset) {
                return Err(host(format!("unsupported NavMeshLocation field {name}")));
            }
        }
    }
    Ok(stride)
}

fn element_address(base: usize, index: usize, stride: usize) -> R<usize> {
    index.checked_mul(stride).and_then(|delta| base.checked_add(delta))
        .ok_or_else(|| host("NavMesh array address overflow"))
}

fn native_vec3(raw: &[u8]) -> R<Vec3> {
    let bytes: &[u8; 12] = raw.try_into().map_err(|_| host("invalid Vector3 image"))?;
    Ok(Vec3::from_array(std::array::from_fn(|i| {
        let k = i * 4;
        f32::from_le_bytes([bytes[k], bytes[k+1], bytes[k+2], bytes[k+3]])
    })))
}

// A4A69D writes the full polygon vertex count before the bounded copy.
// A4ABE5 counts every neighbor, including those beyond the output buffers.
fn edge_output(
    vertices: usize, neighbors: usize, vertex_capacity: Option<usize>, neighbor_capacity: Option<usize>,
) -> (usize, usize, i32) {
    let v = vertex_capacity.unwrap_or(0).min(vertices);
    let n = neighbor_capacity.unwrap_or(0).min(neighbors);
    let truncated = (0 < v && v < vertices) || (neighbor_capacity.is_some() && n < neighbors);
    (v, n, SUCCESS | if truncated { BUFFER_TOO_SMALL } else { 0 })
}

#[test]
fn edge_buffers_allow_count_only_and_independent_truncation() {
    let short = SUCCESS | BUFFER_TOO_SMALL;
    assert_eq!(edge_output(5, 3, None, None), (0, 0, SUCCESS));
    assert_eq!(edge_output(5, 3, Some(0), None), (0, 0, SUCCESS));
    assert_eq!(edge_output(5, 3, Some(2), None), (2, 0, short));
    assert_eq!(edge_output(5, 3, None, Some(1)), (0, 1, short));
    assert_eq!(edge_output(5, 3, Some(5), Some(3)), (5, 3, SUCCESS));
}

fn map_location(
    surfaces: &[baked::QuerySurface], p: Vec3, extents: Vec3, agent: i32, areas: u32,
) -> (u64, Vec3) {
    surfaces.iter()
        .filter(|s| agent == -1 || s.agent == agent)
        .filter_map(|s| {
            let (i, hit) = baked::sample_in_box(&s.surface, s.position, s.rotation, p, extents, areas)?;
            Some((poly_id(s.key, i), hit))
        })
        .min_by(|(_, a), (_, b)| a.priority(b, p))
        .map(|(id, hit)| (id, hit.point))
        // A50CCA zeroes NavMeshLocation. A230F9 only writes a point if
        // a polygon was actually found.
        .unwrap_or((0, Vec3::ZERO))
}

/// Move a location towards `target` along the surface.
fn move_location(surfaces: &[baked::QuerySurface], id: u64, from: Vec3, target: Vec3, areas: u32) -> (u64, Vec3) {
    // A50F25..A50F5D only writes the location after a successful
    // neighborhood search with at least one visited polygon.
    let Some((s, i)) = resolve(surfaces, id) else { return (id, from) };
    let Some((last, end)) = s.surface.move_local(i, to_local(s, from), to_local(s, target), areas, 16)
        else { return (id, from) };
    (poly_id(s.key, last), to_world(s, end))
}

pub(super) fn install(vm: &mut Runtime, e: &Shared) {
    on(vm, e, W, &["GetDefaultWorld_Injected", "GetDefaultWorldExp_Injected"], 1, true, |e, vm, a| {
        let world = super::data(e)?.queries.world()?;
        let v = super::super::text::make_struct(e, vm, W, &[("world", Value::NativeInt(world))])?;
        put(vm, &a[0], v)?;
        Ok(None)
    });
    // Queries run synchronously: dependencies have nothing to wait for.
    on(vm, e, W, &["AddDependencyInternal_Injected", "AddDependencyInternalExp_Injected"], 2, true, |_, _, _| Ok(None));

    on(vm, e, Q, &["Create_Injected", "CreateExp_Injected"], 2, true, |e, vm, a| {
        let value = crate::native::math::deref(vm, &a[0])?;
        let world = get_field(vm, &value, "world")?.as_native_int()?;
        let limit = usize::try_from(a[1].as_i32()?).map_err(|_| host("negative query node pool"))?;
        let h = super::data(e)?.queries.create(world, limit)?;
        Ok(Some(Value::NativeInt(h)))
    });
    on(vm, e, Q, &["Destroy", "DestroyExp"], 1, true, |e, _, a| {
        let h = a[0].as_native_int()?;
        super::data(e)?.queries.handles.remove(&h);
        Ok(None)
    });
    on(vm, e, Q, &["BeginFindPath_Injected", "BeginFindPathExp_Injected"], 5, true, |e, vm, a| {
        let h = a[0].as_native_int()?;
        let start = location_arg(e, vm, &a[1])?;
        let end = location_arg(e, vm, &a[2])?;
        let areas = a[3].as_i32()? as u32;
        let costs = costs(e, vm, &a[4])?;
        let surfaces = baked::query_surfaces(e)?;
        let status = super::data(e)?.queries.get(h)?.begin(&surfaces, start, end, areas, costs);
        Ok(Some(Value::I32(status)))
    });
    on(vm, e, Q, &["UpdateFindPath", "UpdateFindPathExp"], 3, true, |e, vm, a| {
        let h = a[0].as_native_int()?;
        let surfaces = baked::query_surfaces(e)?;
        let (status, count) = super::data(e)?.queries.get(h)?.update(&surfaces, a[1].as_i32()?);
        put(vm, &a[2], Value::I32(count))?;
        Ok(Some(Value::I32(status)))
    });
    on(vm, e, Q, &["EndFindPath", "EndFindPathExp"], 2, true, |e, vm, a| {
        let h = a[0].as_native_int()?;
        let (status, count) = super::data(e)?.queries.get(h)?.end();
        put(vm, &a[1], Value::I32(count))?;
        Ok(Some(Value::I32(status)))
    });
    on(vm, e, Q, &["GetPathResult", "GetPathResultExp"], 3, true, |e, vm, a| {
        let h = a[0].as_native_int()?;
        let max = a[2].as_i32()?.max(0) as usize;
        let path = super::data(e)?.queries.get(h)?.take(max);
        if !path.is_empty() {
            let bytes: Vec<u8> = path.iter().flat_map(|p| p.to_le_bytes()).collect();
            vm.write_native(a[1].as_native_int()? as usize, &bytes)?;
        }
        Ok(Some(Value::I32(path.len() as i32)))
    });
    on_query(vm, e, &["IsValidPolygon_Injected", "IsValidPolygonExp_Injected"], 2, |e, vm, a| {
        let id = polygon_arg(vm, &a[1])?;
        Ok(boolean(resolve(&baked::query_surfaces(e)?, id).is_some()))
    });
    on_query(vm, e, &["GetAgentTypeIdForPolygon_Injected", "GetAgentTypeIdForPolygonExp_Injected"], 2, |e, vm, a| {
        let id = polygon_arg(vm, &a[1])?;
        Ok(Some(Value::I32(resolve(&baked::query_surfaces(e)?, id).map_or(-1, |(s, _)| s.agent))))
    });
    on_query(vm, e, &["IsPositionInPolygon_Injected", "IsPositionInPolygonExp_Injected"], 3, |e, vm, a| {
        let p = e.layouts.vec3(vm, &a[1])?;
        let id = polygon_arg(vm, &a[2])?;
        let surfaces = baked::query_surfaces(e)?;
        Ok(boolean(resolve(&surfaces, id).is_some_and(|(s, i)| s.surface.inside_poly(i, to_local(s, p)))))
    });
    on_query(vm, e, &["GetClosestPointOnPoly_Injected", "GetClosestPointOnPolyExp_Injected"], 4, |e, vm, a| {
        let id = polygon_arg(vm, &a[1])?;
        let p = e.layouts.vec3(vm, &a[2])?;
        let surfaces = baked::query_surfaces(e)?;
        let hit = resolve(&surfaces, id).and_then(|(s, i)| s.surface.closest_on_poly(i, to_local(s, p)).map(|q| to_world(s, q)));
        let out = e.layouts.new_vec3(vm, hit.unwrap_or(p))?;
        put(vm, &a[3], out)?;
        Ok(Some(Value::I32(if hit.is_some() { SUCCESS } else { FAILURE | INVALID_PARAM })))
    });
    on_query(vm, e, &["MapLocation_Injected", "MapLocationExp_Injected"], 6, |e, vm, a| {
        let (p, extents) = (e.layouts.vec3(vm, &a[1])?, e.layouts.vec3(vm, &a[2])?);
        let (agent, areas) = (a[3].as_i32()?, a[4].as_i32()? as u32);
        let surfaces = baked::query_surfaces(e)?;
        let (id, q) = map_location(&surfaces, p, extents, agent, areas);
        let v = location_value(e, vm, id, q)?;
        put(vm, &a[5], v)?;
        Ok(None)
    });
    on_query(vm, e, &["MoveLocation_Injected", "MoveLocationExp_Injected"], 5, |e, vm, a| {
        let (id, from) = location_arg(e, vm, &a[1])?;
        let target = e.layouts.vec3(vm, &a[2])?;
        let areas = a[3].as_i32()? as u32;
        let (poly, p) = move_location(&baked::query_surfaces(e)?, id, from, target, areas);
        let v = location_value(e, vm, poly, p)?;
        put(vm, &a[4], v)?;
        Ok(None)
    });
    for (name, same_area) in [("MoveLocations", false), ("MoveLocationsInSameAreas", true), ("MoveLocationsExp", false), ("MoveLocationsInSameAreasExp", true)] {
        on_query(vm, e, &[name], 5, move |e, vm, a| {
            let (locations, targets) = (a[1].as_native_int()? as usize, a[2].as_native_int()? as usize);
            let (masks, count, area) = if same_area { (0usize, a[3].as_i32()?.max(0) as usize, a[4].as_i32()? as u32) } else { (a[3].as_native_int()? as usize, a[4].as_i32()?.max(0) as usize, 0) };
            let stride = location_stride(e, vm)?;
            let surfaces = baked::query_surfaces(e)?;
            for k in 0..count {
                let at = element_address(locations, k, stride)?;
                let raw = vm.read_native(at, 20)?;
                let id = u64::from_le_bytes(raw[..8].try_into().map_err(|_| host("invalid PolygonId image"))?);
                let from = native_vec3(&raw[8..])?;
                let target = native_vec3(&vm.read_native(element_address(targets, k, 12)?, 12)?)?;
                let areas = if same_area { area } else {
                    let bits = vm.read_native(element_address(masks, k, 4)?, 4)?;
                    u32::from_le_bytes(bits.try_into().map_err(|_| host("invalid NavMesh area mask"))?)
                };
                let (poly, p) = move_location(&surfaces, id, from, target, areas);
                if poly == id && p == from { continue; }
                let mut out = poly.to_le_bytes().to_vec();
                for c in p.to_array() {
                    out.extend(c.to_le_bytes());
                }
                vm.write_native(at, &out)?;
            }
            Ok(None)
        });
    }
    on_query(vm, e, &["GetPortalPoints_Injected", "GetPortalPointsExp_Injected"], 5, |e, vm, a| {
        let (id, next) = (polygon_arg(vm, &a[1])?, polygon_arg(vm, &a[2])?);
        let surfaces = baked::query_surfaces(e)?;
        let portal = match (resolve(&surfaces, id), resolve(&surfaces, next)) {
            (Some((s, i)), Some((s2, j))) if s.key == s2.key => s.surface.poly_exits(i).and_then(|x| x.iter().find(|(n, _, _)| *n == j)).map(|&(_, l, r)| (to_world(s, l), to_world(s, r))),
            _ => None,
        };
        let (l, r) = portal.unwrap_or((Vec3::ZERO, Vec3::ZERO));
        let (lv, rv) = (e.layouts.new_vec3(vm, l)?, e.layouts.new_vec3(vm, r)?);
        put(vm, &a[3], lv)?;
        put(vm, &a[4], rv)?;
        Ok(boolean(portal.is_some()))
    });
    for (name, inverse) in [("PolygonLocalToWorldMatrix_Injected", false), ("PolygonWorldToLocalMatrix_Injected", true), ("PolygonLocalToWorldMatrixExp_Injected", false), ("PolygonWorldToLocalMatrixExp_Injected", true)] {
        on_query(vm, e, &[name], 3, move |e, vm, a| {
            let id = polygon_arg(vm, &a[1])?;
            let surfaces = baked::query_surfaces(e)?;
            let m = resolve(&surfaces, id).map_or(Mat4::IDENTITY, |(s, _)| Mat4::from_rotation_translation(s.rotation, s.position));
            let m = if inverse { m.inverse() } else { m };
            let v = e.layouts.make(vm, "UnityEngine.Matrix4x4", &m.to_cols_array())?;
            put(vm, &a[2], v)?;
            Ok(None)
        });
    }
    // Every polygon here is ground (off-mesh links are not polygons).
    on_query(vm, e, &["GetPolygonType_Injected", "GetPolygonTypeExp_Injected"], 2, |_, _, _| Ok(Some(Value::I32(0))));
    on_query(vm, e, &["Raycast_Injected", "RaycastExp_Injected"], 9, |e, vm, a| {
        let (id, from) = location_arg(e, vm, &a[1])?;
        let target = e.layouts.vec3(vm, &a[2])?;
        let areas = a[3].as_i32()? as u32;
        let costs = costs(e, vm, &a[4])?;
        let path_ptr = if a[6].is_null() { 0 } else { a[6].as_native_int()? as usize };
        let max = a[8].as_i32()?.max(0) as usize;
        let surfaces = baked::query_surfaces(e)?;
        let result = resolve(&surfaces, id).and_then(|(s, i)| {
            let (visited, end, wall, mask, distance) = s.surface.weighted_ray(
                i, to_local(s, from), to_local(s, target), areas, &costs,
            )?;
            Some((s, visited, end, wall, mask, distance))
        });
        let (position, normal, distance, mask, blocked, status) =
            if let Some((s, visited, end, wall, mask, distance)) = result {
                // A29DE0 truncates the polygon list, but still traverses the
                // whole segment to obtain its cost and stopping position.
                let written = if path_ptr == 0 { 0 } else { max.min(visited.len()) };
                if written > 0 {
                    let bytes: Vec<u8> = visited[..written].iter()
                        .flat_map(|&p| poly_id(s.key, p).to_le_bytes()).collect();
                    vm.write_native(path_ptr, &bytes)?;
                }
                put(vm, &a[7], Value::I32(written as i32))?;
                let status = SUCCESS | if written < visited.len() { BUFFER_TOO_SMALL } else { 0 };
                (to_world(s, end), wall.map_or(Vec3::ZERO, |n| s.rotation * n),
                    distance, mask, wall.is_some(), status)
            } else {
                // A511C2 checks the start mask before calling the traversal.
                // A51302 resets NavMeshHit but leaves the path count alone.
                (Vec3::splat(f32::INFINITY), Vec3::ZERO, f32::INFINITY, 0, false, FAILURE | INVALID_PARAM)
            };
        let point = e.layouts.new_vec3(vm, position)?;
        let n = e.layouts.new_vec3(vm, normal)?;
        super::super::extras::put_fields(vm, &a[5], &[
            ("m_Position", point),
            ("m_Normal", n),
            ("m_Distance", Value::F32(distance)),
            ("m_Mask", Value::I32(mask as i32)),
            ("m_Hit", Value::I32(i32::from(blocked))),
        ])?;
        Ok(Some(Value::I32(status)))
    });
    on_query(vm, e, &["GetEdgesAndNeighbors_Injected", "GetEdgesAndNeighborsExp_Injected"], 9, |e, vm, a| {
        let id = polygon_arg(vm, &a[1])?;
        let (max_verts, max_nei) = (a[2].as_i32()?.max(0) as usize, a[3].as_i32()?.max(0) as usize);
        let pointer = |v: &Value| -> R<usize> {
            Ok(if v.is_null() { 0 } else { v.as_native_int()? as usize })
        };
        let (verts, neighbors, edges) = (pointer(&a[4])?, pointer(&a[5])?, pointer(&a[6])?);
        let surfaces = baked::query_surfaces(e)?;
        let Some((s, i)) = resolve(&surfaces, id) else {
            // A4A621 returns before touching either output count.
            return Ok(Some(Value::I32(FAILURE | INVALID_PARAM)));
        };
        let local = s.surface.poly_outline(i).ok_or_else(|| host("NavMesh polygon lost its outline"))?;
        let exits = s.surface.poly_exits(i).ok_or_else(|| host("NavMesh polygon lost its portals"))?;
        let (nv, nn, status) = edge_output(
            local.len(), exits.len(), (verts != 0).then_some(max_verts),
            (neighbors != 0 || edges != 0).then_some(max_nei),
        );
        if nv > 0 {
            let bytes: Vec<u8> = local[..nv].iter().flat_map(|&p| to_world(s, p).to_array())
                .flat_map(f32::to_le_bytes).collect();
            vm.write_native(verts, &bytes)?;
        }
        // Each neighbor with the outline edge its portal lies on.
        let edge_of = |l: Vec3, r: Vec3| -> u8 {
            let mid = (l + r) * 0.5;
            let n = local.len();
            (0..n)
                .min_by(|&x, &y| {
                    let d = |k: usize| {
                        let (a, b) = (local[k], local[(k + 1) % n]);
                        let e = b - a;
                        let t = ((mid - a).dot(e) / e.length_squared().max(1e-12)).clamp(0.0, 1.0);
                        (a + e * t).distance_squared(mid)
                    };
                    d(x).total_cmp(&d(y))
                })
                .unwrap_or(0) as u8
        };
        if neighbors != 0 && nn > 0 {
            let bytes: Vec<u8> = exits[..nn].iter().flat_map(|&(j, _, _)| poly_id(s.key, j).to_le_bytes()).collect();
            vm.write_native(neighbors, &bytes)?;
        }
        if edges != 0 && nn > 0 {
            let bytes: Vec<u8> = exits[..nn].iter().map(|&(_, l, r)| edge_of(l, r)).collect();
            vm.write_native(edges, &bytes)?;
        }
        put(vm, &a[7], Value::I32(local.len() as i32))?;
        put(vm, &a[8], Value::I32(exits.len() as i32))?;
        Ok(Some(Value::I32(status)))
    });
}
