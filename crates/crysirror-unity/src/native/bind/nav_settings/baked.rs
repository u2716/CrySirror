// SPDX-License-Identifier: MPL-2.0
//! Runtime instances of serialized class 238 DNAV surfaces, including the
//! class 196 reference installed by streamed and ordinary scene loading.
use super::{NAV, data, on};
use crate::{
    managed::Fields,
    native::{
        Engine, R, Shared, anyhow_err,
        assets::Source,
        host,
        math::{f32_arg, put},
        world::Kind,
    },
    navmesh::{Surface, SurfaceHit, carve::Cut},
};
use crysirror_dotnet::clr::{Runtime, Value};
use glam::{Quat, Vec3};
use std::{collections::{BTreeMap, HashMap}, sync::Arc};

use super::obstacle::{Obstacle, carving::{Carvers, Settings as CutSettings}};
mod automatic;
mod height;
mod scene_links;
pub(super) use scene_links::refresh_scene_links;
mod terrain;

#[derive(Clone, Default)]
struct Adjustments {
    meshes: Option<Arc<height::Heights>>,
    terrain: Option<Arc<terrain::TerrainHeights>>,
}

// The input surface stays immutable for the lifetime of a set of holes.
// Baked is cloned on some height queries, so share its cut records too.
struct CarvedSource {
    surface: Arc<Surface>,
    cuts: Vec<Cut>,
}

#[derive(Clone)]
struct Baked {
    automatic: Arc<[i32]>,
    heights: Adjustments,
    // Always cut the immutable source. Two instances of one asset can have
    // different poses and holes. Removing the last hole restores the Arc.
    original: Option<Arc<CarvedSource>>,
    // Reissue IDs after a topology change. A stale PolygonId must not
    // accidentally address a different triangle with the same index.
    query_id: Option<u32>,
    radius: f32,
    height: f32,
    surface: Arc<Surface>,
    agent: i32,
    position: Vec3,
    rotation: Quat,
}

impl Baked {
    fn source(&self) -> &Arc<Surface> {
        self.original.as_ref().map_or(&self.surface, |s| &s.surface)
    }

    fn recut(&mut self, carvers: &Carvers) -> bool {
        self.apply_cuts(carvers.cuts(self.position, self.rotation, self.radius, self.height))
    }

    fn record_carving(&self, changes: &mut HashMap<i32, u32>) {
        // Include areas that disappeared completely or just came back.
        // A path may use any matching polygon on this instance, even
        // when its current corner lies on another NavMeshData.
        let source = self.source();
        let mask = changes.entry(self.agent).or_default();
        for i in 0..source.polygon_count() {
            *mask |= source.poly_area(i).unwrap_or(u32::MAX);
            if *mask == u32::MAX { break; }
        }
    }

    fn apply_cuts(&mut self, mut cuts: Vec<Cut>) -> bool {
        // Project against this instance's uncut surface. A global change can
        // concern only another tile, floor or transformed copy of the asset.
        let source = self.source();
        let old = self.original.as_ref().map_or(&[][..], |s| s.cuts.as_slice());
        // Carvers emit in stable order. Previously accepted cuts at the same
        // position in that order need no new intersection query.
        let mut known = old.iter().peekable();
        cuts.retain(|cut| known.next_if(|prev| *prev == cut).is_some() || source.intersects_cut(cut));
        if cuts.as_slice() == old { return false; }
        let source = source.clone();
        if let Some(result) = source.carved(&cuts) {
            self.surface = Arc::new(result);
            self.original = Some(Arc::new(CarvedSource { surface: source, cuts }));
        } else {
            self.surface = source;
            self.original = None;
        }
        self.query_id = None;
        true
    }

    fn read(f: &Fields, cached: Option<(Arc<Surface>, Adjustments)>, file: Option<usize>) -> R<Self> {
        let position = f
            .components("m_Position")
            .filter(|v| v.len() == 3)
            .ok_or_else(|| host("NavMeshData.m_Position"))?;
        let rotation = f
            .components("m_Rotation")
            .filter(|v| v.len() == 4)
            .ok_or_else(|| host("NavMeshData.m_Rotation"))?;
        let agent = f
            .int("m_AgentTypeID")
            .ok_or_else(|| host("NavMeshData.m_AgentTypeID"))? as i32;
        let (surface, heights) = match cached {
            Some(pair) => pair,
            None => (
                Arc::new(Surface::decode(f).map_err(anyhow_err)?),
                Adjustments {
                    meshes: height::Heights::read(f)?,
                    terrain: terrain::TerrainHeights::read(f, file)?,
                },
            ),
        };
        let build = f.fields("m_NavMeshBuildSettings");
        Ok(Self {
            automatic: Arc::default(), original: None, query_id: None,
            radius: build.and_then(|v| v.float("agentRadius")).unwrap_or(0.5) as f32,
            height: build.and_then(|v| v.float("agentHeight")).unwrap_or(2.) as f32,
            surface,
            heights,
            agent,
            position: Vec3::from_slice(&position),
            rotation: Quat::from_slice(&rotation),
        })
    }

    fn adjusted(&self, e: &Engine, point: Vec3) -> R<Vec3> {
        if self.heights.meshes.is_none() && self.heights.terrain.is_none() {
            return Ok(point);
        }
        let local = self.rotation.conjugate() * (point - self.position);
        let mut y = self.heights.meshes.as_ref().and_then(|h| h.sample(local));
        if let Some(terrain) = &self.heights.terrain
            && let Some(t) = terrain.sample(e, local)?
        {
            y = Some(y.map_or(t, |mesh| mesh.max(t)));
        }
        Ok(y.map_or(point, |y| self.position + self.rotation * local.with_y(y)))
    }

    fn sample(&self, from: Vec3, radius: f32, areas: u32) -> Option<(usize, SurfaceHit)> {
        let local = self.rotation.conjugate() * (from - self.position);
        let (poly, mut hit) = self.surface.sample_polygon(local, radius, areas)?;
        hit.point = self.position + self.rotation * hit.point;
        Some((poly, hit))
    }
}

struct Registered {
    baked: Baked,
    asset: i32,
    owner: i32,
}

#[derive(Default)]
pub(super) struct Instances {
    carvers: Carvers,
    next_query_id: u32,
    entries: BTreeMap<i32, Registered>,
    links: BTreeMap<i32, Link>,
    next_link: i32,
    link_threshold: Option<f32>,
    query_extents: Option<Vec3>,
    scene_links: BTreeMap<i32, scene_links::Registration>,
    scenes: BTreeMap<i32, Option<Baked>>,
    next: i32,
    /// Surfaces built at run time, by NavMeshData asset.
    built: BTreeMap<i32, Arc<Surface>>,
}

pub(super) fn update_carvers(e: &Engine, delta: f32, current: Vec<(i32, Obstacle, CutSettings)>) -> R<()> {
    let mut settings = data(e)?;
    let all = &mut settings.baked;
    if !all.carvers.update(delta, current) { return Ok(()); }
    let mut changes = HashMap::new();
    for surface in all.scenes.values_mut().flatten()
        .chain(all.entries.values_mut().map(|r| &mut r.baked))
    {
        if surface.recut(&all.carvers) {
            surface.record_carving(&mut changes);
        }
    }
    if !changes.is_empty() {
        settings.agent_runtime.invalidate_carving(&changes);
    }
    Ok(())
}

/// A surface instance for low-level queries: stable key, surface, pose
/// and agent type. Scene surfaces have the top bit set.
pub(super) struct QuerySurface {
    pub key: u32,
    pub surface: Arc<Surface>,
    pub position: Vec3,
    pub rotation: Quat,
    pub agent: i32,
}

pub(super) fn query_surfaces(e: &Engine) -> R<Vec<QuerySurface>> {
    sync_scenes(e)?;
    let mut settings = data(e)?;
    let all = &mut settings.baked;
    let mut result = Vec::new();
    for (tag, surface) in all.scenes.values_mut().flatten().map(|s| (0x8000_0000, s))
        .chain(all.entries.values_mut().map(|r| (0, &mut r.baked)))
    {
        let key = if let Some(id) = surface.query_id {
            id
        } else {
            if all.next_query_id == 0x7fff_ffff {
                return Err(host("NavMesh query key space exhausted"));
            }
            all.next_query_id += 1;
            let id = tag | all.next_query_id;
            surface.query_id = Some(id);
            id
        };
        result.push(QuerySurface {
            key, surface: surface.surface.clone(), position: surface.position,
            rotation: surface.rotation, agent: surface.agent,
        });
    }
    Ok(result)
}

/// The pose stored on a NavMeshData asset.
pub(super) fn data_pose(e: &Engine, id: i32) -> R<(Vec3, Quat)> {
    let w = e.world()?;
    let Kind::Asset(asset) = &w.obj(id)?.kind else { return Err(host("expected NavMeshData asset")) };
    let f = asset.fields.as_ref().ok_or_else(|| host("unloaded NavMeshData fields"))?;
    let p = f.components("m_Position").filter(|v| v.len() == 3).ok_or_else(|| host("NavMeshData.m_Position"))?;
    let r = f.components("m_Rotation").filter(|v| v.len() == 4).ok_or_else(|| host("NavMeshData.m_Rotation"))?;
    Ok((Vec3::from_slice(&p), Quat::from_slice(&r)))
}

/// Make `surface` the data of asset `id`: its registered instances use it
/// from now on, and its source bounds and build settings are recorded.
pub(super) fn install_built(e: &Engine, id: i32, surface: Surface, center: Vec3, extents: Vec3, built: &crate::navmesh::build::Settings) -> R<()> {
    let surface = Arc::new(surface);
    {
        let mut w = e.world()?;
        if let Kind::Asset(a) = &mut w.obj_mut(id)?.kind
            && let Some(f) = a.fields.as_mut()
        {
            use crate::managed::{Fields, Value as Field};
            // A rebuilt surface supersedes the previous baked connections.
            if f.get("m_OffMeshLinks").is_some() {
                f.set("m_OffMeshLinks", Field::Array(Vec::new()));
            }
            f.set("m_SourceBounds", Field::Struct(Fields(vec![
                ("m_Center".into(), Field::Floats(center.to_array().to_vec())),
                ("m_Extent".into(), Field::Floats(extents.to_array().to_vec())),
            ])));
            f.set("m_NavMeshBuildSettings", Field::Struct(Fields([
                ("agentRadius", built.radius),
                ("agentHeight", built.height),
                ("agentSlope", built.slope_degrees),
                ("agentClimb", built.climb),
                ("cellSize", built.cell),
                ("minRegionArea", built.min_region_area),
            ].map(|(name, v)| (name.into(), Field::Float(f64::from(v)))).to_vec())));
        }
    }
    let mut settings = data(e)?;
    let all = &mut settings.baked;
    for entry in all.entries.values_mut().filter(|r| r.asset == id) {
        automatic::remove(&mut all.links, &entry.baked.automatic);
        entry.baked.automatic = Arc::default();
        entry.baked.original = None;
        entry.baked.query_id = None;
        entry.baked.radius = built.radius;
        entry.baked.height = built.height;
        all.query_extents = Some(Vec3::new(built.radius, built.height, built.radius));
        all.link_threshold = Some(built.radius.min(built.climb));
        entry.baked.surface = surface.clone();
        entry.baked.heights = Adjustments::default();
        entry.baked.recut(&all.carvers);
    }
    all.built.insert(id, surface);
    settings.agent_runtime.invalidate(None);
    Ok(())
}

fn register(e: &Engine, asset: &Value, transform: Option<(Vec3, Quat)>) -> R<i32> {
    let id = e.world()?.id(asset)?;
    let existing = {
        let d = data(e)?;
        d.baked.built.get(&id).map(|s| (s.clone(), Adjustments::default()))
            .or_else(|| d.baked.entries.values().find(|r| r.asset == id)
                .map(|r| (r.baked.source().clone(), r.baked.heights.clone())))
    };
    let w = e.world()?;
    let o = w.obj(id)?;
    let Kind::Asset(asset) = &o.kind else {
        return Err(host("expected NavMeshData asset"));
    };
    let f = asset
        .fields
        .as_ref()
        .ok_or_else(|| host("unloaded NavMeshData fields"))?;
    let mut baked = Baked::read(f, existing, asset.source.map(|s| s.file))?;
    let connections = automatic::read(f, baked.agent)?;
    let threshold = f.fields("m_NavMeshBuildSettings").and_then(scene_links::threshold);
    drop(w);
    // UnityPlayer 2019.4.9, RVAs 0x9fab60 / 0x9fac30: both overloads
    // call 0x9fad00; the explicit variant passes its own pose directly.
    if let Some((p, r)) = transform {
        baked.position = p;
        baked.rotation = r;
    }
    let mut settings = data(e)?;
    let instances = &mut settings.baked;
    let handle = instances
        .next
        .checked_add(1)
        .ok_or_else(|| host("NavMeshData handle space exhausted"))?;
    baked.automatic = instances.publish_automatic(connections)?;
    instances.next = handle;
    instances.link_threshold = threshold.or(instances.link_threshold);
    instances.query_extents = Some(Vec3::new(baked.radius, baked.height, baked.radius));
    baked.recut(&instances.carvers);
    instances.entries.insert(
        handle,
        Registered {
            baked,
            asset: id,
            owner: 0,
        },
    );
    settings.agent_runtime.invalidate(None);
    Ok(handle)
}

// Scene handles remain distinct when a scene is loaded additively twice.
// The first query after a scene change resolves its single settings PPtr.
fn sync_scenes(e: &Engine) -> R<()> {
    let scenes: Vec<_> = e
        .world()?
        .scenes
        .iter()
        .filter(|s| s.loaded)
        .filter_map(|s| Some((s.handle, s.source_file?)))
        .collect();
    {
        let mut settings = data(e)?;
        let mut removed = false;
        let Instances { links, scenes: installed, .. } = &mut settings.baked;
        installed.retain(|handle, surface| {
            let loaded = scenes.iter().any(|(h, _)| h == handle);
            if !loaded && let Some(surface) = surface {
                automatic::remove(links, &surface.automatic);
                removed = true;
            }
            loaded
        });
        if removed {
            settings.agent_runtime.invalidate(None);
        }
    }
    for (handle, file) in scenes {
        if data(e)?.baked.scenes.contains_key(&handle) {
            continue;
        }
        let mut files = e.files()?;
        let info = files.files[file]
            .file
            .objects
            .iter()
            .find(|o| o.class_id == 196);
        let mut baked = None;
        let mut connections = Vec::new();
        let mut threshold = None;
        if let Some(info) = info {
            let bytes = files.files[file].file.bytes(info).map_err(anyhow_err)?;
            if !matches!(bytes.len(), 8 | 12) {
                return Err(host("unsupported NavMeshSettings PPtr layout"));
            }
            let file_id = i32::from_le_bytes(bytes[0..4].try_into().unwrap());
            let path_id = if bytes.len() == 8 {i64::from(i32::from_le_bytes(bytes[4..8].try_into().unwrap()))}
                else {i64::from_le_bytes(bytes[4..12].try_into().unwrap())};
            if path_id != 0 {
                let file = files
                    .resolve(file, file_id)
                    .map_err(anyhow_err)?
                    .ok_or_else(|| host("missing scene NavMeshData dependency"))?;
                let f = files.decode(Source { file, path_id }).map_err(anyhow_err)?;
                let surface = Baked::read(&f, None, Some(file))?;
                connections = automatic::read(&f, surface.agent)?;
                threshold = f.fields("m_NavMeshBuildSettings").and_then(scene_links::threshold);
                baked = Some(surface);
            }
        }
        drop(files);
        let mut settings = data(e)?;
        if settings.baked.scenes.contains_key(&handle) {
            continue;
        }
        if let Some(ref mut scene) = baked {
            scene.automatic = settings.baked.publish_automatic(connections)?;
            settings.baked.link_threshold = threshold.or(settings.baked.link_threshold);
            settings.baked.query_extents = Some(Vec3::new(scene.radius, scene.height, scene.radius));
            scene.recut(&settings.baked.carvers);
            settings.agent_runtime.invalidate(None);
        }
        settings.baked.scenes.insert(handle, baked);
    }
    Ok(())
}

pub(super) fn placement(
    e: &Engine,
    from: Vec3,
    radius: f32,
    agent: Option<i32>,
    areas: u32,
) -> R<Option<(SurfaceHit, i32)>> {
    Ok(sample_with_distance(e, from, radius, agent, areas)?.map(|(hit, owner, _)| (hit, owner)))
}

fn sample_with_distance(
    e: &Engine, from: Vec3, radius: f32, agent: Option<i32>, areas: u32,
) -> R<Option<(SurfaceHit, i32, f32)>> {
    sync_scenes(e)?;
    let settings = data(e)?;
    let Some((b, _, mut hit, owner)) = nearest_instance(&settings.baked, from, radius, agent, areas)
    else { return Ok(None) };
    let distance = from.distance(hit.point);
    if b.heights.meshes.is_some() || b.heights.terrain.is_some() {
        let surface = b.clone();
        drop(settings);
        hit.point = surface.adjusted(e, hit.point)?;
    }
    Ok(Some((hit, owner, distance)))
}

fn nearest_instance(
    all: &Instances, from: Vec3, radius: f32, agent: Option<i32>, areas: u32,
) -> Option<(&Baked, usize, SurfaceHit, i32)> {
    let result = all
        .scenes
        .values()
        .flatten()
        .map(|b| (b, 0))
        .chain(all.entries.values().map(|r| (&r.baked, r.owner)))
        .filter(|(b, _)| agent.is_none_or(|id| id == -1 || id == b.agent))
        .filter_map(|(b, owner)| {
            let (poly, hit) = b.sample(from, radius, areas)?;
            Some((b, poly, hit, owner))
        })
        .min_by(|(_, _, a, _), (_, _, b, _)| a.priority(b, from));
    result
}

// A22F39 builds the box from the incoming world position and extents.
// A2309A tests each transformed candidate in those same world axes.
pub(super) fn sample_in_box(
    surface: &Surface, position: Vec3, rotation: Quat, at: Vec3, half: Vec3, areas: u32,
) -> Option<(usize, SurfaceHit)> {
    let local = rotation.conjugate() * (at - position);
    let world = |p: Vec3| position + rotation * p;
    let (poly, mut hit) = surface.sample_filtered(local, half.length(), areas, |p| {
        let point = world(p);
        point.cmpge(at - half).all() && point.cmple(at + half).all()
    })?;
    hit.point = world(hit.point);
    Some((poly, hit))
}

fn nearest_in_box(
    all: &Instances, at: Vec3, extents: Option<Vec3>, agent: Option<i32>, areas: u32,
) -> Option<(&Baked, usize, SurfaceHit, i32)> {
    all.scenes.values().flatten().map(|b| (b, 0))
        .chain(all.entries.values().map(|r| (&r.baked, r.owner)))
        .filter(|(b, _)| agent.is_none_or(|t| t == -1 || t == b.agent))
        .filter_map(|(b, owner)| {
            let half = extents.unwrap_or_else(|| Vec3::new(b.radius, b.height, b.radius));
            let (poly, hit) = sample_in_box(&b.surface, b.position, b.rotation, at, half, areas)?;
            Some((b, poly, hit, owner))
        })
        .min_by(|(_, _, a, _), (_, _, b, _)| a.priority(b, at))
}

// 9F9108 and 9FBB30 call 9F9600 with the query's type ID. The box uses
// the project agent's radius and height, with the last registered build's
// dimensions for an untyped query (9F96E1, populated at 9FAD55).
fn query_origin(
    settings: &super::Settings, at: Vec3, agent: Option<i32>, areas: u32,
) -> Option<(&Baked, usize, SurfaceHit, i32)> {
    let half = agent.filter(|&id| id != -1).and_then(|id| {
        let (_, f) = settings.agents.iter().find(|(_, f)| f.int("agentTypeID") == Some(i64::from(id)))?;
        let radius = f.float("agentRadius")? as f32;
        Some(Vec3::new(radius, f.float("agentHeight")? as f32, radius))
    }).or(settings.baked.query_extents);
    nearest_in_box(&settings.baked, at, half, agent, areas)
}

/// The local vertical comes from the NavMeshData instance, not a
/// triangle normal. Ordinary horizontal scenes need no extra polygon query.
pub(super) fn agent_basis(e: &Engine, from: Vec3, radius: f32, agent: i32, areas: u32, link: Option<i32>) -> R<Quat> {
    sync_scenes(e)?;
    let settings = data(e)?;
    let all = &settings.baked;
    if let Some(link) = link.and_then(|id| all.links.get(&id)) {
        return Ok(link.rotation);
    }
    let tilted = all.entries.values().map(|r| &r.baked)
        .chain(all.scenes.values().flatten())
        .any(|b| b.agent == agent && (b.rotation.x != 0. || b.rotation.z != 0.));
    if !tilted { return Ok(Quat::IDENTITY); }
    Ok(nearest_instance(all, from, radius, Some(agent), areas)
        .map_or(Quat::IDENTITY, |(b, ..)| b.rotation))
}

pub(super) struct Trace {
    pub start: Vec3,
    pub end: Vec3,
    pub wall: Option<Vec3>,
    pub mask: u32,
}

#[derive(Clone, Copy)]
pub(super) enum Projection {
    Query,
    Surface(f32),
}

impl From<f32> for Projection {
    fn from(radius: f32) -> Self { Self::Surface(radius) }
}

/// Traverse the connected surface in its local frame. Sampling the destination
/// alone can jump through walls or land on another storey.
pub(super) fn trace(
    e: &Engine, from: Vec3, to: Vec3, bounds: impl Into<Projection>, agent: Option<i32>, areas: u32,
) -> R<Option<Trace>> {
    sweep(e, from, to, bounds.into(), agent, areas, false)
}

/// A movement retains the tangential displacement when it contacts a wall.
/// Unlike a ray, it can slide along that edge, but cannot cross it.
pub(super) fn movement(
    e: &Engine, from: Vec3, to: Vec3, radius: f32, agent: i32, areas: u32,
) -> R<Option<Trace>> {
    sweep(e, from, to, Projection::Surface(radius), Some(agent), areas, true)
}

fn sweep(
    e: &Engine, from: Vec3, to: Vec3, bounds: Projection, agent: Option<i32>, areas: u32, slide: bool,
) -> R<Option<Trace>> {
    if !to.is_finite() {
        return Ok(None);
    }
    sync_scenes(e)?;
    let settings = data(e)?;
    let origin = match bounds {
        Projection::Query => query_origin(&settings, from, agent, areas),
        Projection::Surface(radius) => nearest_instance(&settings.baked, from, radius, agent, areas),
    };
    let Some((b, poly, hit, _)) = origin else { return Ok(None) };
    let local = |p| b.rotation.conjugate() * (p - b.position);
    let limit = b.surface.polygon_count().saturating_add(1);
    let target = local(to);
    let (visited, mut point, wall) = b.surface.walk_masked(
        poly, local(hit.point), target, areas, limit,
    );
    if slide && let Some((normal, _)) = wall {
        let remaining = target - point;
        let tangent = remaining - normal * normal.dot(remaining);
        if tangent.length_squared() > 1e-12 && let Some(&last) = visited.last() {
            point = b.surface.walk(last, point, point + tangent, areas, limit).1;
        }
    }
    let mut end = b.position + b.rotation * point;
    // 9FBCA1 reads the area of the final polygon, or the excluded
    // neighbor when a mask blocked movement. A bare wall has mask zero.
    let mask = match wall {
        Some((_, mask)) => mask,
        None => b.surface.poly_area(*visited.last().unwrap_or(&poly))
            .ok_or_else(|| host("NavMesh trace lost the terminal polygon"))?,
    };
    let wall = wall.map(|(normal, _)| b.rotation * normal);
    // 9FBC45 applies the terrain/height adjustment before returning the hit.
    if (slide || matches!(bounds, Projection::Query))
        && (b.heights.meshes.is_some() || b.heights.terrain.is_some())
    {
        let surface = b.clone();
        drop(settings);
        end = surface.adjusted(e, end)?;
    }
    Ok(Some(Trace {
        mask,
        start: hit.point,
        end,
        wall,
    }))
}

/// A surface corridor followed by a runtime link is one edge in this search.
pub(super) fn plan(
    e: &Engine,
    from: Vec3,
    to: Vec3,
    agent: Option<i32>,
    areas: u32,
    bounds: impl Into<Projection>,
    costs: &[f32; 32],
) -> R<Option<PlannedPath>> {
    sync_scenes(e)?;
    let settings = data(e)?;
    let world = &settings.baked;
    // 9F8778..9F87E5 resolves both ends before starting the search.
    // Missing a polygon is invalid. Unreachable valid polygons give partial paths.
    let (from, to, snap, source, target) = match bounds.into() {
        Projection::Surface(radius) => (from, to, radius, None, None),
        Projection::Query => {
            let Some((a, i, start, _)) = query_origin(&settings, from, agent, areas) else { return Ok(None) };
            let Some((b, j, end, _)) = query_origin(&settings, to, agent, areas) else { return Ok(None) };
            (start.point, end.point, a.radius.max(b.radius), Some((a, i)), Some((b, j)))
        }
    };
    let type_matches = |id| agent.is_none_or(|wanted| wanted == -1 || wanted == id);
    let surfaces: Vec<_> = world
        .scenes
        .values()
        .flatten()
        .chain(world.entries.values().map(|r| &r.baked))
        .filter(|s| type_matches(s.agent))
        .collect();
    let walk = |a, b, radius, start, goal| {
        surface_route(&surfaces, (a, start), (b, goal), areas, radius, costs)
    };
    let mut crossings = Vec::new();
    for (&handle, link) in world
        .links
        .iter()
        .filter(|(_, l)| l.active && type_matches(l.agent) && areas & (1 << l.area) != 0)
    {
        let price = if link.cost > 0.0 {
            link.cost
        } else {
            costs[link.area as usize]
        };
        let cost = link.start.distance(link.end) * price;
        let radius = snap.max(link.width * 0.5);
        crossings.push((link.start, link.end, cost, radius, handle));
        if link.bidirectional {
            crossings.push((link.end, link.start, cost, radius, handle));
        }
    }
    if crossings.is_empty() {
        return Ok(walk(from, to, snap, source, target).map(|route| PlannedPath {
            corners: route.corners,
            complete: route.complete,
            crossings: vec![],
        }));
    }

    // Node 0 is the start. Every other node is the exit of a directed link.
    // Keep the best incoming segment so a multi-link path can be reconstructed.
    let count = crossings.len() + 1;
    let mut distances = vec![f32::INFINITY; count];
    let mut visited = vec![false; count];
    let mut parents: Vec<Option<(usize, Vec<Vec3>)>> = vec![None; count];
    let mut best: Option<(usize, Route)> = None;
    distances[0] = 0.;
    while let Some(node) = (0..count)
        .filter(|&n| !visited[n] && distances[n].is_finite())
        .min_by(|&a, &b| distances[a].total_cmp(&distances[b]))
    {
        visited[node] = true;
        let distance = distances[node];
        if best
            .as_ref()
            .is_some_and(|(_, r)| r.complete && r.cost <= distance)
        {
            break;
        }
        let (at, radius) = if node == 0 {
            (from, snap)
        } else {
            let (_, exit, _, radius, _) = crossings[node - 1];
            (exit, radius)
        };
        let start = if node == 0 { source } else { None };
        if let Some(mut tail) = walk(at, to, radius, start, target) {
            tail.cost += distance;
            if best.as_ref().is_none_or(|(_, old)| tail.precedes(old, to)) {
                best = Some((node, tail));
            }
        }
        for (i, &(entry, _, price, width, _)) in crossings.iter().enumerate() {
            let next = i + 1;
            if visited[next] || distance + price >= distances[next] {
                continue;
            }
            if let Some(approach) = walk(at, entry, radius.max(width), start, None)
                && approach.complete
            {
                let total = distance + approach.cost + price;
                if total < distances[next] {
                    distances[next] = total;
                    parents[next] = Some((node, approach.corners));
                }
            }
        }
    }
    let Some((mut node, tail)) = best else {
        return Ok(None);
    };
    let mut segments = Vec::new();
    while let Some((previous, segment)) = parents[node].take() {
        segments.push((segment, crossings[node - 1]));
        node = previous;
    }
    let mut path = PlannedPath {
        corners: Vec::new(),
        crossings: Vec::new(),
        complete: tail.complete,
    };
    for (segment, (start, end, _, _, handle)) in segments.into_iter().rev() {
        path.extend(segment);
        path.extend([start]);
        path.extend([end]);
        path.crossings.push(Crossing {
            handle,
            start,
            end,
            exit_corner: path.corners.len() - 1,
        });
    }
    path.extend(tail.corners);
    Ok(Some(path))
}

pub(super) struct PlannedPath {
    pub corners: Vec<Vec3>,
    pub complete: bool,
    pub crossings: Vec<Crossing>,
}

impl PlannedPath {
    fn extend(&mut self, segment: impl IntoIterator<Item=Vec3>) {
        for point in segment {
            if self.corners.last().is_none_or(|prev| prev.distance_squared(point) >= 1e-8) {
                self.corners.push(point);
            }
        }
    }
}

#[derive(Clone,Copy)]
pub(super) struct Crossing {
    pub handle:i32,
    pub start:Vec3,
    pub end:Vec3,
    pub exit_corner:usize,
}

pub(super) fn active_link_mask(e: &Engine, handle: i32) -> R<u32> {
    Ok(data(e)?.baked.links.get(&handle).filter(|l| l.active)
        .map_or(0, |l| 1u32.checked_shl(l.area).unwrap_or(0)))
}

pub(super) fn link_status(e: &Engine, handle: i32) -> R<Option<(bool, i32, u16)>> {
    Ok(data(e)?
        .baked
        .links
        .get(&handle)
        .map(|link| (link.active, link.owner, link.kind)))
}

pub(super) fn set_link_active(e: &Engine, handle: i32, active: bool) -> R<()> {
    let mut settings = data(e)?;
    if let Some(link) = settings.baked.links.get_mut(&handle) && link.active != active {
        link.active = active;
        settings.agent_runtime.invalidate(None);
    }
    Ok(())
}

struct Route {
    corners: Vec<Vec3>,
    complete: bool,
    cost: f32,
}

impl Route {
    fn precedes(&self, other: &Self, target: Vec3) -> bool {
        if self.complete != other.complete { return self.complete; }
        if !self.complete {
            let gap = |r: &Self| r.corners.last().map_or(f32::INFINITY, |p| p.distance_squared(target));
            let order = gap(self).total_cmp(&gap(other));
            if !order.is_eq() { return order.is_lt(); }
        }
        self.cost < other.cost
    }
}

fn surface_route(
    surfaces: &[&Baked],
    (from, source): (Vec3, Option<(&Baked, usize)>),
    (to, target): (Vec3, Option<(&Baked, usize)>),
    areas: u32,
    snap: f32,
    costs: &[f32; 32],
) -> Option<Route> {
    let mut best = None;
    for &surface in surfaces {
        let inverse = surface.rotation.conjugate();
        let a = inverse * (from - surface.position);
        let b = inverse * (to - surface.position);
        let start = match source {
            Some((owner, poly)) if std::ptr::eq(owner, surface) => (poly, a),
            Some(_) => continue,
            None => {
                let Some(hit) = surface.surface.sample_polygon(a, snap, areas) else { continue };
                (hit.0, hit.1.point)
            }
        };
        let goal = match target {
            Some((owner, poly)) => std::ptr::eq(owner, surface).then_some((poly, b)),
            None => surface.surface.sample_polygon(b, snap, areas).map(|(i, hit)| (i, hit.point)),
        };
        let Some((corners, complete, cost)) = surface.surface.weighted_corridor(
            start, goal, b, areas, costs,
        ) else {
            continue;
        };
        let corners = corners
            .into_iter()
            .map(|p| surface.position + surface.rotation * p)
            .collect();
        let route = Route {
            corners,
            complete,
            cost,
        };
        if best.as_ref().is_none_or(|old| route.precedes(old, to)) {
            best = Some(route);
        }
    }
    best
}

/// The closest surface point within `radius`, for agent placement.
pub(super) fn project(e: &Engine, at: Vec3, radius: f32, agent: Option<i32>, areas: u32) -> R<Option<Vec3>> {
    Ok(placement(e, at, radius, agent, areas)?.map(|(hit, _)| hit.point))
}

/// Initial agent registration uses a world-space search box, even on
/// rotated data. 2019.4 A0E4C1..A0E505, A23090..A230A1 and 648FA0;
/// 2017.4 7430F4..74312C and 2021.3 876DDD..876E1A use the same factors.
pub(super) fn attach(e: &Engine, at: Vec3, radius: f32, agent: i32, areas: u32) -> R<Option<Vec3>> {
    sync_scenes(e)?;
    let settings = data(e)?;
    let all = &settings.baked;
    let extents = Vec3::new(20., 15., 20.) * radius;
    let Some((surface, _, hit, _)) = nearest_in_box(all, at, Some(extents), Some(agent), areas) else {
        return Ok(None);
    };
    let surface = surface.clone();
    drop(settings);
    Ok(Some(surface.adjusted(e, hit.point)?))
}

pub(super) fn install(vm: &mut Runtime, e: &Shared) {
    scene_links::install(vm, e);
    on(vm, e, NAV, &["AddOffMeshLinks"], 0, true, |e, vm, _| {
        refresh_scene_links(e, vm, true)?;
        Ok(None)
    });
    on(vm, e, NAV, &["RestoreNavMesh"], 0, true, |e, _, _| {
        let (old, half, threshold) = {
            let mut settings = data(e)?;
            let world = &mut settings.baked;
            (std::mem::take(&mut world.scenes), world.query_extents, world.link_threshold)
        };
        let result = sync_scenes(e);
        let mut settings = data(e)?;
        let world = &mut settings.baked;
        // Only discard links belonging to the snapshot we retire. A failed
        // reload may already have published a prefix of the new scenes.
        let retired = if result.is_ok() {
            old
        } else {
            world.query_extents = half;
            world.link_threshold = threshold;
            std::mem::replace(&mut world.scenes, old)
        };
        for surface in retired.values().flatten() {
            automatic::remove(&mut world.links, &surface.automatic);
        }
        result?;
        settings.agent_runtime.invalidate(None);
        Ok(None)
    });
    on(
        vm,
        e,
        NAV,
        &["AddNavMeshDataInternal"],
        1,
        true,
        |e, _, a| Ok(Some(Value::I32(register(e, &a[0], None)?))),
    );
    on(
        vm,
        e,
        NAV,
        &[
            "AddNavMeshDataTransformedInternal_Injected",
            "INTERNAL_CALL_AddNavMeshDataTransformedInternal",
        ],
        3,
        true,
        |e, vm, a| {
            let p = e.layouts.vec3(vm, &a[1])?;
            let q = e.layouts.quat(vm, &a[2])?;
            Ok(Some(Value::I32(register(e, &a[0], Some((p, q)))?)))
        },
    );
    on(
        vm,
        e,
        NAV,
        &["RemoveNavMeshDataInternal"],
        1,
        true,
        |e, _, a| {
            let mut settings = data(e)?;
            if let Some(entry) = settings.baked.entries.remove(&a[0].as_i32()?) {
                automatic::remove(&mut settings.baked.links, &entry.baked.automatic);
                settings.agent_runtime.invalidate(None);
            }
            Ok(None)
        },
    );
    on(
        vm,
        e,
        NAV,
        &["IsValidNavMeshDataHandle"],
        1,
        true,
        |e, _, a| {
            Ok(Some(Value::I32(i32::from(
                data(e)?.baked.entries.contains_key(&a[0].as_i32()?),
            ))))
        },
    );
    on(vm, e, NAV, &["InternalSetOwner"], 2, true, |e, _, a| {
        let mut s = data(e)?;
        let entry = s.baked.entries.get_mut(&a[0].as_i32()?);
        if let Some(entry) = entry {
            entry.owner = a[1].as_i32()?;
            return Ok(Some(Value::I32(1)));
        }
        Ok(Some(Value::I32(0)))
    });
    on(vm, e, NAV, &["InternalGetOwner"], 1, true, |e, _, a| {
        let id = data(e)?
            .baked
            .entries
            .get(&a[0].as_i32()?)
            .map(|entry| entry.owner);
        let w = e.world()?;
        Ok(Some(w.wrapper_opt(id.and_then(|id| w.generation_from_instance_id(id)))))
    });
    for (filter, names) in [
        (
            false,
            ["SamplePosition_Injected", "INTERNAL_CALL_SamplePosition"],
        ),
        (
            true,
            [
                "SamplePositionFilter_Injected",
                "INTERNAL_CALL_SamplePositionFilter",
            ],
        ),
    ] {
        on(
            vm,
            e,
            NAV,
            &names,
            if filter { 5 } else { 4 },
            true,
            move |e, vm, a| {
                let origin = e.layouts.vec3(vm, &a[0])?;
                let agent = if filter { Some(a[3].as_i32()?) } else { None };
                let hit = sample_with_distance(
                    e,
                    origin,
                    f32_arg(&a[2])?,
                    agent,
                    a[3 + usize::from(filter)].as_i32()? as u32,
                )?.map(|(hit, _, distance)| (hit.point, hit.mask, distance));
                let layout = e.layouts.get(vm, "UnityEngine.AI.NavMeshHit")?;
                let Value::Struct(mut result) = vm.default_value(&layout.ty)? else {
                    return Err(host("expected NavMeshHit"));
                };
                let position = hit.map_or(Vec3::splat(f32::INFINITY), |h| h.0);
                let point = e.layouts.new_vec3(vm, position)?;
                for field in layout.fields {
                    let value = match vm
                        .assembly(field.assembly)?
                        .field(field.token)?
                        .name
                        .as_str()
                    {
                        "m_Position" => point.clone(),
                        "m_Distance" => {
                            Value::F32(hit.map_or(f32::INFINITY, |h| h.2))
                        }
                        "m_Mask" => Value::I32(hit.map_or(0, |h| h.1) as i32),
                        "m_Hit" => Value::I32(i32::from(hit.is_some())),
                        "m_Normal" => continue,
                        name => return Err(host(format!("unknown NavMeshHit field {name}"))),
                    };
                    result.fields.insert(field, value);
                }
                put(vm, &a[1], Value::Struct(result))?;
                Ok(Some(Value::I32(i32::from(hit.is_some()))))
            },
        );
    }
    // ---- triangulation and edges over every registered surface ----
    fn triangulation(e: &Engine) -> R<(Vec<Vec3>, Vec<u32>, Vec<i32>)> {
        sync_scenes(e)?;
        let settings = data(e)?;
        let all = &settings.baked;
        let (mut v, mut i, mut a) = (Vec::new(), Vec::new(), Vec::new());
        for b in all.scenes.values().flatten().chain(all.entries.values().map(|r| &r.baked)) {
            let (bv, bi, ba) = b.surface.triangulation();
            let base = v.len() as u32;
            v.extend(bv.into_iter().map(|p| b.position + b.rotation * p));
            i.extend(bi.into_iter().map(|x| x + base));
            a.extend(ba);
        }
        Ok((v, i, a))
    }
    fn triangulation_value(e: &Engine, vm: &mut Runtime) -> R<Value> {
        let (v, i, a) = triangulation(e)?;
        let layout = e.layouts.get(vm, "UnityEngine.AI.NavMeshTriangulation")?;
        let Value::Struct(mut s) = vm.default_value(&layout.ty)? else { return Err(host("NavMeshTriangulation layout")) };
        let v3 = e.managed_type(vm, "UnityEngine.Vector3")?;
        let mut verts = Vec::with_capacity(v.len());
        for p in v {
            verts.push(e.layouts.new_vec3(vm, p)?);
        }
        let int = vm.builtin("System.Int32");
        let verts = Value::Object(vm.new_array(v3, verts)?);
        let indices = Value::Object(vm.new_array(int.clone(), i.into_iter().map(|x| Value::I32(x as i32)).collect())?);
        let areas = Value::Object(vm.new_array(int, a.into_iter().map(Value::I32).collect())?);
        for f in layout.fields {
            let v = match vm.assembly(f.assembly)?.field(f.token)?.name.as_str() {
                "vertices" => verts.clone(),
                "indices" => indices.clone(),
                "areas" | "layers" => areas.clone(),
                _ => continue,
            };
            s.fields.insert(f, v);
        }
        Ok(Value::Struct(s))
    }
    on(vm, e, NAV, &["CalculateTriangulation_Injected"], 1, true, |e, vm, a| {
        let v = triangulation_value(e, vm)?;
        put(vm, &a[0], v)?;
        Ok(None)
    });
    on(vm, e, NAV, &["Triangulate"], 2, true, |e, vm, a| {
        let v = triangulation_value(e, vm)?;
        let vertices = super::super::extras::get_field(vm, &v, "vertices")?;
        let indices = super::super::extras::get_field(vm, &v, "indices")?;
        put(vm, &a[0], vertices)?;
        put(vm, &a[1], indices)?;
        Ok(None)
    });
    on(vm, e, NAV, &["TriangulateInternal"], 0, true, |e, vm, _| {
        let v = triangulation_value(e, vm)?;
        let ty = e.managed_type(vm, "UnityEngine.AI.NavMeshTriangulation")?;
        Ok(Some(vm.box_value(v, &ty)?))
    });
    for (name, filter) in [
        ("FindClosestEdge_Injected", false), ("INTERNAL_CALL_FindClosestEdge", false),
        ("FindClosestEdgeFilter_Injected", true), ("INTERNAL_CALL_FindClosestEdgeFilter", true),
    ] {
        on(vm, e, NAV, &[name], 3 + usize::from(filter), true, move |e, vm, a| {
            let at = e.layouts.vec3(vm, &a[0])?;
            let agent = if filter { Some(a[2].as_i32()?) } else { None };
            let areas = a[2 + usize::from(filter)].as_i32()? as u32;
            let (hit, found) = closest_edge_hit(e, vm, at, agent, areas)?;
            put(vm, &a[1], hit)?;
            Ok(Some(Value::I32(i32::from(found))))
        });
    }
    // Runtime links belong to the navigation world that registered them.
    on(vm, e, NAV, &["INTERNAL_CALL_AddLinkInternal", "AddLinkInternal_Injected"], 3, true, |e, vm, a| {
        let p = e.layouts.vec3(vm, &a[1])?;
        let q = e.layouts.quat(vm, &a[2])?;
        let link = crate::native::math::deref(vm, &a[0])?;
        let read = |vm: &mut Runtime, name: &str| super::super::physics::member(vm, &link, name);
        let (start, end) = (read(vm, "m_StartPosition")?, read(vm, "m_EndPosition")?);
        let (start, end) = (e.layouts.vec3(vm, &start)?, e.layouts.vec3(vm, &end)?);
        let width = f32_arg(&read(vm, "m_Width")?)?;
        let area = read(vm, "m_Area")?.as_i32()?;
        if !(0..32).contains(&area) {
            return Err(host(format!("invalid NavMesh link area {area}")));
        }
        let link = Link {
            kind: 0,
            active: true,
            rotation: q, start: p + q * start, end: p + q * end, width, owner: 0,
            cost: f32_arg(&read(vm, "m_CostModifier")?)?,
            bidirectional: read(vm, "m_Bidirectional")?.as_i32()? != 0,
            agent: read(vm, "m_AgentTypeID")?.as_i32()?,
            area: area as u32,
        };
        let mut settings = data(e)?;
        let instances = &mut settings.baked;
        let handle = instances.next_link.checked_add(1).ok_or_else(|| host("NavMesh link handle space exhausted"))?;
        instances.next_link = handle;
        instances.links.insert(handle, link);
        settings.agent_runtime.invalidate(None);
        Ok(Some(Value::I32(handle)))
    });
    on(vm, e, NAV, &["RemoveLinkInternal"], 1, true, |e, _, a| {
        let mut settings = data(e)?;
        if settings.baked.links.remove(&a[0].as_i32()?).is_some() {
            settings.agent_runtime.invalidate(None);
        }
        Ok(None)
    });
    on(vm, e, NAV, &["IsValidLinkHandle"], 1, true, |e, _, a| {
        Ok(Some(Value::I32(i32::from(data(e)?.baked.links.contains_key(&a[0].as_i32()?)))))
    });
    // Both component and runtime links are reserved during a live crossing.
    on(vm, e, NAV, &["SetOffMeshConnectionActive"], 2, true, |e, _, a| {
        let active = crate::native::math::bool_arg(&a[1])?;
        let mut settings = data(e)?;
        let changed = settings.baked.links.get_mut(&a[0].as_i32()?).is_some_and(|l| std::mem::replace(&mut l.active, active) != active);
        if changed {
            settings.agent_runtime.invalidate(None);
        }
        Ok(None)
    });
    on(vm, e, NAV, &["IsOffMeshConnectionActive"], 1, true, |e, _, a| {
        Ok(Some(Value::I32(i32::from(data(e)?.baked.links.get(&a[0].as_i32()?).is_some_and(|l| l.active)))))
    });
    on(vm, e, NAV, &["IsOffMeshConnectionOccupied"], 1, true, |e, _, a| {
        let handle = a[0].as_i32()?;
        let settings = data(e)?;
        let occupied = settings.baked.links.contains_key(&handle) && settings.agent_runtime.occupies(handle);
        Ok(Some(Value::I32(i32::from(occupied))))
    });
    on(vm, e, NAV, &["InternalSetLinkOwner"], 2, true, |e, _, a| {
        let mut settings = data(e)?;
        let Some(link) = settings.baked.links.get_mut(&a[0].as_i32()?) else { return Ok(Some(Value::I32(0))) };
        link.owner = a[1].as_i32()?;
        Ok(Some(Value::I32(1)))
    });
    on(vm, e, NAV, &["InternalGetLinkOwner"], 1, true, |e, _, a| {
        let owner = data(e)?.baked.links.get(&a[0].as_i32()?).map(|l| l.owner);
        let w = e.world()?;
        Ok(Some(w.wrapper_opt(owner.and_then(|id| w.generation_from_instance_id(id)))))
    });
    on(vm, e, NAV, &["RemoveAllNavMeshData"], 0, true, |e, _, _| {
        // Keep the scene handles so lazy discovery cannot resurrect removed surfaces.
        // A new scene handle still gets its normal load-time NavMesh.
        sync_scenes(e)?;
        let mut settings = data(e)?;
        let baked = &mut settings.baked;
        let removed = !baked.entries.is_empty() || !baked.links.is_empty()
            || baked.scenes.values().any(Option::is_some);
        baked.entries.clear();
        baked.links.clear();
        baked.scene_links.clear();
        for scene in baked.scenes.values_mut() {
            *scene = None;
        }
        if removed {
            settings.agent_runtime.invalidate(None);
        }
        Ok(None)
    });
    // 2017 calls this on the markup struct; 2018 and 2019 use a static icall.
    for is_static in [true, false] {
        on(vm, e, "UnityEngine.AI.NavMeshBuildMarkup", &["InternalGetRootGO"], 1, is_static, move |e, vm, a| {
            let id = a[usize::from(!is_static)].as_i32()?;
            let transform = e.managed_type(vm, "UnityEngine.Transform")?;
            let world = e.world()?;
            let Some(object) = world.objects.get(&id) else { return Ok(Some(Value::Null)) };
            Ok(Some(if vm.type_assignable(&object.ty, &transform)? { world.wrapper(id)? } else { Value::Null }))
        });
    }
    for ty in ["UnityEngine.AI.NavMeshBuildSource"] {
        for is_static in [true, false] {
            on(vm, e, ty, &["InternalGetComponent", "InternalGetObject"], 1, is_static, move |e, _, a| {
                let id = a[usize::from(!is_static)].as_i32()?;
                let w = e.world()?;
                Ok(Some(w.wrapper_opt(w.objects.contains_key(&id).then_some(id))))
            });
        }
    }
    for is_static in [true, false] {
        for (name, component_only) in [("GetOffMeshLinkInternal", true), ("GetLinkOwnerInternal", false)] {
            on(vm, e, "UnityEngine.AI.OffMeshLinkData", &[name], 1, is_static, move |e, _, a| {
                let instance = a[usize::from(!is_static)].as_i32()?;
                let w = e.world()?;
                let id = w.generation_from_instance_id(instance)
                    .filter(|&id| !component_only || w.obj(id).is_ok_and(|o| o.class == 191));
                Ok(Some(w.wrapper_opt(id)))
            });
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
struct Link {
    kind: u16,
    rotation: Quat,
    active: bool,
    area: u32,
    agent: i32,
    cost: f32,
    bidirectional: bool,
    start: Vec3,
    end: Vec3,
    width: f32,
    owner: i32,
}

/// NavMeshHit of the closest boundary edge to `at` (of `agent` when given).
pub(super) fn closest_edge_hit(e: &Engine, vm: &mut Runtime, at: Vec3, agent: Option<i32>, areas: u32) -> R<(Value, bool)> {
    sync_scenes(e)?;
    let found = {
        let settings = data(e)?;
        query_origin(&settings, at, agent, areas).and_then(|(b, poly, hit, _)| {
            let local = b.rotation.conjugate() * (hit.point - b.position);
            let (q, n, distance, mask) = b.surface.closest_edge_from(poly, local, areas)?;
            Some((b.position + b.rotation * q, b.rotation * n, distance, mask))
        })
    };
    let layout = e.layouts.get(vm, "UnityEngine.AI.NavMeshHit")?;
    let Value::Struct(mut result) = vm.default_value(&layout.ty)? else { return Err(host("expected NavMeshHit")) };
    let (pos, normal, dist, mask) = match found {
        Some(hit) => hit,
        None => (Vec3::splat(f32::INFINITY), Vec3::ZERO, f32::INFINITY, 0),
    };
    let (pv, nv) = (e.layouts.new_vec3(vm, pos)?, e.layouts.new_vec3(vm, normal)?);
    for field in layout.fields {
        let value = match vm.assembly(field.assembly)?.field(field.token)?.name.as_str() {
            "m_Position" => pv.clone(),
            "m_Normal" => nv.clone(),
            "m_Distance" => Value::F32(dist),
            "m_Mask" => Value::I32(mask as i32),
            "m_Hit" => Value::I32(i32::from(found.is_some())),
            name => return Err(host(format!("unknown NavMeshHit field {name}"))),
        };
        result.fields.insert(field, value);
    }
    Ok((Value::Struct(result), found.is_some()))
}

#[test]
fn query_projection_uses_agent_box_and_preserves_the_selected_instance() -> anyhow::Result<()> {
    use crate::managed::Value as Field;
    let floor = Arc::new(Surface::decode(&Fields(vec![
        ("m_NavMeshTiles".into(), Field::Array(vec![crate::navmesh::tests::rectangle(0,0,0)])),
        ("m_NavMeshBuildSettings".into(), Field::Struct(Fields(vec![
            ("agentClimb".into(), Field::Float(0.3)),
        ]))),
    ]))?);
    let lower = Baked {
        automatic: Arc::default(), original: None, query_id: None, radius: 0.5, height: 2.,
        surface: floor, heights: Adjustments::default(), agent: 7,
        position: Vec3::ZERO, rotation: Quat::IDENTITY,
    };
    let mut settings = super::Settings::default();
    settings.agents.push(("test".into(), Fields(vec![
        ("agentTypeID".into(), Field::Int(7)),
        ("agentRadius".into(), Field::Float(0.125)),
        ("agentHeight".into(), Field::Float(2.)),
    ])));
    settings.baked.query_extents = Some(Vec3::new(0.5, 2., 0.5));
    settings.baked.scenes.insert(1, Some(lower.clone()));
    let at = Vec3::new(0.5, 1.5, 0.5);
    let side = Vec3::new(1.25, 0., 0.5);
    assert!(query_origin(&settings, at, Some(-1), 1).is_some());
    assert!(query_origin(&settings, at + Vec3::Y, None, 1).is_none());
    assert!(query_origin(&settings, side, None, 1).is_some());
    assert!(query_origin(&settings, side, Some(7), 1).is_none());
    assert!(query_origin(&settings, at, Some(8), 1).is_none());
    assert!(query_origin(&settings, at, None, 2).is_none());

    let upper = Baked { position: Vec3::Y * 0.25, ..lower.clone() };
    let a = Vec3::new(0.1, 0., 0.5);
    let b = Vec3::new(0.9, 0.25, 0.5);
    let path = surface_route(&[&lower, &upper], (a, Some((&lower, 0))),
        (b, Some((&upper, 0))), 1, 0.5, &[1.; 32]).unwrap();
    assert!(!path.complete, "adjacent storeys require a connection");
    Ok(())
}

#[test]
fn unrelated_carvers_keep_instance_surface_and_polygon_id() -> anyhow::Result<()> {
    use crate::managed::Value as Field;
    let floor = Arc::new(Surface::decode(&Fields(vec![
        ("m_NavMeshTiles".into(), Field::Array(vec![crate::navmesh::tests::rectangle(0,0,0)])),
        ("m_NavMeshBuildSettings".into(), Field::Struct(Fields(vec![
            ("agentClimb".into(), Field::Float(0.3)),
        ]))),
    ]))?);
    let mut a = Baked {
        automatic: Arc::default(), original: None, query_id: Some(1), radius: 0.5, height: 2.,
        surface: floor.clone(), heights: Adjustments::default(), agent: 0,
        position: Vec3::ZERO, rotation: Quat::IDENTITY,
    };
    let hole = Cut {
        outline: vec![
            Vec3::new(0.4, 0., 0.4), Vec3::new(0.6, 0., 0.4),
            Vec3::new(0.6, 0., 0.6), Vec3::new(0.4, 0., 0.6),
        ],
        min_y: -1., max_y: 1.,
    };
    let center = Vec3::new(0.5, 0., 0.5);
    assert!(a.apply_cuts(vec![hole.clone()]));
    assert_eq!(a.query_id, None);
    assert!(a.sample(center, 0.01, 1).is_none());
    a.query_id = Some(2);
    let cut_surface = a.surface.clone();
    // The triangle overlaps the floor's AABB but misses the corner itself.
    let corner = Cut {
        outline: vec![Vec3::new(0.9, 0., 1.2), Vec3::new(1.2, 0., 0.9), Vec3::new(1.2, 0., 1.2)],
        ..hole.clone()
    };
    let above = Cut { min_y: 3., max_y: 4., ..hole.clone() };
    assert!(!a.apply_cuts(vec![corner, hole.clone(), above.clone()]));
    assert!(Arc::ptr_eq(&a.surface, &cut_surface));
    assert_eq!(a.query_id, Some(2));
    assert!(Arc::ptr_eq(a.source(), &floor));
    assert!(a.apply_cuts(vec![above]));
    assert!(Arc::ptr_eq(&a.surface, &floor));
    assert_eq!(a.query_id, None);
    assert!(a.sample(center, 0.01, 1).is_some());
    // Even a surface with no surviving polygons must stale queries that
    // could walk the removed area. Restoring it has the same scope.
    let full = Cut {
        outline: vec![Vec3::ZERO, Vec3::X, Vec3::X + Vec3::Z, Vec3::Z],
        min_y: -1., max_y: 1.,
    };
    let mut changes = HashMap::from([(0, 4), (1, 8)]);
    assert!(a.apply_cuts(vec![full]));
    assert_eq!(a.surface.polygon_count(), 0);
    a.record_carving(&mut changes);
    assert_eq!(changes, HashMap::from([(0, 5), (1, 8)]));
    assert!(a.apply_cuts(vec![]));
    changes.clear();
    a.record_carving(&mut changes);
    assert_eq!(changes, HashMap::from([(0, 1)]));
    Ok(())
}

#[test]
#[ignore = "requires installed Mono UnityEngine AI modules"]
fn original_transformed_navigation_arrays() -> anyhow::Result<()> {
    use crate::{managed::Value as Field, native::{bind, session}};
    use std::{env, fs, path::PathBuf};
    let dir = PathBuf::from(env::var("UNITY_FRAMEWORK_DIR")?);
    let version = env::var("UNITY_FRAMEWORK_VERSION")?;
    let mut vm = Runtime::with_game_config(Default::default());
    for name in ["mscorlib", "netstandard", "UnityEngine.ScriptingModule", "UnityEngine.CoreModule"] {
        let file = dir.join(format!("{name}.dll"));
        if file.is_file() { vm.load_assembly(&fs::read(file)?)?; }
    }
    let ai = vm.load_assembly(&fs::read(dir.join("UnityEngine.AIModule.dll"))?)?;
    let e = session::empty_engine_for_target(&version,[800,600],Some(24));
    bind::install(&mut vm,&e);
    let call = vm.find_method(ai, NAV, "CalculateTriangulation", 0)?;
    let read = |vm: &mut Runtime| -> anyhow::Result<_> {
        let value = vm.invoke(call.clone(), &[])?.unwrap();
        let array = |name| {
            let v = bind::extras::get_field(vm,&value,name)?;
            vm.array_values(&v)
        };
        Ok((array("vertices")?, array("indices")?, array("areas")?))
    };
    assert_eq!(read(&mut vm)?, (vec![],vec![],vec![]));
    let surface = Surface::decode(&Fields(vec![("m_NavMeshTiles".into(),
        Field::Array(vec![crate::navmesh::tests::rectangle(0,0,0)])),
        ("m_NavMeshBuildSettings".into(), Field::Struct(Fields(vec![
            ("agentClimb".into(),Field::Float(0.3))
        ]))) ]))?;
    // Registered data exists independently of the loaded scene set.
    data(&e)?.baked.entries.insert(1, Registered { asset: 1, owner: 0, baked: Baked {
        automatic: Arc::default(), original: None, query_id: None, radius: 0.5, height: 2.,
        surface: Arc::new(surface), heights: Adjustments::default(), agent:0,
        position:Vec3::new(3.,4.,5.), rotation:Quat::IDENTITY,
    }});
    let (vertices, indices, areas) = read(&mut vm)?;
    assert_eq!(vertices.len(),4);
    for (key, n) in [("x",3.),("y",4.),("z",5.)] {
        assert_eq!(bind::extras::get_field(&vm, &vertices[0], key)?, Value::F32(n));
    }
    assert_eq!(indices, [0,1,2,0,2,3].map(Value::I32));
    // The rectangle has area mask 1, i.e. area index 0.
    assert_eq!(areas, [Value::I32(0),Value::I32(0)]);
    // Removing a nonexistent handle must not stale a live agent's route.
    let scene = e.world()?.new_scene("Navigation", "Navigation.unity", 0);
    e.world()?.active_scene = scene;
    let go = bind::core::create_game_object(&e, &mut vm, None, "agent", false)?;
    let tr = e.world()?.transform_of(go)?;
    e.world()?.set_world_position(tr, Vec3::new(3.2, 4., 5.5))?;
    let ty = e.managed_type(&vm, super::AGENT)?;
    let id = bind::core::add_component(&e, &mut vm, go, &ty)?;
    let agent = e.world()?.wrapper(id)?;
    let go_to = vm.find_method(ai, super::AGENT, "SetDestination", 1)?;
    let dest = e.layouts.new_vec3(&mut vm, Vec3::new(3.8, 4., 5.5))?;
    assert_eq!(vm.invoke(go_to, &[agent.clone(), dest])?, Some(Value::I32(1)));
    super::agent_frame(&e, 1. / 60.)?;
    let has = vm.find_method(ai, super::AGENT, "get_hasPath", 0)?;
    assert_eq!(vm.invoke(has, std::slice::from_ref(&agent))?, Some(Value::I32(1)));
    let stale = vm.find_method(ai, super::AGENT, "get_isPathStale", 0)?;
    let remove = vm.find_method(ai, NAV, "RemoveNavMeshDataInternal", 1)?;
    for (handle, expected) in [(2, 0), (1, 1)] {
        vm.invoke(remove.clone(), &[Value::I32(handle)])?;
        assert_eq!(vm.invoke(stale.clone(), std::slice::from_ref(&agent))?, Some(Value::I32(expected)));
    }
    assert_eq!(read(&mut vm)?, (vec![],vec![],vec![]));
    Ok(())
}
