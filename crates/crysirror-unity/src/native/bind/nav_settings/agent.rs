// SPDX-License-Identifier: MPL-2.0
//! NavMeshAgent steering and NavMeshPath objects over the registered
//! surfaces. Destination requests are resolved on the next AI update; an
//! explicit CalculatePath is synchronous. The agent accelerates toward the next
//! corner at `speed`, brakes inside `stoppingDistance` when `autoBraking`,
//! turns at `angularSpeed` and follows registered surface and link segments.
//! Dynamic link crossings support both automatic motion and script completion.
//! Agent avoidance uses the pre-step crowd, independent of the collection order.
mod crowd;
#[cfg(test)]
pub(super) use crowd::measured_body;
mod orientation;
mod sample;
mod traversal;
use super::{Engine, R, Shared, baked, data, host, on};
use crate::native::bind::{extras::put_fields, props};
use crate::native::math::{bool_arg, boolean, f32_arg};
use crysirror_dotnet::clr::{Runtime, Value};
use glam::{Quat, Vec3};
use std::collections::HashMap;

const AGENT: &str = "UnityEngine.AI.NavMeshAgent";
pub(crate) const AGENT_CLASS: i32 = 195;
const PATH: &str = "UnityEngine.AI.NavMeshPath";
/// NavMeshPathStatus.
const COMPLETE: i32 = 0;
const PARTIAL: i32 = 1;
const INVALID: i32 = 2;

#[derive(Clone, Default)]
pub(crate) struct Path {
    corners: Vec<Vec3>,
    crossings: Vec<baked::Crossing>,
    status: i32,
    // A plan made without a concrete type (or assigned to an agent using
    // different settings) cannot safely exclude any topology changes.
    filter: Option<(i32, u32)>,
}

impl Path {
    fn planned(route: Option<baked::PlannedPath>, agent: Option<i32>, areas: u32) -> Self {
        let Some(route) = route else {
            return Self { status: INVALID, ..Default::default() };
        };
        Self {
            corners: route.corners,
            crossings: route.crossings,
            status: if route.complete { COMPLETE } else { PARTIAL },
            filter: agent.filter(|id| *id != -1).map(|id| (id, areas)),
        }
    }

    fn assigned_to(&mut self, agent: i32, areas: u32) {
        if self.filter != Some((agent, areas)) {
            self.filter = None;
        }
    }

    // CopyPathTo (A08D60..A08D8B) snapshots the live corridor and
    // its current endpoints, not the destination request's original route.
    fn remaining_from(&self, at: Vec3, corner: usize) -> Self {
        let mut first = corner.min(self.corners.len());
        if self.corners.get(first) == Some(&at) {
            first += 1;
        }
        let mut corners = Vec::with_capacity(1 + self.corners.len() - first);
        corners.push(at);
        corners.extend_from_slice(&self.corners[first..]);
        let crossings = self.crossings.iter().filter_map(|link| {
            let exit_corner = link.exit_corner.checked_sub(first)? + 1;
            Some(baked::Crossing { exit_corner, ..*link })
        }).collect();
        Self { corners, crossings, status: self.status, filter: self.filter }
    }
}

#[test]
fn copied_route_starts_here_and_indexes_only_remaining_links() {
    let points: Vec<_> = (0..7).map(|i| Vec3::X * i as f32).collect();
    let link = |exit_corner: usize| baked::Crossing {
        handle: exit_corner as i32,
        start: points[exit_corner - 1],
        end: points[exit_corner],
        exit_corner,
    };
    let route = Path {
        crossings: vec![link(2), link(5)],
        corners: points.clone(),
        status: PARTIAL,
        filter: Some((7, 3)),
    };
    let at = points[2].lerp(points[3], 0.5);
    let copy = route.remaining_from(at, 3);
    assert_eq!(copy.corners[0], at);
    assert_eq!(&copy.corners[1..], &points[3..]);
    assert_eq!(copy.crossings.len(), 1);
    assert_eq!(copy.crossings[0].exit_corner, 3);
    assert_eq!(copy.crossings[0].end, copy.corners[3]);
    assert_eq!((copy.status, copy.filter), (route.status, route.filter));
    let landing = route.remaining_from(points[5], 5);
    assert_eq!(&landing.corners[..], &points[5..]);
    assert!(landing.crossings.is_empty());
    assert_eq!(route.crossings[1].exit_corner, 5);
}

#[derive(Clone)]
pub(crate) struct AgentState {
    destination: Vec3,
    pending: Option<Vec3>,
    stale: bool,
    path: Option<std::sync::Arc<Path>>,
    // A110F0 addresses the crowd slot's filter. Detach drops it along with
    // the corridor, so Warp and reactivation start with current global costs.
    pub(super) costs: Option<std::sync::Arc<[f32; 32]>>,
    crossing: Option<baked::Crossing>,
    motion: traversal::Motion,
    corner: usize,
    velocity: Vec3,
    desired: Vec3,
    // Consumed by the next AI tick. Reads still observe the previous result.
    requested_velocity: Option<Vec3>,
    next_position: Option<Vec3>,
    // Pair a simulated floor with the actual world pivot we published.
    // A script or a moving parent can change it before the next AI update.
    // A pivot without a floor records a failed Warp registration.
    published_pivot: Option<Vec3>,
    stopped: bool,
    update_position: bool,
    update_rotation: bool,
    update_up_axis: bool,
}

impl Default for AgentState {
    fn default() -> Self {
        Self {
            destination: Vec3::ZERO,
            pending: None,
            stale: false,
            path: None,
            costs: None,
            crossing: None,
            motion: traversal::Motion::default(),
            corner: 1,
            velocity: Vec3::ZERO,
            desired: Vec3::ZERO,
            requested_velocity: None,
            next_position: None,
            published_pivot: None,
            stopped: false,
            update_position: true,
            update_rotation: true,
            update_up_axis: true,
        }
    }
}

#[derive(Default)]
pub(crate) struct Runtime_ {
    pub(super) agents: HashMap<i32, AgentState>,
    pub(super) paths: HashMap<isize, Path>,
    next_path: isize,
}

fn num(e: &Engine, id: i32, field: &str, default: f32) -> R<f32> {
    Ok(props::get_num(e, id, field, f64::from(default))? as f32)
}

fn agent_type(e: &Engine, id: i32) -> R<i32> {
    Ok(props::get_num(e, id, "m_AgentTypeID", 0.0)? as i32)
}

fn areas(e: &Engine, id: i32) -> R<u32> {
    let (f, _) = props::component_fields(e, id)?;
    Ok(match props::field(&f, "m_WalkableMask") {
        Some(crate::managed::Value::Struct(s)) => s.int("m_Bits").unwrap_or(-1) as u32,
        other => props::num(other).map_or(u32::MAX, |v| v as i64 as u32),
    })
}

fn transform(e: &Engine, id: i32) -> R<i32> {
    let w = e.world()?;
    w.transform_of(w.owner(id)?)
}

fn active(e: &Engine, id: i32) -> R<bool> {
    let w = e.world()?;
    Ok(matches!(&w.obj(id)?.kind, crate::native::world::Kind::Component(c)
        if c.enabled && w.active_in_hierarchy(c.go)
            && w.go(c.go)?.scene != crate::native::loader::ASSET_SCENE))
}

fn position(e: &Engine, id: i32) -> R<Vec3> {
    let cached = data(e)?.agent_runtime.agents.get(&id)
        .and_then(|a| Some((a.next_position?, a.published_pivot)));
    if let Some((point, None)) = cached {
        return Ok(point);
    }
    let tr = transform(e, id)?;
    let pivot = e.world()?.world_position(tr)?;
    if let Some((point, Some(last))) = cached {
        if last == pivot {
            return Ok(point);
        }
        // A script moved the Transform. On a tilted mesh the pivot can be
        // farther than the query radius from the floor. Invert the previous
        // surface's offset only if the new foot confirms the same basis.
        let offset = orientation::offset(e, id, point)?;
        if offset == Vec3::ZERO {
            return Ok(pivot);
        }
        if (offset.x != 0. || offset.z != 0.)
            && orientation::offset(e, id, pivot - offset)? == offset
        {
            return Ok(pivot - offset);
        }
    }
    Ok(pivot - orientation::offset(e, id, pivot)?)
}

fn state<T>(e: &Engine, id: i32, f: impl FnOnce(&mut AgentState) -> T) -> R<T> {
    let mut s = data(e)?;
    Ok(f(s.agent_runtime.agents.entry(id).or_default()))
}

// A5160E..A51640 initializes the filter to unit costs, then copies the
// managed prefix. Unspecified areas do not inherit the global costs.
fn query_costs(entries: &[Value]) -> R<[f32; 32]> {
    let mut costs = [1.; 32];
    if entries.len() > costs.len() {
        return Err(host("NavMesh query exceeds 32 area costs"));
    }
    for (cost, entry) in costs.iter_mut().zip(entries) {
        *cost = f32_arg(entry)?;
        if !cost.is_finite() || *cost < 0. {
            return Err(host("negative or non-finite NavMesh query cost"));
        }
    }
    Ok(costs)
}

#[test]
fn query_cost_prefix_leaves_unassigned_areas_at_unit_cost() {
    let costs = query_costs(&[Value::F32(3.), Value::F32(0.25)]).unwrap();
    assert_eq!(&costs[..2], &[3., 0.25]);
    assert_eq!(&costs[2..], &[1.; 30]);
    assert_eq!(query_costs(&[]).unwrap(), [1.; 32]);
    assert!(query_costs(&vec![Value::F32(1.); 33]).is_err());
}

fn plan(e: &Engine, id: i32, from: Vec3, to: Vec3) -> R<Path> {
    let costs = data(e)?.path_costs(Some(id));
    let agent = Some(agent_type(e, id)?);
    let mask = areas(e, id)?;
    let route = baked::plan(e, from, to, agent, mask, baked::Projection::Query, &costs)?;
    Ok(Path::planned(route, agent, mask))
}

fn remaining(s: &AgentState, at: Vec3) -> f32 {
    let Some(path) = &s.path else { return 0.0 };
    let mut d = 0.0;
    let mut prev = at;
    for &c in path.corners.iter().skip(s.corner) {
        d += prev.distance(c);
        prev = c;
    }
    d
}

fn steering(s: &AgentState, at: Vec3) -> Vec3 {
    s.path.as_ref().and_then(|p| p.corners.get(s.corner).copied()).unwrap_or(at)
}

fn path_handle(vm: &mut Runtime, path: &Value) -> R<isize> {
    let Value::Object(o) = path else { return Err(host("null NavMeshPath")) };
    Ok(vm.get_field(*o, "m_Ptr")?.as_native_int()?)
}

// A13E80..A13F53 stores the requested point separately from the
// polygon projection at +0x2a0. The search box uses the same radius
// multipliers as registration. Its center is the target, including while
// the agent is traversing a gap with no ground underneath.
fn destination_point(e: &Engine, id: i32, target: Vec3) -> R<Option<Vec3>> {
    if !target.is_finite() {
        return Ok(None);
    }
    let (radius, _) = dimensions(e, id, transform(e, id)?)?;
    baked::attach(e, target, radius, agent_type(e, id)?, areas(e, id)?)
}

fn request_destination(e: &Engine, id: i32, target: Vec3) -> R<bool> {
    if !registered(e, id)? {
        return Ok(false);
    }
    let Some(projected) = destination_point(e, id, target)? else {
        return Ok(false);
    };
    state(e, id, |s| {
        s.destination = target;
        s.pending = Some(projected);
    })?;
    Ok(true)
}

impl Runtime_ {
    // A09DC0 -> 9FA4B0 -> A11E10 tests the live crossing reservation.
    // A pending route or a link listed in the future corridor owns nothing.
    pub(super) fn occupies(&self, handle: i32) -> bool {
        self.agents.values().any(|s| s.crossing.is_some_and(|c| c.handle == handle))
    }

    pub(super) fn invalidate_carving(&mut self, changes: &HashMap<i32, u32>) {
        if changes.is_empty() { return; }
        // NavMeshQueryFilter.agentTypeID restricts the queried meshes,
        // areaMask restricts their walkable polygons. Use the actual query
        // filter, never the agent's current location (routes can use links).
        for state in self.agents.values_mut() {
            if state.next_position.is_none() {
                state.published_pivot = None;
            }
            if let Some(path) = &state.path {
                state.stale |= path.filter.is_none_or(|(agent, mask)| {
                    changes.get(&agent).is_some_and(|changed| *changed & mask != 0)
                });
            }
        }
    }

    // A16CB0 and A191A0 compare each crowd filter, including when a
    // global assignment repeats the project value but removes an override.
    pub(super) fn set_cost(&mut self, agent: Option<i32>, global: [f32; 32], index: usize, price: f32) {
        let apply = |state: &mut AgentState| {
            let old = state.costs.as_deref().unwrap_or(&global);
            if old[index] != price {
                if agent.is_some() || state.costs.is_some() {
                    let costs = state.costs.get_or_insert_with(|| global.into());
                    std::sync::Arc::make_mut(costs)[index] = price;
                }
                state.stale |= state.path.is_some();
            }
        };
        if let Some(id) = agent {
            apply(self.agents.entry(id).or_default());
        } else {
            self.agents.values_mut().for_each(apply);
        }
    }

    pub(super) fn invalidate(&mut self, agent: Option<i32>) {
        for (id, state) in &mut self.agents {
            if agent.is_none() && state.next_position.is_none() {
                state.published_pivot = None;
            }
            if agent.is_none_or(|agent| agent == *id) && state.path.is_some() {
                state.stale = true;
            }
        }
    }
}

#[test]
fn global_cost_replacement_only_invalidates_filters_whose_price_changed() {
    let mut sim = Runtime_::default();
    for id in [1, 2] {
        sim.agents.entry(id).or_default().path = Some(Path::default().into());
    }
    sim.set_cost(Some(1), [1.; 32], 3, 0.5);
    assert!(sim.agents[&1].stale);
    sim.agents.get_mut(&1).unwrap().stale = false;
    sim.set_cost(Some(1), [1.; 32], 3, 0.5);
    assert!(!sim.agents[&1].stale);
    sim.set_cost(None, [1.; 32], 3, 1.);
    assert!(sim.agents[&1].stale && !sim.agents[&2].stale);
    assert_eq!(sim.agents[&1].costs.as_ref().unwrap()[3], 1.);
    sim.agents.get_mut(&1).unwrap().detach();
    assert!(sim.agents[&1].costs.is_none());
}

#[test]
fn losing_registration_releases_the_link_and_drops_motion_but_keeps_sync_flags() {
    let crossing = baked::Crossing { handle: 4, start: Vec3::ZERO, end: Vec3::Y, exit_corner: 1 };
    let mut sim = Runtime_::default();
    let state = AgentState {
        path: Some(Path {
            corners: vec![crossing.start, crossing.end],
            crossings: vec![crossing],
            ..Default::default()
        }.into()),
        pending: Some(Vec3::X),
        next_position: Some(Vec3::Y * 0.25),
        requested_velocity: Some(Vec3::Z),
        velocity: Vec3::Y,
        desired: Vec3::Y,
        stale: true,
        update_position: false,
        update_rotation: false,
        ..Default::default()
    };
    sim.agents.insert(12, state);
    assert!(!sim.occupies(4));
    sim.agents.get_mut(&12).unwrap().crossing = Some(crossing);
    assert!(sim.occupies(4));
    assert!(!sim.occupies(5));
    sim.agents.get_mut(&12).unwrap().detach();
    assert!(!sim.occupies(4));
    let s = &sim.agents[&12];
    assert!(s.pending.is_none() && s.path.is_none() && !s.stale);
    assert!(s.next_position.is_none() && s.requested_velocity.is_none());
    assert_eq!((s.velocity, s.desired), (Vec3::ZERO, Vec3::ZERO));
    assert!(!s.update_position && !s.update_rotation && s.update_up_axis);
}

#[test]
fn carving_stales_only_matching_path_filters_and_unknown_assignments() {
    let route = |agent, areas| Path::planned(Some(baked::PlannedPath {
        corners: vec![Vec3::ZERO, Vec3::X],
        crossings: vec![],
        complete: true,
    }), agent, areas);
    let mut sim = Runtime_::default();
    let mut reassigned = route(Some(1), 4);
    reassigned.assigned_to(2, 4);
    let mut remasked = route(Some(1), 4);
    remasked.assigned_to(1, 8);
    let mut compatible = route(Some(1), 4);
    compatible.assigned_to(1, 4);
    for (id, path) in [
        (0, route(Some(1), 2)),
        (1, route(Some(2), 2)),
        (2, route(Some(1), 4)),
        (3, route(None, 4)),
        (4, route(Some(-1), 4)),
        (5, reassigned),
        (6, remasked),
        (7, compatible),
        (8, route(Some(3), 8)),
    ] {
        sim.agents.insert(id, AgentState {
            path: Some(path.into()),
            stale: id == 8,
            ..Default::default()
        });
    }
    sim.invalidate_carving(&HashMap::new());
    assert!(!sim.agents[&3].stale);
    sim.invalidate_carving(&HashMap::from([(1, 2), (2, 4)]));
    for (id, stale) in [true, false, false, true, true, true, true, false, true].into_iter().enumerate() {
        assert_eq!(sim.agents[&(id as i32)].stale, stale, "agent {id}");
    }
    sim.invalidate_carving(&HashMap::from([(1, 4)]));
    assert!(sim.agents[&2].stale && sim.agents[&7].stale);
    assert!(!sim.agents[&1].stale);
}

// Look up the up axis at the foot, never at the elevated visual pivot.
// Read back the actual world position after the parent-space round trip.
fn publish_position(e: &Engine, id: i32, point: Vec3, follow: bool, link: Option<i32>) -> R<Option<Vec3>> {
    if !follow {
        return Ok(None);
    }
    let tr = transform(e, id)?;
    let offset = orientation::offset_at(e, id, point, link)?;
    let mut w = e.world()?;
    w.set_world_position(tr, point + offset)?;
    Ok(Some(w.world_position(tr)?))
}

fn place(e: &Engine, id: i32, s: &mut AgentState, point: Vec3) -> R<()> {
    s.published_pivot = publish_position(e, id, point, s.update_position, s.crossing.map(|l| l.handle))?;
    s.next_position = Some(point);
    Ok(())
}

// A failed registration must not turn into a successful one on the next
// isOnNavMesh read or idle tick through the ordinary height-based query.
fn unbound(e: &Engine, id: i32) -> R<bool> {
    let prior = {
        let nav = data(e)?;
        let state = nav.agent_runtime.agents.get(&id);
        if state.is_some_and(|s| s.next_position.is_some()) {
            return Ok(false);
        }
        state.and_then(|s| s.published_pivot)
    };
    let tr = transform(e, id)?;
    if prior == Some(e.world()?.world_position(tr)?) {
        return Ok(true);
    }
    // Loaded agents and failed registrations whose pivot or mesh changed
    // use the same registration bounds as Warp, not the path search height.
    Ok(!attach(e, id, tr)?)
}

pub(super) fn registered(e: &Engine, id: i32) -> R<bool> {
    Ok(active(e, id)? && !unbound(e, id)?)
}

// A0C100 and A0AF00 share A15F70 with set_isStopped. They change
// the stop bit of a live crowd record without overwriting its velocity.
fn set_stopped(e: &Engine, id: i32, stopped: bool) -> R<()> {
    if registered(e, id)? {
        state(e, id, |s| s.stopped = stopped)?;
    }
    Ok(())
}

// The crowd record is temporary, whereas the three update flags belong
// to the component. 2019.4 A0ACC0 -> A0AC10 removes and zeros the handle.
impl AgentState {
    fn detach(&mut self) {
        *self = Self {
            update_position: self.update_position,
            update_rotation: self.update_rotation,
            update_up_axis: self.update_up_axis,
            ..Default::default()
        };
    }
}

fn detach(e: &Engine, id: i32) -> R<()> {
    state(e, id, AgentState::detach)
}

// Win64 2017.4 7424B0, 2019.4 A0DB60, 2021.3 876430. Remove the
// crowd entry, write the requested world pivot, then try to register
// again. Failure does not undo the Transform write or restore a path.
fn warp(e: &Engine, id: i32, pivot: Vec3) -> R<bool> {
    if !pivot.is_finite() {
        return Ok(false);
    }
    detach(e, id)?;
    let tr = transform(e, id)?;
    e.world()?.set_world_position(tr, pivot)?;
    if !active(e, id)? {
        return Ok(false);
    }
    attach(e, id, tr)
}

// 2019.4 A086E0 -> A08340. Re-enabling reads the current world pose,
// even for updatePosition=false. There is no intermediate Transform write.
pub(crate) fn agent_activation(e: &Engine, id: i32, enabled: bool) -> R<()> {
    detach(e, id)?;
    if enabled && active(e, id)? {
        attach(e, id, transform(e, id)?)?;
    }
    Ok(())
}

// The root changed effective activation. Reuse the parent's existing
// hierarchy list (which includes inactive children), not the global class
// index, which would have to be rebuilt after each AddComponent.
pub(crate) fn hierarchy_activation(e: &Engine, gos: &[i32], enabled: bool) -> R<()> {
    let Some(&root) = gos.first() else { return Ok(()) };
    let mut ids = Vec::new();
    {
        let w = e.world()?;
        if w.go(root)?.scene == crate::native::loader::ASSET_SCENE {
            return Ok(());
        }
        'objects: for &go in gos {
            for &id in &w.go(go)?.components {
                let Some(obj) = w.objects.get(&id) else { continue };
                if obj.class != AGENT_CLASS
                    || !matches!(&obj.kind, crate::native::world::Kind::Component(c) if c.enabled) {
                    continue;
                }
                // Walk only agent ancestors, excluding the toggled root.
                // An inactive intermediate node blocks both transitions.
                let mut node = go;
                while node != root {
                    if !w.go(node)?.active_self {
                        continue 'objects;
                    }
                    let Some(parent) = w.tr(w.transform_of(node)?)?.parent else {
                        continue 'objects;
                    };
                    node = w.tr(parent)?.go;
                }
                ids.push(id);
            }
        }
    }
    for id in ids {
        agent_activation(e, id, enabled)?;
    }
    Ok(())
}

// Win64 2019.4 A0C4D2..A0C585 passes both scaled dimensions to
// the crowd. A08990..A08A3D projects the world basis into rotation
// space, takes absolute scale, then clamps each product to 1e-5.
fn dimensions(e: &Engine, id: i32, tr: i32) -> R<(f32, f32)> {
    let scale = e.world()?.lossy_scale(tr)?.abs();
    let radius = num(e, id, "m_Radius", 0.5)? * scale.x.max(scale.z);
    let height = num(e, id, "m_Height", 2.)? * scale.y;
    Ok((radius.max(1e-5), height.max(1e-5)))
}

fn attach(e: &Engine, id: i32, tr: i32) -> R<bool> {
    // A083EC calls TransformPoint(0, -baseOffset, 0) before there is
    // a NavMesh up vector. A08990 scales the radius by max(|X|, |Z|).
    let base = num(e, id, "m_BaseOffset", 0.)?;
    let (floor, written) = {
        let w = e.world()?;
        (w.world_matrix(tr)?.transform_point3(-Vec3::Y * base), w.world_position(tr)?)
    };
    let (radius, _) = dimensions(e, id, tr)?;
    let Some(point) = baked::attach(e, floor, radius, agent_type(e, id)?, areas(e, id)?)? else {
        state(e, id, |s| s.published_pivot = Some(written))?;
        return Ok(false);
    };
    state(e, id, |s| {
        s.next_position = Some(point);
        s.published_pivot = s.update_position.then_some(written);
    })?;
    Ok(true)
}

// A0B5C0 -> A0BC50 -> DD2540 positions the local point (0,-base,0)
// on the simulated floor immediately, only for an attached follower.
fn set_base_offset(e: &Engine, id: i32, base: f32) -> R<()> {
    let floor = if active(e, id)? && !unbound(e, id)? && state(e, id, |s| s.update_position)? {
        let at = position(e, id)?;
        if state(e, id, |s| s.crossing.is_some())? {
            Some(at)
        } else {
            let height = num(e, id, "m_Height", 2.)?.max(0.1);
            baked::project(e, at, height, Some(agent_type(e, id)?), areas(e, id)?)?
        }
    } else {
        None
    };
    props::update_fields(e, id, |fields| {
        props::set_field(fields, "m_BaseOffset", crate::managed::Value::Float(f64::from(base)));
    })?;
    if let Some(floor) = floor {
        let tr = transform(e, id)?;
        let pivot = {
            let mut w = e.world()?;
            let offset = w.world_matrix(tr)?.transform_vector3(Vec3::Y * base);
            w.set_world_position(tr, floor + offset)?;
            w.world_position(tr)?
        };
        state(e, id, |s| {
            s.next_position = Some(floor);
            s.published_pivot = Some(pivot);
        })?;
    }
    Ok(())
}

// Both public nextPosition and the transform expose the pivot including
// the scaled base offset. Keep the underlying floor when reattaching too.
fn sync_position(e: &Engine, id: i32, follow: bool) -> R<()> {
    if state(e, id, |s| s.update_position)? == follow {
        return Ok(());
    }
    if !active(e, id)? || unbound(e, id)? {
        return state(e, id, |s| s.update_position = follow);
    }
    let at = position(e, id)?;
    let link = state(e, id, |s| s.crossing.map(|l| l.handle))?;
    let pivot = publish_position(e, id, at, follow, link)?;
    state(e, id, |s| {
        s.update_position = follow;
        s.published_pivot = pivot;
        s.next_position = Some(at);
    })
}

fn move_agent(e: &Engine, id: i32, target: impl FnOnce(Vec3) -> R<Vec3>) -> R<()> {
    if !active(e, id)? || unbound(e, id)? {
        return Ok(());
    }
    // unbound() can register a relocated Transform after a failed Warp.
    // Registration can reach a floor outside the movement query's radius.
    // Resolve both the start and its offset basis from that new floor,
    // just as if the caller had read isOnNavMesh before moving.
    let at = position(e, id)?;
    let target = target(at)?;
    let (follow, link) = state(e, id, |s| (s.update_position, s.crossing.map(|l| l.handle)))?;
    // Move and set_nextPosition share A11FD0. In the off-mesh state
    // A12031..A1205F writes all three coordinates without a ground sweep.
    let point = if let Some(handle) = link {
        if baked::link_status(e, handle)?.is_none() {
            return detach(e, id);
        }
        target
    } else {
        let height = num(e, id, "m_Height", 2.)?.max(0.1);
        let Some(hit) = baked::movement(e, at, target, height, agent_type(e, id)?, areas(e, id)?)? else {
            return Ok(());
        };
        hit.end
    };
    let pivot = publish_position(e, id, point, follow, link)?;
    state(e, id, |s| {
        s.published_pivot = pivot;
        s.next_position = Some(point);
    })
}

// A08E9B, A0ABA3 and A08926 use the start of the live corridor, not
// the animated position at +0x240. Entering a link advances the corridor
// to the landing point immediately (A19025).
fn query_origin(e: &Engine, id: i32) -> R<Vec3> {
    if let Some(link) = state(e, id, |s| s.crossing)? {
        return Ok(link.end);
    }
    position(e, id)
}

fn write_raycast(
    e: &Engine, vm: &mut Runtime, out: &Value, from: Vec3, trace: Option<baked::Trace>,
) -> R<Option<Value>> {
    let (point, normal, mask, distance, blocked) = match trace {
        Some(hit) => {
            let normal = hit.wall.unwrap_or(Vec3::ZERO);
            // 9FBC69 measures from the original source, including elevation.
            (hit.end, normal, hit.mask, from.distance(hit.end), hit.wall.is_some())
        }
        // 9FBCCC..9FBCF9 returns false if the source polygon is absent.
        None => (Vec3::splat(f32::INFINITY), Vec3::ZERO, 0, f32::INFINITY, false),
    };
    let p = e.layouts.new_vec3(vm, point)?;
    let n = e.layouts.new_vec3(vm, normal)?;
    put_fields(vm, out, &[
        ("m_Position", p),
        ("m_Normal", n),
        ("m_Mask", Value::I32(mask as i32)),
        ("m_Distance", Value::F32(distance)),
        ("m_Hit", Value::I32(i32::from(blocked))),
    ])?;
    Ok(boolean(blocked))
}

// Return the landing point so a simulated step can align to the destination
// surface before converting the floor point to a transform pivot.
fn finish_crossing(e: &Engine, id: i32, s: &mut AgentState, link: baked::Crossing) -> R<Option<Vec3>> {
    let radius = num(e, id, "m_Height", 2.)?.max(0.1);
    let target = if baked::link_status(e,link.handle)?.is_some() {
        baked::project(e, link.end, radius, Some(agent_type(e, id)?), areas(e, id)?)?
    } else { None };
    if target.is_some() {
        s.crossing = None;
        s.corner = link.exit_corner + 1;
        s.velocity = Vec3::ZERO;
        s.desired = Vec3::ZERO;
    } else {
        s.detach();
    }
    Ok(target)
}

fn complete_crossing(e: &Engine, id: i32) -> R<()> {
    let mut agent = state(e, id, |s| s.clone())?;
    if let Some(link) = agent.crossing {
        if let Some(target) = finish_crossing(e, id, &mut agent, link)? {
            place(e, id, &mut agent, target)?;
        }
        data(e)?.agent_runtime.agents.insert(id, agent);
    }
    Ok(())
}

fn reset_path(e: &Engine, id: i32) -> R<()> {
    complete_crossing(e, id)?;
    // A145BB and A1461B clear the pending and stop bits. The last
    // desired and actual velocity samples survive until the next tick.
    state(e, id, |s| {
        s.pending = None;
        s.stopped = false;
        s.stale = false;
        s.path = None;
        s.corner = 1;
    })
}

fn link_info(e: &Engine, vm: &mut Runtime, id: i32, next: bool) -> R<Value> {
    let crossing = state(e, id, |s| {
        if next {
            s.path.as_ref().and_then(|p| {
                p.crossings.iter().copied().find(|link| {
                    link.exit_corner >= s.corner
                        && s.crossing.is_none_or(|c| c.exit_corner != link.exit_corner)
                })
            })
        } else {
            s.crossing
        }
    })?;
    let layout = e.layouts.get(vm, "UnityEngine.AI.OffMeshLinkData")?;
    let mut result = vm.default_value(&layout.ty)?;
    if let Some(crossing) = crossing
        && let Some((active, owner, kind)) = baked::link_status(e, crossing.handle)?
    {
        let Value::Struct(record) = &mut result else {
            return Err(host("OffMeshLinkData layout"));
        };
        let start = e.layouts.new_vec3(vm, crossing.start)?;
        let end = e.layouts.new_vec3(vm, crossing.end)?;
        for field in layout.fields {
            let value = match vm
                .assembly(field.assembly)?
                .field(field.token)?
                .name
                .as_str()
            {
                "m_Valid" => Value::I32(1),
                "m_Activated" => Value::I32(i32::from(active)),
                "m_InstanceID" => Value::I32(owner),
                "m_LinkType" => Value::I32(i32::from(kind)),
                "m_StartPos" => start.clone(),
                "m_EndPos" => end.clone(),
                other => return Err(host(format!("unrecognized OffMeshLinkData field {other}"))),
            };
            let sig = vm.assembly(field.assembly)?.field(field.token)?.ty.clone();
            let value = crate::native::bind::entity_ids::typed(vm, field.assembly, &sig, value)?;
            record.fields.insert(field, value);
        }
    }
    Ok(result)
}

/// One AI update for every agent with a path.
pub(crate) fn frame(e: &Engine, delta: f32) -> R<()> {
    if delta <= 0.0 {
        return Ok(());
    }
    // Component lifetime, not the first managed property read, determines
    // which agents participate. Use scene order for a stable update.
    let (ids, moving) = {
        let w = e.world()?;
        let mut settings = data(e)?;
        let agents = &mut settings.agent_runtime.agents;
        agents.retain(|id, _| w.obj(*id).is_ok());
        let ids = w.component_ids(AGENT_CLASS).to_vec();
        let moving = agents.values().any(|a| !a.stopped && a.crossing.is_none()
            && a.requested_velocity.is_none() && (a.pending.is_some() || a.path.is_some()));
        (ids, moving)
    };
    // Obstacle topology also affects standalone NavMesh queries in a
    // scene with no moving agents. Snapshot once per AI update.
    let obstacles = super::obstacle::capture(e, moving, delta)?;
    let crowd = if moving { crowd::Crowd::capture(e, obstacles)? } else { crowd::Crowd::default() };
    for id in ids {
        // A cached path or property read can outlive Behaviour.enabled.
        // Even a zero-velocity update projects onto the nearest walkable
        // polygon, which would move a script-positioned actor off its anchor.
        {
            let world = e.world()?;
            let Ok(obj) = world.obj(id) else {
                drop(world);
                data(e)?.agent_runtime.agents.remove(&id);
                continue;
            };
            let crate::native::world::Kind::Component(component) = &obj.kind else {
                continue;
            };
            if !component.enabled || !world.active_in_hierarchy(component.go)
                || world.go(component.go)?.scene == crate::native::loader::ASSET_SCENE {
                continue;
            }
        }
        if unbound(e, id)? {
            continue;
        }
        let at = position(e, id)?;
        let speed = num(e, id, "m_Speed", 3.5)?;
        let acceleration = num(e, id, "m_Acceleration", 8.0)?;
        let angular = num(e, id, "m_AngularSpeed", 120.0)?;
        let stopping = num(e, id, "m_StoppingDistance", 0.0)?;
        let braking = props::get_num(e, id, "m_AutoBraking", 1.0)? != 0.0;
        let mut s = data(e)?.agent_runtime.agents.get(&id).cloned().unwrap_or_default();
        // A13F53 preserves the crossing state when the destination changes.
        // Resume the corridor from the landing, never from a projected point
        // on an unrelated surface beneath the link.
        if s.crossing.is_none()
            && (s.pending.is_some() || (s.stale && num(e, id, "m_AutoRepath", 1.0)? != 0.))
        {
            let target = match s.pending.take() {
                Some(point) => Some(point),
                None => destination_point(e, id, s.destination)?,
            };
            s.path = if let Some(target) = target {
                let route = plan(e, id, at, target)?;
                (route.status != INVALID).then(|| std::sync::Arc::new(route))
            } else {
                None
            };
            s.corner = 1;
            s.stale = false;
        }
        let basis = orientation::basis(e, id, at, s.crossing.map(|l| l.handle))?;
        let up = basis * Vec3::Y;
        let planar = |v: Vec3| v - up * up.dot(v);
        let manual = s.requested_velocity.take();
        s.desired = Vec3::ZERO;
        if manual.is_none() && !s.stopped && s.path.is_some() && s.crossing.is_none() {
            let path = s.path.as_ref().unwrap();
            // A funnel corner can be exactly on a wall. Rounding it before
            // the portal is reached would steer into the blocked polygon.
            while s.corner + 1 < path.corners.len()
                && planar(steering(&s, at) - at).length_squared() < 1e-10
                // Vertical links have coincident planar endpoints.
                && !path.crossings.iter().any(|l| l.exit_corner == s.corner)
            {
                s.corner += 1;
            }
            if let Some(&link) = path.crossings.iter().find(|l| l.exit_corner >= s.corner)
                && (link.exit_corner == s.corner || (link.exit_corner == s.corner + 1
                    && traversal::can_enter(link.start - at, dimensions(e, id, transform(e, id)?)?.0, s.velocity, delta)))
            {
                let occupied = data(e)?.agent_runtime.occupies(link.handle);
                if occupied || matches!(baked::link_status(e, link.handle)?, Some((false, ..))) {
                    s.velocity = Vec3::ZERO;
                    data(e)?.agent_runtime.agents.insert(id, s);
                    continue;
                }
                s.enter(at, link);
            }
        }
        if let Some(link) = s.crossing {
            let Some(_) = baked::link_status(e, link.handle)? else {
                s.detach();
                data(e)?.agent_runtime.agents.insert(id, s);
                continue;
            };
            let auto = props::get_num(e, id, "m_AutoTraverseOffMeshLink", 1.)? != 0.;
            // A19853..A1987A tests isStopped and autoTraverseOffMeshLink.
            // Deactivation blocks future entries, not a live reservation.
            let next = if !s.stopped && auto {
                let (radius, _) = dimensions(e, id, transform(e, id)?)?;
                match s.motion.advance(link, radius, speed.max(0.), delta) {
                    traversal::Step::Moving { point, velocity } => {
                        s.velocity = velocity;
                        s.desired = velocity;
                        Some(point)
                    }
                    traversal::Step::Landing(target) => {
                        if let Some(landing) = finish_crossing(e, id, &mut s, link)? {
                            let height = num(e, id, "m_Height", 2.)?.max(0.1);
                            let hit = baked::movement(e, landing, target, height, agent_type(e, id)?, areas(e, id)?)?;
                            let point = hit.map_or(landing, |hit| hit.end);
                            s.velocity = (point - link.end).normalize_or_zero() * speed.max(0.);
                            s.desired = s.velocity;
                            Some(point)
                        } else {
                            None
                        }
                    }
                }
            } else {
                s.velocity = Vec3::ZERO;
                // A stationary link can tilt the axis too. Avoid publishing
                // a position change when there is no offset to recompute.
                (s.update_position && num(e, id, "m_BaseOffset", 0.)? != 0.).then_some(at)
            };
            let link_up = orientation::basis(e, id, next.unwrap_or(link.end), s.crossing.map(|l| l.handle))? * Vec3::Y;
            orientation::align(e, id, &s, link_up, angular.to_radians() * delta)?;
            if let Some(point) = next {
                place(e, id, &mut s, point)?;
            }
            data(e)?.agent_runtime.agents.insert(id, s);
            continue;
        }
        let mut desired = Vec3::ZERO;
        if !s.stopped && s.path.is_some() {
            let left = remaining(&s, at);
            let target = steering(&s, at);
            let to = planar(target - at);
            if left > stopping.max(0.001) && to.length() > 1e-5 {
                let mut v = speed;
                if braking && left < speed * speed / (2.0 * acceleration.max(0.01)) {
                    v = speed * (left / (speed * speed / (2.0 * acceleration.max(0.01)))).sqrt();
                }
                desired = to.normalize() * v;
            }
        }
        if let Some(velocity) = manual {
            s.desired = velocity;
            s.velocity = velocity;
        } else {
            desired = crowd.steer(id, desired, delta, basis);
            s.desired = desired;
            let step = acceleration.max(0.0) * delta;
            s.velocity = s.velocity.move_towards(desired, step);
        }
        let mut next = if manual.is_none() && s.path.is_some() {
            let step = crowd.step(id, s.velocity, delta, basis, planar(steering(&s, at) - at));
            s.velocity = step / delta;
            at + step
        } else {
            at + s.velocity * delta
        };
        let height = num(e, id, "m_Height", 2.0)?.max(0.1);
        let agent = agent_type(e, id)?;
        let mask = areas(e, id)?;
        let mut on_mesh = true;
        if next == at {
            let placed = baked::project(e, at, height, Some(agent), mask)?;
            on_mesh = placed.is_some();
            next = placed.unwrap_or(at);
        } else if let Some(hit) = baked::movement(e, at, next, height, agent, mask)? {
            next = hit.end;
            s.velocity = (next - hit.start) / delta;
        } else {
            next = at;
            on_mesh = false;
            s.velocity = Vec3::ZERO;
        }
        if remaining(&s, next) <= stopping.max(0.001)
            && desired == Vec3::ZERO
            && s.velocity.length() < 1e-4
        {
            s.velocity = Vec3::ZERO;
        }
        // A tilt below a non-uniformly scaled parent changes worldScale.y.
        // Compute the base offset from the final rotation in this very step.
        if on_mesh {
            orientation::align(e, id, &s, up, angular.to_radians() * delta)?;
            place(e, id, &mut s, next)?;
        } else {
            // updatePosition controls who writes the Transform, not whether
            // a simulated floor exists. Keeping a detached agent's old point
            // here would resurrect it with a world-Y offset on reattachment
            // after e.g. removal of a tilted surface.
            s.detach();
        }
        data(e)?.agent_runtime.agents.insert(id, s);
    }
    Ok(())
}

#[test]
#[ignore = "requires Unity 2019.4 CoreModule and AIModule"]
fn inactive_navigation_preserves_scripted_pose_and_pending_route() -> anyhow::Result<()> {
    use crate::native::{bind::{self, core}, session};
    let path = std::path::PathBuf::from(std::env::var("UNITY_MODULES_2019")?);
    let mut vm = Runtime::with_game_config(Default::default());
    for module in ["UnityEngine.CoreModule.dll", "UnityEngine.AIModule.dll"] {
        vm.load_assembly(&std::fs::read(path.join(module))?)?;
    }
    let e = session::empty_engine("2019.4.9f1", [640, 480]);
    bind::install(&mut vm, &e);
    let scene = e.world()?.new_scene("Navigation", "Navigation.unity", 0);
    e.world()?.active_scene = scene;
    let go = core::create_game_object(&e, &mut vm, None, "actor", false)?;
    let ty = e.managed_type(&vm, AGENT)?;
    let id = core::add_component(&e, &mut vm, go, &ty)?;
    let tr = transform(&e, id)?;
    let anchor = Vec3::new(1., 2., 3.);
    core::set_behaviour_enabled(&e, &mut vm, id, false, true)?;
    e.world()?.set_world_position(tr, anchor)?;
    state(&e, id, |s| {
        s.pending = Some(anchor);
        s.velocity = Vec3::X * 2.;
    })?;
    frame(&e, 0.05)?;
    assert_eq!(position(&e, id)?, anchor);
    assert!(state(&e, id, |s| s.pending.is_some())?);
    core::set_active(&e, &mut vm, go, false)?;
    core::set_behaviour_enabled(&e, &mut vm, id, true, true)?;
    // The subtree list includes this locally inactive branch. A parent
    // toggle must not cause a crowd re-registration under it.
    let parent = core::create_game_object(&e, &mut vm, None, "group", false)?;
    let parent_tr = e.world()?.transform_of(parent)?;
    e.world()?.set_parent(tr, Some(parent_tr), true)?;
    core::set_active(&e, &mut vm, parent, false)?;
    core::set_active(&e, &mut vm, parent, true)?;
    frame(&e, 0.05)?;
    assert_eq!(position(&e, id)?, anchor);
    assert!(state(&e, id, |s| s.pending.is_some())?);
    core::set_active(&e, &mut vm, go, true)?;
    frame(&e, 0.05)?;
    assert!(!state(&e, id, |s| s.pending.is_some())?);
    Ok(())
}

pub(super) fn install(vm: &mut Runtime, e: &Shared) {
    sample::install(vm, e);
    // ---- NavMeshPath ----
    on(vm, e, PATH, &["InitializeNavMeshPath"], 0, true, |e, _, _| {
        let mut s = data(e)?;
        let r = &mut s.agent_runtime;
        r.next_path += 1;
        let h = r.next_path;
        r.paths.insert(h, Path { status: INVALID, ..Default::default() });
        Ok(Some(Value::NativeInt(h)))
    });
    on(vm, e, PATH, &[".ctor"], 0, false, |e, vm, a| {
        let h = {
            let mut s = data(e)?;
            let r = &mut s.agent_runtime;
            r.next_path += 1;
            r.paths.insert(r.next_path, Path { status: INVALID, ..Default::default() });
            r.next_path
        };
        let Value::Object(o) = &a[0] else { return Err(host("NavMeshPath receiver")) };
        vm.set_field(*o, "m_Ptr", Value::NativeInt(h))?;
        Ok(None)
    });
    on(vm, e, PATH, &["DestroyNavMeshPath"], 1, true, |e, _, a| {
        data(e)?.agent_runtime.paths.remove(&a[0].as_native_int()?);
        Ok(None)
    });
    on(vm, e, PATH, &["DestroyNavMeshPath"], 0, false, |e, vm, a| {
        let h = path_handle(vm, &a[0])?;
        data(e)?.agent_runtime.paths.remove(&h);
        Ok(None)
    });
    on(vm, e, PATH, &["get_status"], 0, false, |e, vm, a| {
        let h = path_handle(vm, &a[0])?;
        Ok(Some(Value::I32(data(e)?.agent_runtime.paths.get(&h).map_or(INVALID, |p| p.status))))
    });
    on(vm, e, PATH, &["ClearCornersInternal"], 0, false, |e, vm, a| {
        let h = path_handle(vm, &a[0])?;
        data(e)?.agent_runtime.paths.insert(h, Path { status: INVALID, ..Default::default() });
        Ok(None)
    });
    on(vm, e, PATH, &["CalculateCornersInternal"], 0, false, |e, vm, a| {
        let h = path_handle(vm, &a[0])?;
        let corners = data(e)?.agent_runtime.paths.get(&h).map(|p| p.corners.clone()).unwrap_or_default();
        let ty = e.managed_type(vm, "UnityEngine.Vector3")?;
        let mut values = Vec::with_capacity(corners.len());
        for c in corners {
            values.push(e.layouts.new_vec3(vm, c)?);
        }
        Ok(Some(Value::Object(vm.new_array(ty, values)?)))
    });
    on(vm, e, PATH, &["GetCornersNonAlloc"], 1, false, |e, vm, a| {
        use crysirror_dotnet::clr::value::{ManagedByRef, ObjectData};
        let h = path_handle(vm, &a[0])?;
        // A507E4..A5087F passes a null buffer and length zero for a null
        // array. 9F8443..9F845B rejects capacities below two before writing.
        if a[1].is_null() {
            return Ok(Some(Value::I32(0)));
        }
        let array = a[1].as_object()?;
        let ObjectData::Array { elements, .. } = vm.heap.get(array)? else {
            return Err(host("expected Vector3[] for NavMeshPath corners"));
        };
        let capacity = elements.len();
        if capacity < 2 {
            return Ok(Some(Value::I32(0)));
        }
        let corners = {
            let nav = data(e)?;
            let path = nav.agent_runtime.paths.get(&h).ok_or_else(|| host("unknown NavMeshPath handle"))?;
            path.corners[..capacity.min(path.corners.len())].to_vec()
        };
        for (index, &point) in corners.iter().enumerate() {
            let value = e.layouts.new_vec3(vm, point)?;
            vm.write_byref(&ManagedByRef::ArrayElement { array, index }, value)?;
        }
        Ok(Some(Value::I32(corners.len() as i32)))
    });
    // Static path queries on the NavMesh.
    const NAV: &str = "UnityEngine.AI.NavMesh";
    on(vm, e, NAV, &["INTERNAL_CALL_CalculatePathInternal", "CalculatePathInternal_Injected"], 4, true, |e, vm, a| {
        let (from, to) = (e.layouts.vec3(vm, &a[0])?, e.layouts.vec3(vm, &a[1])?);
        let areas = a[2].as_i32()? as u32;
        let h = path_handle(vm, &a[3])?;
        let costs = data(e)?.path_costs(None);
        let route = baked::plan(e, from, to, None, areas, baked::Projection::Query, &costs)?;
        let path = Path::planned(route, None, areas);
        let ok = path.status != INVALID;
        data(e)?.agent_runtime.paths.insert(h, path);
        Ok(boolean(ok))
    });
    on(vm, e, NAV, &["INTERNAL_CALL_CalculatePathFilterInternal", "CalculatePathFilterInternal_Injected"], 6, true, |e, vm, a| {
        let (from, to) = (e.layouts.vec3(vm, &a[0])?, e.layouts.vec3(vm, &a[1])?);
        let h = path_handle(vm, &a[2])?;
        let (agent, areas) = (a[3].as_i32()?, a[4].as_i32()? as u32);
        let costs = if a[5].is_null() { query_costs(&[])? }
            else { query_costs(&vm.array_values(&a[5])?)? };
        let route = baked::plan(e, from, to, Some(agent), areas, baked::Projection::Query, &costs)?;
        let path = Path::planned(route, Some(agent), areas);
        let ok = path.status != INVALID;
        data(e)?.agent_runtime.paths.insert(h, path);
        Ok(boolean(ok))
    });

    // ---- Agent destination and path ----
    on(vm, e, AGENT, &["SetDestination_Injected"], 1, false, |e, vm, a| {
        let (id, t) = (e.world()?.id(&a[0])?, e.layouts.vec3(vm, &a[1])?);
        Ok(boolean(request_destination(e, id, t)?))
    });
    on(vm, e, AGENT, &["INTERNAL_CALL_SetDestination"], 2, true, |e, vm, a| {
        let (id, t) = (e.world()?.id(&a[0])?, e.layouts.vec3(vm, &a[1])?);
        Ok(boolean(request_destination(e, id, t)?))
    });
    for (names, arity) in [(&["set_destination_Injected", "INTERNAL_set_destination"][..], 1)] {
        on(vm, e, AGENT, names, arity, false, |e, vm, a| {
            let (id, t) = (e.world()?.id(&a[0])?, e.layouts.vec3(vm, &a[1])?);
            request_destination(e, id, t)?;
            Ok(None)
        });
    }
    for (names, which) in [
        (&["get_destination_Injected", "INTERNAL_get_destination"][..], 0),
        (&["get_velocity_Injected", "INTERNAL_get_velocity"][..], 1),
        (&["get_desiredVelocity_Injected", "INTERNAL_get_desiredVelocity"][..], 2),
        (&["get_nextPosition_Injected", "INTERNAL_get_nextPosition"][..], 3),
        (&["get_steeringTarget_Injected", "INTERNAL_get_steeringTarget"][..], 4),
        (&["get_pathEndPosition_Injected", "INTERNAL_get_pathEndPosition"][..], 5),
    ] {
        on(vm, e, AGENT, names, 1, false, move |e, vm, a| {
            let id = e.world()?.id(&a[0])?;
            // A098F0 uses the positive-infinity sentinel for destination.
            // A09E65, A0A017 and A099AD read the Transform directly when
            // detached, even if the component has a nonzero base offset.
            if !registered(e, id)? {
                let value = match which {
                    0 => Vec3::splat(f32::INFINITY),
                    1 | 2 => Vec3::ZERO,
                    _ => {
                        let tr = transform(e, id)?;
                        e.world()?.world_position(tr)?
                    }
                };
                e.layouts.put_vec3(vm, &a[1], value)?;
                return Ok(None);
            }
            let at = position(e, id)?;
            let s = state(e, id, |s| s.clone())?;
            let v = match which {
                // A11249 reads the request only while pathPending. After
                // planning, destination and pathEndPosition share +0x0c,
                // including the reachable end of a partial path.
                0 => s.pending.or_else(|| s.path.as_ref()?.corners.last().copied()).unwrap_or(at),
                1 => s.velocity,
                2 => s.desired,
                3 => at + orientation::offset(e, id, at)?,
                4 => steering(&s, at),
                _ => s.path.as_ref().and_then(|p| p.corners.last().copied()).unwrap_or(at),
            };
            e.layouts.put_vec3(vm, &a[1], v)?;
            Ok(None)
        });
    }
    on(vm, e, AGENT, &["set_velocity_Injected", "INTERNAL_set_velocity"], 1, false, |e, vm, a| {
        let (id, v) = (e.world()?.id(&a[0])?, e.layouts.vec3(vm, &a[1])?);
        // A0BD80 dispatches the command only to an existing crowd record.
        if registered(e, id)? {
            state(e, id, |s| s.requested_velocity = Some(v))?;
        }
        Ok(None)
    });
    on(vm, e, AGENT, &["set_nextPosition_Injected", "INTERNAL_set_nextPosition"], 1, false, |e, vm, a| {
        let (id, p) = (e.world()?.id(&a[0])?, e.layouts.vec3(vm, &a[1])?);
        move_agent(e, id, |at| Ok(p - orientation::offset(e, id, at)?))?;
        Ok(None)
    });
    on(vm, e, AGENT, &["get_remainingDistance"], 0, false, |e, _, a| {
        let id = e.world()?.id(&a[0])?;
        if !registered(e, id)? {
            return Ok(Some(Value::F32(f32::INFINITY)));
        }
        let at = position(e, id)?;
        let s = state(e, id, |s| s.clone())?;
        Ok(Some(Value::F32(if s.path.is_some() { remaining(&s, at) } else { f32::INFINITY })))
    });
    on(vm, e, AGENT, &["get_hasPath"], 0, false, |e, _, a| {
        let id = e.world()?.id(&a[0])?;
        Ok(boolean(registered(e, id)? && state(e, id, |s| s.path.is_some())?))
    });
    for (name, pending) in [("get_pathPending", true), ("get_isPathStale", false)] {
        on(vm, e, AGENT, &[name], 0, false, move |e, _, a| {
            let id = e.world()?.id(&a[0])?;
            Ok(boolean(registered(e, id)? && state(e, id, |s| {
                if pending { s.pending.is_some() } else { s.path.is_some() && s.stale }
            })?))
        });
    }
    // Win64 A09300 reads the component's signed type ID. A0B450
    // stores a changed ID before removing the old crowd handle (A0AC10)
    // and registering at the current Transform (A08340).
    on(vm, e, AGENT, &["get_agentTypeID"], 0, false, |e, _, a| {
        let id = e.world()?.id(&a[0])?;
        Ok(Some(Value::I32(agent_type(e, id)?)))
    });
    on(vm, e, AGENT, &["set_agentTypeID"], 1, false, |e, _, a| {
        let id = e.world()?.id(&a[0])?;
        let new_type = a[1].as_i32()?;
        if new_type != agent_type(e, id)? {
            props::update_fields(e, id, |fields| {
                props::set_field(fields, "m_AgentTypeID", crate::managed::Value::Int(i64::from(new_type)));
            })?;
            agent_activation(e, id, true)?;
        }
        Ok(None)
    });
    // Both legacy walkableMask and areaMask point to the same getter
    // and setter (Win64 registration table entries 50..53, 7851A0/7852B0).
    on(vm, e, AGENT, &["get_areaMask", "get_walkableMask"], 0, false, |e, _, a| {
        let id = e.world()?.id(&a[0])?;
        Ok(Some(Value::I32(areas(e, id)? as i32)))
    });
    on(vm, e, AGENT, &["set_areaMask", "set_walkableMask"], 1, false, |e, _, a| {
        let id = e.world()?.id(&a[0])?;
        let mask = a[1].as_i32()?;
        if areas(e, id)? != mask as u32 {
            props::update_fields(e, id, |f| {
                let path = if f.fields("m_WalkableMask").is_some() { "m_WalkableMask.m_Bits" } else { "m_WalkableMask" };
                props::set_field(f, path, crate::managed::Value::Int(i64::from(mask)));
            })?;
            data(e)?.agent_runtime.invalidate(Some(id));
        }
        Ok(None)
    });
    on(vm, e, AGENT, &["get_autoRepath"], 0, false, |e, _, a| {
        let id = e.world()?.id(&a[0])?;
        Ok(boolean(num(e, id, "m_AutoRepath", 1.0)? != 0.0))
    });
    on(vm, e, AGENT, &["set_autoRepath"], 1, false, |e, _, a| {
        let id = e.world()?.id(&a[0])?;
        let enabled = bool_arg(&a[1])?;
        props::update_fields(e, id, |f| props::set_field(f, "m_AutoRepath", crate::managed::Value::Bool(enabled)))?;
        Ok(None)
    });
    on(vm, e, AGENT, &["get_pathStatus"], 0, false, |e, _, a| {
        let id = e.world()?.id(&a[0])?;
        if !registered(e, id)? {
            return Ok(Some(Value::I32(INVALID)));
        }
        Ok(Some(Value::I32(state(e, id, |s| s.path.as_ref().map_or(COMPLETE, |p| p.status))?)))
    });
    for (method, owner) in [("get_isOnNavMesh", false), ("GetOwnerInternal", true)] {
        on(vm, e, AGENT, &[method], 0, false, move |e, _, a| {
            let id = e.world()?.id(&a[0])?;
            let enabled = registered(e, id)?;
            if enabled && let Some(link) = state(e,id,|s|s.crossing)?
                && let Some((_,id,_)) = baked::link_status(e,link.handle)? {
                if owner {
                    let w = e.world()?;
                    return Ok(Some(w.wrapper_opt(w.generation_from_instance_id(id))));
                }
                return Ok(boolean(true));
            }
            let placed = if enabled {
                let at = position(e, id)?;
                let height = num(e, id, "m_Height", 2.0)?.max(0.1);
                baked::placement(e, at, height, Some(agent_type(e, id)?), areas(e, id)?)?
            } else {
                None
            };
            if owner {
                let w = e.world()?;
                Ok(Some(w.wrapper_opt(placed.and_then(|(_, owner)| w.generation_from_instance_id(owner)))))
            } else {
                Ok(boolean(placed.is_some()))
            }
        });
    }
    on(vm, e, AGENT, &["get_isStopped"], 0, false, |e, _, a| {
        let id = e.world()?.id(&a[0])?;
        Ok(boolean(registered(e, id)? && state(e, id, |s| s.stopped)?))
    });
    on(vm, e, AGENT, &["set_isStopped"], 1, false, |e, _, a| {
        let (id, v) = (e.world()?.id(&a[0])?, bool_arg(&a[1])?);
        set_stopped(e, id, v)?;
        Ok(None)
    });
    on(vm, e, AGENT, &["Stop", "StopInternal"], 0, false, |e, _, a| {
        let id = e.world()?.id(&a[0])?;
        set_stopped(e, id, true)?;
        Ok(None)
    });
    on(vm, e, AGENT, &["Stop"], 1, false, |e, _, a| {
        let id = e.world()?.id(&a[0])?;
        if !registered(e, id)? {
            return Ok(None);
        }
        let immediate = a[1].as_i32()? != 0;
        state(e, id, |s| {
            s.stopped = true;
            if immediate { s.velocity = Vec3::ZERO; s.requested_velocity = None; }
        })?;
        Ok(None)
    });
    on(vm, e, AGENT, &["Resume"], 0, false, |e, _, a| {
        let id = e.world()?.id(&a[0])?;
        set_stopped(e, id, false)?;
        Ok(None)
    });
    on(vm, e, AGENT, &["get_updateUpAxis"], 0, false, |e, _, a| {
        let id = e.world()?.id(&a[0])?;
        Ok(boolean(state(e, id, |s| s.update_up_axis)?))
    });
    on(vm, e, AGENT, &["set_updateUpAxis"], 1, false, |e, _, a| {
        let id = e.world()?.id(&a[0])?;
        let enabled = bool_arg(&a[1])?;
        state(e, id, |s| s.update_up_axis = enabled)?;
        Ok(None)
    });
    for (prop, position) in [("updatePosition", true), ("updateRotation", false)] {
        on(vm, e, AGENT, &[&format!("get_{prop}")], 0, false, move |e, _, a| {
            let id = e.world()?.id(&a[0])?;
            Ok(boolean(state(e, id, |s| if position { s.update_position } else { s.update_rotation })?))
        });
        on(vm, e, AGENT, &[&format!("set_{prop}")], 1, false, move |e, _, a| {
            let (id, v) = (e.world()?.id(&a[0])?, bool_arg(&a[1])?);
            if position {
                sync_position(e, id, v)?;
            } else {
                state(e, id, |s| s.update_rotation = v)?;
            }
            Ok(None)
        });
    }
    on(vm, e, AGENT, &["ResetPath"], 0, false, |e, _, a| {
        let id = e.world()?.id(&a[0])?;
        if !registered(e, id)? {
            return Ok(None);
        }
        reset_path(e, id)?;
        Ok(None)
    });
    on(vm, e, AGENT, &["SetPath"], 1, false, |e, vm, a| {
        let id = e.world()?.id(&a[0])?;
        if !registered(e, id)? {
            return Ok(boolean(false));
        }
        let h = path_handle(vm, &a[1])?;
        let mut path = data(e)?.agent_runtime.paths.get(&h).cloned()
            .ok_or_else(|| host("unknown NavMeshPath handle"))?;
        // A0B946..A0B952 sends both invalid and empty paths to the
        // same crowd reset as ResetPath (A0BA73 -> A14550).
        let Some(&destination) = path.corners.last().filter(|_| path.status != INVALID) else {
            reset_path(e, id)?;
            return Ok(boolean(false));
        };
        if path.filter.is_some() {
            path.assigned_to(agent_type(e, id)?, areas(e, id)?);
        }
        state(e, id, |s| {
            s.destination = destination;
            s.corner = 1;
            s.crossing = None;
            s.pending = None;
            s.stale = false;
            s.path = Some(std::sync::Arc::new(path));
        })?;
        Ok(boolean(true))
    });
    on(vm, e, AGENT, &["CopyPathTo"], 1, false, |e, vm, a| {
        let id = e.world()?.id(&a[0])?;
        let h = path_handle(vm, &a[1])?;
        // A08CDD explicitly clears the destination path on a missing handle.
        let path = if registered(e, id)? {
            let at = position(e, id)?;
            state(e, id, |s| s.path.as_ref().map(|p| p.remaining_from(at, s.corner)))?
        } else {
            None
        }.unwrap_or_else(|| Path { status: INVALID, ..Default::default() });
        data(e)?.agent_runtime.paths.insert(h, path);
        Ok(None)
    });
    for (names, arity) in [(&["CalculatePathInternal_Injected"][..], 2usize), (&["INTERNAL_CALL_CalculatePathInternal"][..], 3)] {
        on(vm, e, AGENT, names, arity, arity == 3, move |e, vm, a| {
            let id = e.world()?.id(&a[0])?;
            let to = e.layouts.vec3(vm, &a[1])?;
            // A08820 fails before touching the path if the crowd handle
            // is absent, even within ordinary path-search height.
            if !registered(e, id)? || !to.is_finite() {
                return Ok(boolean(false));
            }
            let h = path_handle(vm, &a[2])?;
            let from = query_origin(e, id)?;
            let path = plan(e, id, from, to)?;
            let ok = path.status != INVALID;
            data(e)?.agent_runtime.paths.insert(h, path);
            Ok(boolean(ok))
        });
    }
    for (names, arity) in [(&["Warp_Injected"][..], 1usize), (&["INTERNAL_CALL_Warp"][..], 2)] {
        on(vm, e, AGENT, names, arity, arity == 2, |e, vm, a| {
            let id = e.world()?.id(&a[0])?;
            let p = e.layouts.vec3(vm, &a[1])?;
            Ok(boolean(warp(e, id, p)?))
        });
    }
    for (names, arity) in [(&["Move_Injected"][..], 1usize), (&["INTERNAL_CALL_Move"][..], 2)] {
        on(vm, e, AGENT, names, arity, arity == 2, |e, vm, a| {
            let id = e.world()?.id(&a[0])?;
            let offset = e.layouts.vec3(vm, &a[1])?;
            move_agent(e, id, |at| Ok(at + offset))?;
            Ok(None)
        });
    }
    for (names, arity) in [(&["Raycast_Injected"][..], 2usize), (&["INTERNAL_CALL_Raycast"][..], 3)] {
        on(vm, e, AGENT, names, arity, arity == 3, move |e, vm, a| {
            let id = e.world()?.id(&a[0])?;
            // A0AB85 and A08E6E return false without writing the hit.
            if !registered(e, id)? {
                return Ok(boolean(false));
            }
            let from = query_origin(e, id)?;
            let to = e.layouts.vec3(vm, &a[1])?;
            let hit = baked::trace(e, from, to, baked::Projection::Query, Some(agent_type(e, id)?), areas(e, id)?)?;
            write_raycast(e, vm, &a[2], from, hit)
        });
    }
    for (names, filter) in [(["Raycast_Injected", "INTERNAL_CALL_Raycast"], false), (["RaycastFilter_Injected", "INTERNAL_CALL_RaycastFilter"], true)] {
        on(vm, e, NAV, &names, 4 + usize::from(filter), true, move |e, vm, a| {
            let (from, to) = (e.layouts.vec3(vm, &a[0])?, e.layouts.vec3(vm, &a[1])?);
            let agent = if filter { Some(a[3].as_i32()?) } else { None };
            let areas = a[3 + usize::from(filter)].as_i32()? as u32;
            let hit = baked::trace(e, from, to, baked::Projection::Query, agent, areas)?;
            write_raycast(e, vm, &a[2], from, hit)
        });
    }
    // The closest edge to the agent, for its type and areas.
    on(vm, e, AGENT, &["FindClosestEdge"], 1, false, |e, vm, a| {
        let id = e.world()?.id(&a[0])?;
        if !registered(e, id)? {
            return Ok(boolean(false));
        }
        let at = query_origin(e, id)?;
        let (hit, found) = baked::closest_edge_hit(e, vm, at, Some(agent_type(e, id)?), areas(e, id)?)?;
        crate::native::math::put(vm, &a[1], hit)?;
        Ok(boolean(found))
    });
    // Unity 2019.4 Win64 Agent ctor A07E6C and reset A0ADC2. The
    // priority field has no m_ prefix in player data. frame() reads
    // these live settings before planning, steering and acceleration.
    use props::P;
    props::table(vm, e, AGENT, &[
        ("speed", "m_Speed", P::Float(3.5)),
        ("angularSpeed", "m_AngularSpeed", P::Float(120.)),
        ("acceleration", "m_Acceleration", P::Float(8.)),
        ("stoppingDistance", "m_StoppingDistance", P::Float(0.)),
        ("radius", "m_Radius", P::Float(0.5)),
        ("height", "m_Height", P::Float(2.)),
        ("autoBraking", "m_AutoBraking", P::Bool(true)),
        ("autoTraverseOffMeshLink", "m_AutoTraverseOffMeshLink", P::Bool(true)),
        ("avoidancePriority", "avoidancePriority", P::Int(50)),
        ("obstacleAvoidanceType", "m_ObstacleAvoidanceType", P::Int(4)),
    ]);
    on(vm, e, AGENT, &["get_baseOffset"], 0, false, |e, _, a| {
        let id = e.world()?.id(&a[0])?;
        Ok(Some(Value::F32(num(e, id, "m_BaseOffset", 0.)?)))
    });
    on(vm, e, AGENT, &["set_baseOffset"], 1, false, |e, _, a| {
        let id = e.world()?.id(&a[0])?;
        set_base_offset(e, id, f32_arg(&a[1])?)?;
        Ok(None)
    });
    on(vm,e,AGENT,&["get_isOnOffMeshLink"],0,false,|e,_,a|{
        let id=e.world()?.id(&a[0])?;
        if !registered(e, id)? {
            return Ok(boolean(false));
        }
        let link=state(e,id,|s|s.crossing)?;
        Ok(boolean(match link { Some(l)=>baked::link_status(e,l.handle)?.is_some(),None=>false }))
    });
    for (name, injected, next) in [
        ("GetCurrentOffMeshLinkDataInternal","GetCurrentOffMeshLinkDataInternal_Injected",false),
        ("GetNextOffMeshLinkDataInternal","GetNextOffMeshLinkDataInternal_Injected",true),
    ] {
        on(vm,e,AGENT,&[name],0,false,move |e,vm,a|{
            let id=e.world()?.id(&a[0])?;
            Ok(Some(link_info(e,vm,id,next)?))
        });
        on(vm,e,AGENT,&[injected],1,false,move |e,vm,a|{
            let id=e.world()?.id(&a[0])?;
            let value=link_info(e,vm,id,next)?;
            crate::native::math::put(vm,&a[1],value)?;
            Ok(None)
        });
    }
    on(vm,e,AGENT,&["CompleteOffMeshLink"],0,false,|e,_,a|{
        let id=e.world()?.id(&a[0])?;
        complete_crossing(e,id)?;
        Ok(None)
    });
    on(vm,e,AGENT,&["ActivateCurrentOffMeshLink"],1,false,|e,_,a|{
        let id=e.world()?.id(&a[0])?;
        if let Some(link)=state(e,id,|s|s.crossing)? {
            baked::set_link_active(e,link.handle,bool_arg(&a[1])?)?;
        }
        Ok(None)
    });
}
