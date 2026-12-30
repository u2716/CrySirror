// SPDX-License-Identifier: MPL-2.0
//! Clustered local lights (ADR 0018). The view frustum is split into
//! `CLUSTER_X × CLUSTER_Y` screen tiles and `CLUSTER_Z` logarithmic depth
//! slices; each light's range sphere is assigned conservatively on the CPU
//! and the forward shader walks only its cluster's list.
use crysirror_scene::components::{LightShape, SpotProjection};
use crysirror_scene::view::PbrLight;
use glam::{Mat4, Vec3};

pub const CLUSTER_X: u32 = 16;
pub const CLUSTER_Y: u32 = 9;
pub const CLUSTER_Z: u32 = 24;
pub const CLUSTERS: usize = (CLUSTER_X * CLUSTER_Y * CLUSTER_Z) as usize;
/// Lights uploaded per frame; the nearest are kept when exceeded.
pub const MAX_LIGHTS: usize = 4096;
/// Lights shaded per cluster; extra lights are dropped and counted.
pub const MAX_PER_CLUSTER: usize = 256;

pub const KIND_POINT: f32 = 0.;
pub const KIND_SPOT: f32 = 1.;
pub const KIND_RECT: f32 = 2.;
pub const KIND_DIRECTIONAL: f32 = 3.;
pub const KIND_AMBIENT: f32 = 4.;

#[repr(C)]
#[derive(Clone, Copy, Debug, bytemuck::Pod, bytemuck::Zeroable)]
pub struct GpuLight {
    /// xyz world position, w range.
    pub position_range: [f32; 4],
    /// xyz emission axis, w kind.
    pub direction_kind: [f32; 4],
    /// rgb color × candela, w shadow slot (-1 none).
    pub intensity: [f32; 4],
    /// x cos(outer), y 1/(cos(inner) − cos(outer)), z falloff exponent
    /// (0 = inverse square).
    pub cone: [f32; 4],
    /// Rect half-extent axes.
    pub right: [f32; 3],
    pub object_mask: u32,
    pub up: [f32; 3],
    pub rendering_mask: u32,
    /// Visibility loss on occlusion. Keep both WGSL storage layouts aligned.
    pub shadow_strength: f32,
    pub radius_sq: f32,
    /// Low two bits select the projector. Bits 2..5 disable diffuse,
    /// disable specular, hard-clip range and select a box distance field.
    /// Bits 6..9 select a baked visibility channel and shadow mixing mode.
    /// Bit 10 enables screen-space contact shadows on a point or spot light.
    /// Bits 16..31 hold the optional direct GGX alpha floor as UNORM16.
    pub projection: u32,
    pub shadow_bias: f32,
}

/// Frustum parameters of the camera the clusters are built for.
#[derive(Clone, Copy, Debug)]
pub struct ClusterView {
    pub view: Mat4,
    pub fov_y_radians: f32,
    /// Orthographic extents `[left, right, top, bottom]` (no perspective divide).
    pub orthographic: Option<[f32; 4]>,
    pub aspect: f32,
    pub near: f32,
    pub far: f32,
}

#[derive(Default, Debug, Clone, Copy, PartialEq, Eq)]
pub struct ClusterStats {
    pub submitted: usize,
    pub uploaded: usize,
    pub visible: usize,
    pub assignments: usize,
    /// Light/cluster pairs dropped by [`MAX_PER_CLUSTER`].
    pub overflow: usize,
}

pub struct ClusterData {
    pub lights: Vec<GpuLight>,
    /// Input light index of each uploaded light.
    pub order: Vec<usize>,
    /// Per cluster: (offset, count) into `indices`.
    pub grid: Vec<[u32; 2]>,
    pub indices: Vec<u32>,
    pub stats: ClusterStats,
}

// Shared four-bit selector for the main light and clustered lights.
// Zero means no mask, 1..=4 mean RGBA. Bit 3 selects dynamic-only casters.
pub(crate) fn shadowmask_flags(channel: Option<u8>, non_lightmapped_only: bool) -> u32 {
    match channel {
        Some(c @ 0..=3) => (u32::from(c) + 1) | (u32::from(non_lightmapped_only) << 3),
        _ => 0,
    }
}

pub fn gpu_light(l: &PbrLight, shadow_slot: i32) -> GpuLight {
    let (kind, cone) = match l.shape {
        LightShape::Point => (KIND_POINT, [-2., 0., 0., 0.]),
        LightShape::Spot { inner_degrees, outer_degrees } => {
            let co = outer_degrees.to_radians().cos();
            let ci = inner_degrees.to_radians().cos();
            (KIND_SPOT, [co, 1. / (ci - co).max(1e-4), 0., 0.])
        }
        LightShape::Rect { .. } => (KIND_RECT, [u8::from(l.area_luminance) as f32, 0., 0., 0.]),
        LightShape::Directional => (KIND_DIRECTIONAL, [0.; 4]),
        LightShape::Ambient => (KIND_AMBIENT, [0.; 4]),
    };
    let mut cone = cone;
    cone[2] = match l.falloff {
        crysirror_scene::components::Falloff::InverseSquare => 0.,
        crysirror_scene::components::Falloff::Exponent { exponent } => exponent,
        // Negative: linear in distance, exponent = −z − 1.
        crysirror_scene::components::Falloff::Linear { exponent } => -1. - exponent.max(0.),
        // Distinct from the validated Linear exponent range 0..64.
        crysirror_scene::components::Falloff::LinearRamp256 => -100.,
    };
    let v4 = |v: [f32; 3], w: f32| [v[0], v[1], v[2], w];
    GpuLight {
        position_range: v4(l.position, l.range),
        direction_kind: v4(l.direction, kind),
        intensity: v4(l.intensity, shadow_slot as f32),
        cone,
        right: l.right,
        object_mask: l.response.receiver_object_mask.unwrap_or(l.light_layers[0]),
        up: l.up,
        rendering_mask: l.light_layers[1],
        shadow_strength: l.shadow_strength,
        radius_sq: l.attenuation_radius * l.attenuation_radius,
        projection: match l.projection {
            SpotProjection::Cone => 0,
            SpotProjection::Pyramid { .. } => 1,
            SpotProjection::Box { .. } => 2,
        } | (u32::from(!l.response.diffuse) << 2)
          | (u32::from(!l.response.specular) << 3)
          | (u32::from(!l.response.smooth_range) << 4)
          | (u32::from(l.response.box_range) << 5)
          | (shadowmask_flags(l.response.shadowmask_channel, l.response.shadowmask_non_lightmapped_only) << 6)
          | (u32::from(l.response.contact_shadows && l.shape.supports_contact_shadows()) << 10)
          | (((l.response.direct_min_roughness.unwrap_or(0.) * 65535.).round() as u32) << 16),
        shadow_bias: shadow_bias(l, shadow_slot),
    }
}

/// Depth slice of a positive view depth (shared with the shader).
pub fn slice_of(depth: f32, near: f32, far: f32) -> u32 {
    let t = (depth.max(near) / near).ln() / (far / near).ln();
    ((t * CLUSTER_Z as f32).floor().max(0.) as u32).min(CLUSTER_Z - 1)
}

pub fn build(lights: &[PbrLight], cv: &ClusterView, shadow_slot: impl Fn(usize) -> i32) -> ClusterData {
    let mut stats = ClusterStats { submitted: lights.len(), ..Default::default() };
    let eye = cv.view.inverse().transform_point3(Vec3::ZERO);
    let mut order: Vec<usize> = (0..lights.len()).collect();
    if order.len() > MAX_LIGHTS {
        let dist = |i: usize| (Vec3::from_array(lights[i].position) - eye).length() - lights[i].range;
        order.sort_by(|a, b| dist(*a).total_cmp(&dist(*b)));
        order.truncate(MAX_LIGHTS);
    }
    stats.uploaded = order.len();
    let gpu: Vec<GpuLight> = order.iter().map(|i| gpu_light(&lights[*i], shadow_slot(*i))).collect();
    let mut lists: Vec<Vec<u32>> = vec![Vec::new(); CLUSTERS];
    let sy = 1. / (cv.fov_y_radians * 0.5).tan();
    let sx = sy / cv.aspect;
    for (gi, &li) in order.iter().enumerate() {
        let l = &lights[li];
        let c = cv.view.transform_point3(Vec3::from_array(l.position));
        let r = l.response.bounding_radius(l.shape, l.projection, l.range);
        let depth = -c.z;
        if depth + r < cv.near || depth - r > cv.far {
            continue;
        }
        let z0 = (depth - r).max(cv.near);
        let z1 = (depth + r).min(cv.far);
        // Conservative NDC bounds: for fixed x, x/d is monotonic in d.
        let (mut x0, mut x1, mut y0, mut y1) = (f32::MAX, f32::MIN, f32::MAX, f32::MIN);
        for d in [z0, z1] {
            for x in [c.x - r, c.x + r] {
                let v = match cv.orthographic {
                    Some([l, rr, _, _]) => (2. * x - (rr + l)) / (rr - l),
                    None => x * sx / d,
                };
                x0 = x0.min(v);
                x1 = x1.max(v);
            }
            for y in [c.y - r, c.y + r] {
                let v = match cv.orthographic {
                    Some([_, _, t, b]) => (2. * y - (t + b)) / (t - b),
                    None => y * sy / d,
                };
                y0 = y0.min(v);
                y1 = y1.max(v);
            }
        }
        if x1 < -1. || x0 > 1. || y1 < -1. || y0 > 1. {
            continue;
        }
        stats.visible += 1;
        let tile = |v: f32, n: u32| (((v * 0.5 + 0.5) * n as f32).floor().max(0.) as u32).min(n - 1);
        // Screen y grows downward: NDC +1 is tile row 0.
        let (tx0, tx1) = (tile(x0, CLUSTER_X), tile(x1, CLUSTER_X));
        let (ty0, ty1) = (tile(-y1, CLUSTER_Y), tile(-y0, CLUSTER_Y));
        let (s0, s1) = (slice_of(z0, cv.near, cv.far), slice_of(z1, cv.near, cv.far));
        for z in s0..=s1 {
            for y in ty0..=ty1 {
                for x in tx0..=tx1 {
                    let list = &mut lists[cluster_index(x, y, z)];
                    if list.len() < MAX_PER_CLUSTER {
                        list.push(gi as u32);
                        stats.assignments += 1;
                    } else {
                        stats.overflow += 1;
                    }
                }
            }
        }
    }
    let mut grid = Vec::with_capacity(CLUSTERS);
    let mut indices = Vec::with_capacity(stats.assignments);
    for list in &lists {
        grid.push([indices.len() as u32, list.len() as u32]);
        indices.extend_from_slice(list);
    }
    ClusterData { lights: gpu, order, grid, indices, stats }
}

pub fn cluster_index(x: u32, y: u32, z: u32) -> usize {
    ((z * CLUSTER_Y + y) * CLUSTER_X + x) as usize
}

/// GPU buffers for the cluster data, grown on demand.
pub struct LightBuffers {
    pub lights: wgpu::Buffer,
    pub grid: wgpu::Buffer,
    pub indices: wgpu::Buffer,
    normal_payload: Option<(u64,usize)>,
    pub stats: ClusterStats,
}

fn storage(d: &wgpu::Device, label: &str, size: u64) -> wgpu::Buffer {
    d.create_buffer(&wgpu::BufferDescriptor {
        label: Some(label),
        size: size.max(16),
        usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    })
}

impl LightBuffers {
    pub fn new(d: &wgpu::Device) -> Self {
        Self {
            lights: storage(d, "lights", std::mem::size_of::<GpuLight>() as u64 * 64),
            grid: storage(d, "light grid", 8 * CLUSTERS as u64),
            indices: storage(d, "light indices", 4 * 4096),
            normal_payload: None,
            stats: ClusterStats::default(),
        }
    }
    pub fn upload(&mut self, d: &wgpu::Device, q: &wgpu::Queue, data: &ClusterData) {
        self.upload_with_normals(d,q,data,&[],0,&[]);
    }
    /// Normal projection reuses the tail of the index SSBO. Downlevel PBR
    /// already consumes the four guaranteed fragment-storage bindings.
    /// The last word is zero if inactive, otherwise its payload's word offset.
    pub fn upload_with_normals(&mut self, d: &wgpu::Device, q: &wgpu::Queue, data: &ClusterData, normals:&[u32], revision:u64, diffuse_probes: &[u32]) {
        let lb: &[u8] = bytemuck::cast_slice(&data.lights);
        if lb.len() as u64 > self.lights.size() {
            self.lights = storage(d, "lights", (lb.len() as u64).next_power_of_two());
        }
        let ib: &[u8] = bytemuck::cast_slice(&data.indices);
        let base=if normals.is_empty() {0} else {data.indices.len().max(1)};
        let probe_base = data.indices.len().max(base + normals.len());
        // The last two words point to the local diffuse coefficients and
        // projected normals respectively. Keep the penultimate word reserved
        // even when no object has a local probe.
        let needed = (probe_base + diffuse_probes.len() + 2) as u64 * 4;
        if needed > self.indices.size() {
            self.indices = storage(d, "light indices / surface prints", needed.next_power_of_two());
            self.normal_payload=None;
        }
        if self.normal_payload!=Some((revision,base)) {
            if !normals.is_empty() {q.write_buffer(&self.indices,base as u64*4,bytemuck::cast_slice(normals));}
            q.write_buffer(&self.indices,self.indices.size()-4,bytemuck::bytes_of(&(base as u32)));
            self.normal_payload=Some((revision,base));
        }
        if !diffuse_probes.is_empty() {
            q.write_buffer(&self.indices, probe_base as u64 * 4, bytemuck::cast_slice(diffuse_probes));
            q.write_buffer(&self.indices, self.indices.size()-8, bytemuck::bytes_of(&(probe_base as u32)));
        }
        if !lb.is_empty() {
            q.write_buffer(&self.lights, 0, lb);
        }
        if !ib.is_empty() {
            q.write_buffer(&self.indices, 0, ib);
        }
        q.write_buffer(&self.grid, 0, bytemuck::cast_slice(&data.grid));
        self.stats = data.stats;
    }
}

/// Local-light shadow atlas: square tiles, a spot or area light uses one and a
/// point light six (cube faces +X, −X, +Y, −Y, +Z, −Z in that order).
pub const SHADOW_ATLAS: u32 = 4096;
/// Only the shared layout adds a right half for virtual shadow pages (vsm.rs).
pub const SHADOW_ATLAS_WIDTH: u32 = 2 * SHADOW_ATLAS;
pub const SHADOW_TILE: u32 = 512;
pub const SHADOW_TILES_PER_ROW: u32 = SHADOW_ATLAS / SHADOW_TILE;
pub const MAX_SHADOW_TILES: usize = (SHADOW_TILES_PER_ROW * SHADOW_TILES_PER_ROW) as usize;

#[derive(Clone, Debug)]
pub struct ShadowTile {
    pub view_proj: Mat4,
    pub light: usize,
    pub position: Vec3,
    pub range: f32,
}
#[derive(Clone, Debug, Default)]
pub struct ShadowAlloc {
    /// First tile per input light, -1 when it has no shadow this frame.
    pub slots: Vec<i32>,
    pub tiles: Vec<ShadowTile>,
    /// Shadow-casting lights requested / granted (budget is visible, not silent).
    pub requested: usize,
    pub granted: usize,
}

pub const CUBE_FACES: [(Vec3, Vec3); 6] = [
    (Vec3::X, Vec3::NEG_Y),
    (Vec3::NEG_X, Vec3::NEG_Y),
    (Vec3::Y, Vec3::Z),
    (Vec3::NEG_Y, Vec3::NEG_Z),
    (Vec3::Z, Vec3::NEG_Y),
    (Vec3::NEG_Z, Vec3::NEG_Y),
];

/// Authored local shadow views. Expand the shorter FOV to cover the
/// normal offset and the actual 3x3 PCF kernel at this atlas resolution.
/// HDRP HDShadowUtils.ExtractSpotLightProjectionMatrix, CalcGuardAnglePerspective.
fn shadow_projection(l: &PbrLight) -> Option<Mat4> {
    let s = l.shadow_frustum?;
    if let SpotProjection::Box { size: [x, y] } = l.projection {
        return (l.range > s.near).then(|| {
            Mat4::orthographic_rh(-x * 0.5, x * 0.5, -y * 0.5, y * 0.5, s.near, l.range)
        });
    }
    let (degrees, aspect, far) = match l.shape {
        LightShape::Rect { size: [x, y] } => (s.cone_degrees?, x / y, s.near + l.range),
        LightShape::Spot { outer_degrees, .. } => {
            let full = outer_degrees * 2.;
            let aspect = match l.projection {
                SpotProjection::Pyramid { aspect } => aspect,
                _ => 1.,
            };
            (s.cone_degrees.unwrap_or(full).min(full), aspect, s.near + l.range)
        }
        LightShape::Point => (90., 1., l.range),
        _ => return None,
    };
    if !(far > s.near && aspect > 0. && aspect.is_finite() && degrees > 0.) {
        return None;
    }
    let half = 0.5 * degrees.to_radians();
    let res = SHADOW_TILE as f32;
    let pad = (s.normal_bias * 2. * half.cos() * std::f32::consts::SQRT_2 / res).atan();
    let filtered = ((half + pad).tan() * (1. + 3. / res)).atan();
    let max_half = if matches!(l.shape, LightShape::Point) { 84.5 } else { 89.999 };
    let tangent = (2. * filtered - half).min(f32::to_radians(max_half)).tan();
    let half_y = tangent / aspect.min(1.);
    let proj = Mat4::perspective_rh(2. * half_y.atan(), aspect, s.near, far);
    (proj.is_finite() && proj.x_axis.x > 0. && proj.y_axis.y > 0.).then_some(proj)
}

fn shadow_bias(l: &PbrLight, slot: i32) -> f32 {
    let Some(s) = l.shadow_frustum.filter(|_| slot >= 0) else { return -1. };
    // Area depth sampling doesn't displace receivers along the normal.
    if matches!(l.shape, LightShape::Rect { .. }) {
        return 0.;
    }
    shadow_projection(l).map_or(-1., |proj| {
        2. * std::f32::consts::SQRT_2 * s.normal_bias / (SHADOW_TILE as f32 * proj.x_axis.x)
    })
}

/// Grant atlas tiles to shadow-casting local lights, nearest first.
pub fn allocate_shadows(lights: &[PbrLight], eye: Vec3) -> ShadowAlloc {
    let mut out = ShadowAlloc { slots: vec![-1; lights.len()], ..Default::default() };
    let mut order: Vec<usize> = (0..lights.len())
        .filter(|&i| {
            let l = &lights[i];
            l.shadows && (matches!(l.shape, LightShape::Point | LightShape::Spot { .. })
                || (l.area_luminance && matches!(l.shape, LightShape::Rect { .. })))
        })
        .collect();
    out.requested = order.len();
    let dist = |i: usize| ((Vec3::from_array(lights[i].position) - eye).length() - lights[i].range).max(0.);
    order.sort_by(|a, b| dist(*a).total_cmp(&dist(*b)));
    for i in order {
        let l = &lights[i];
        let pos = Vec3::from_array(l.position);
        if l.shadow_frustum.is_some() {
            let Some(proj) = shadow_projection(l) else { continue };
            let point = matches!(l.shape, LightShape::Point);
            let dir = Vec3::from_array(l.direction).normalize_or_zero();
            let up = Vec3::from_array(l.up).normalize_or_zero();
            let single = [(dir, up)];
            let views: &[_] = if point {
                &CUBE_FACES
            } else if dir.cross(up).length_squared() > 1e-8 {
                &single
            } else {
                continue;
            };
            if out.tiles.len() + views.len() > MAX_SHADOW_TILES { continue; }
            out.slots[i] = out.tiles.len() as i32;
            for &(direction, up) in views {
                out.tiles.push(ShadowTile {
                    view_proj: proj * Mat4::look_to_rh(pos, direction, up),
                    light: i,
                    position: pos,
                    range: l.response.bounding_radius(l.shape, l.projection, l.range),
                });
            }
            out.granted += 1;
            continue;
        }
        // A single projection for the emitting face. Move the eye behind the
        // rectangle so the near plane contains all four corners, and clip
        // casters behind the emitter. Keep culling centred on the actual light.
        if let LightShape::Rect { size } = l.shape {
            if out.tiles.len() == MAX_SHADOW_TILES { continue; }
            let dir = Vec3::from_array(l.direction).normalize_or_zero();
            let up = Vec3::from_array(l.up).normalize_or_zero();
            if dir.cross(up).length_squared() < 1e-8 { continue; }
            let fov = 120f32.to_radians();
            let back = 0.5 * size[0].max(size[1]) / (fov * 0.5).tan();
            let far = back + l.range;
            if !(back > 0. && far > back) { continue; }
            let proj = Mat4::perspective_rh(fov, 1., back, far);
            let view = Mat4::look_to_rh(pos - dir * back, dir, up);
            out.slots[i] = out.tiles.len() as i32;
            out.tiles.push(ShadowTile { view_proj: proj * view, light: i, position: pos, range: l.range });
            out.granted += 1;
            continue;
        }
        let near = (l.range * 0.005).max(0.01);
        if l.projection != SpotProjection::Cone {
            if out.tiles.len() == MAX_SHADOW_TILES || near >= l.range { continue; }
            let dir = Vec3::from_array(l.direction);
            let up = Vec3::from_array(l.up);
            let half_x = Vec3::from_array(l.right).length();
            let half_y = up.length();
            if half_x <= 0. || half_y <= 0. || dir.cross(up).length_squared() < 1e-12 { continue; }
            let proj = if matches!(l.projection, SpotProjection::Box { .. }) {
                Mat4::orthographic_rh(-half_x, half_x, -half_y, half_y, near, l.range)
            } else {
                Mat4::perspective_rh(2. * half_y.atan(), half_x / half_y, near, l.range)
            };
            out.slots[i] = out.tiles.len() as i32;
            out.tiles.push(ShadowTile {
                view_proj: proj * Mat4::look_to_rh(pos, dir, up.normalize()),
                light: i,
                position: pos,
                range: l.projection.bounding_radius(l.range),
            });
            out.granted += 1;
            continue;
        }
        let (faces, fov) = match l.shape {
            LightShape::Spot { outer_degrees, .. } => {
                let dir = Vec3::from_array(l.direction);
                let up = if dir.y.abs() > 0.99 { Vec3::Z } else { Vec3::Y };
                (vec![(dir, up)], (2. * outer_degrees + 4.).min(178.).to_radians())
            }
            _ => (CUBE_FACES.to_vec(), std::f32::consts::FRAC_PI_2),
        };
        if out.tiles.len() + faces.len() > MAX_SHADOW_TILES {
            continue;
        }
        out.slots[i] = out.tiles.len() as i32;
        let proj = Mat4::perspective_rh(fov, 1., near, l.range);
        for (dir, up) in faces {
            out.tiles.push(ShadowTile {
                view_proj: proj * Mat4::look_at_rh(pos, pos + dir, up),
                light: i,
                position: pos,
                range: l.range,
            });
        }
        out.granted += 1;
    }
    out
}

/// Pixel rectangle of an atlas tile (x, y, size).
pub fn tile_rect(tile: usize) -> (u32, u32, u32) {
    let t = tile as u32;
    ((t % SHADOW_TILES_PER_ROW) * SHADOW_TILE, (t / SHADOW_TILES_PER_ROW) * SHADOW_TILE, SHADOW_TILE)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn light(p: [f32; 3], range: f32) -> PbrLight {
        PbrLight {
            shadow_strength: 1.,
            shadow_rendering_mask: None,
            shadow_frustum: None,
            response: Default::default(),
            projection: Default::default(),
            attenuation_radius: 0.,
            light_layers: [u32::MAX; 2],
            area_luminance: false,
            key: 0,
            position: p,
            direction: [0., -1., 0.],
            right: [0.; 3],
            up: [0.; 3],
            intensity: [1.; 3],
            range,
            shape: LightShape::Point,
            falloff: Default::default(),
            shadows: false,
            source_radius: 0.,
        }
    }
    #[test]
    fn projector_volume_matches_the_shadow_aperture_and_packed_stride() {
        assert_eq!(std::mem::size_of::<GpuLight>(), 112);
        let mut l = light([0., 0., 0.], 10.);
        l.shape = LightShape::Spot { inner_degrees: 0., outer_degrees: 45. };
        l.shadows = true;
        l.direction = [0., 0., -1.];
        for (projection, gpu_kind, x, y, depth_scale) in [
            (SpotProjection::Box { size: [8., 2.] }, 2, 4., 1., 1.),
            (SpotProjection::Pyramid { aspect: 2. }, 1, 2., 1., 3.),
            (SpotProjection::Pyramid { aspect: 0.25 }, 1, 1., 4., 3.),
        ] {
            l.projection = projection;
            let half = projection.half_extents(45.);
            assert!((half[0] - x).abs() < 1e-5 && (half[1] - y).abs() < 1e-5);
            l.right = [0., half[0], 0.];
            l.up = [-half[1], 0., 0.];
            let a = allocate_shadows(std::slice::from_ref(&l), Vec3::ZERO);
            assert_eq!(a.slots, [0]);
            let m = a.tiles[0].view_proj;
            let corner = m.project_point3(Vec3::new(-y * depth_scale, x * depth_scale, -3.));
            assert!((corner.x - 1.).abs() < 1e-5 && (corner.y - 1.).abs() < 1e-5);
            assert!((0. ..1.).contains(&corner.z));
            assert_eq!(gpu_light(&l, 0).projection, gpu_kind);
        }
        l.projection = SpotProjection::Cone;
        l.attenuation_radius = 2.;
        assert_eq!(gpu_light(&l, 0).radius_sq, 4.);
    }

    #[test]
    fn contact_shadows_only_toggle_bit_ten_on_point_and_spot_lights() {
        let mut l = light([0.; 3], 10.);
        l.response.contact_shadows = true;
        assert_eq!(gpu_light(&l, -1).projection, 1024);
        for shape in [LightShape::Rect { size: [1., 2.] }, LightShape::Directional, LightShape::Ambient] {
            l.shape = shape;
            assert_eq!(gpu_light(&l, -1).projection, 0);
        }
        l.shape = LightShape::Spot { inner_degrees: 10., outer_degrees: 30. };
        l.projection = SpotProjection::Pyramid { aspect: 2. };
        l.response.diffuse = false;
        l.response.smooth_range = false;
        l.response.direct_min_roughness = Some(0.5);
        for dynamic_only in [false, true] {
            l.response.shadowmask_non_lightmapped_only = dynamic_only;
            for channel in [None, Some(0), Some(1), Some(2), Some(3)] {
                l.response.shadowmask_channel = channel;
                let selector = shadowmask_flags(channel, dynamic_only);
                for slot in [-1, 2] {
                    l.response.contact_shadows = false;
                    let mut expected = gpu_light(&l, slot);
                    assert_eq!(expected.projection, (32768 << 16) | (selector << 6) | 1 | 4 | 16);
                    expected.projection |= 1024;
                    l.response.contact_shadows = true;
                    let actual = gpu_light(&l, slot);
                    assert_eq!((actual.projection >> 6) & 15, selector);
                    assert_eq!(actual.projection >> 16, 32768);
                    assert_eq!(bytemuck::bytes_of(&actual), bytemuck::bytes_of(&expected));
                    assert_eq!(std::mem::size_of_val(&actual), 112);
                }
            }
        }
    }

    #[test]
    fn shadowmask_selector_keeps_projector_roughness_and_rt_slots_independent() {
        let mut l = light([0.; 3], 10.);
        l.shape = LightShape::Spot { inner_degrees: 10., outer_degrees: 30. };
        l.projection = SpotProjection::Pyramid { aspect: 2. };
        l.response.diffuse = false;
        l.response.direct_min_roughness = Some(0.375);
        let plain = gpu_light(&l, 2);
        assert_eq!(plain.projection & 0xffff, 5);
        for mode in [false, true] {
            l.response.shadowmask_non_lightmapped_only = mode;
            for channel in [None, Some(0), Some(1), Some(2), Some(3), Some(4)] {
                l.response.shadowmask_channel = channel;
                let packed = gpu_light(&l, 2);
                let selector = channel.filter(|&c| c < 4)
                    .map_or(0, |c| u32::from(c) + 1 + if mode { 8 } else { 0 });
                assert_eq!(packed.projection, plain.projection | (selector << 6));
                assert_eq!(packed.intensity[3], 2.);
                assert_eq!(packed.cone, plain.cone);
                assert_eq!(std::mem::size_of_val(&packed), 112);
            }
        }
    }

    #[test]
    fn punctual_roughness_preserves_projector_flags_and_gpu_stride() {
        let mut l = light([0.; 3], 10.);
        l.shape = LightShape::Spot { inner_degrees: 10., outer_degrees: 30. };
        l.projection = SpotProjection::Pyramid { aspect: 2. };
        l.response.diffuse = false;
        l.response.smooth_range = false;
        l.attenuation_radius = 1.;
        assert_eq!(gpu_light(&l, -1).projection, 1 | 4 | 16);
        l.light_layers = [8, 4];
        assert_eq!(gpu_light(&l, -1).object_mask, 8);
        l.response.receiver_object_mask = Some(u32::MAX);
        assert_eq!(gpu_light(&l, -1).object_mask, u32::MAX);
        assert_eq!(gpu_light(&l, -1).rendering_mask, 4);
        assert_eq!(l.light_layers, [8, 4]);
        for alpha in [0., 0.08653045, 1.] {
            l.response.direct_min_roughness = Some(alpha);
            let packed = gpu_light(&l, -1);
            assert_eq!(std::mem::size_of_val(&packed), 112);
            assert_eq!(packed.projection & 0xffff, 1 | 4 | 16);
            assert!(((packed.projection >> 16) as f32 / 65535. - alpha).abs() <= 0.5 / 65535.);
        }
    }

    #[test]
    fn authored_area_frustum_uses_short_axis_near_plane_and_emitter_origin() {
        use crysirror_scene::components::ShadowFrustum;
        let mut l = light([0., 2., -3.], 10.);
        l.shadows = true;
        l.area_luminance = true;
        l.up = Vec3::Z.to_array();
        l.shadow_frustum = Some(ShadowFrustum { near: 0.3, normal_bias: 0., cone_degrees: Some(90.) });
        for size in [[8., 2.], [2., 8.]] {
            l.shape = LightShape::Rect { size };
            let a = allocate_shadows(std::slice::from_ref(&l), Vec3::ZERO);
            let t = &a.tiles[0];
            let ndc = |d: f32, x, y| t.view_proj.project_point3(t.position + Vec3::new(x, -d, y));
            assert!(ndc(0.29, 0., 0.).z < 0. && ndc(0.31, 0., 0.).z > 0.);
            assert!(ndc(10.29, 0., 0.).z < 1. && ndc(10.31, 0., 0.).z > 1.);
            let p = ndc(2., size[0], size[1]);
            assert!((p.x.abs() - p.y.abs()).abs() < 1e-5 && (0.98..1.).contains(&p.y.abs()));
            assert_eq!(gpu_light(&l, 0).shadow_bias, 0.);
        }
    }

    #[test]
    fn authored_cone_is_independent_of_emission_and_clips_atlas_samples() {
        use crysirror_scene::components::ShadowFrustum;
        let mut l = light([0.; 3], 12.);
        l.shadows = true;
        l.up = Vec3::Z.to_array();
        l.shape = LightShape::Spot { inner_degrees: 20., outer_degrees: 45. };
        let emission = gpu_light(&l, 0).cone;
        l.shadow_frustum = Some(ShadowFrustum { near: 0.5, normal_bias: 0.75, cone_degrees: Some(35.) });
        let narrow = shadow_projection(&l).unwrap();
        assert!(narrow.project_point3(Vec3::new(0.5, 0., -1.)).x > 1.);
        let gpu = gpu_light(&l, 0);
        assert_eq!(gpu.cone, emission);
        assert!((gpu.shadow_bias * narrow.x_axis.x * 512. - 1.5 * std::f32::consts::SQRT_2).abs() < 1e-5);
        l.shadow_frustum.as_mut().unwrap().cone_degrees = Some(130.);
        let wide = shadow_projection(&l).unwrap();
        assert!((0.97..1.).contains(&wide.x_axis.x));
        l.shape = LightShape::Point;
        assert_eq!(allocate_shadows(std::slice::from_ref(&l), Vec3::ZERO).tiles.len(), 6);
        l.shadow_frustum.as_mut().unwrap().near = l.range;
        assert!(allocate_shadows(&[l], Vec3::ZERO).tiles.is_empty());
    }

    #[test]
    fn area_shadow_covers_emitter_and_clips_rear_casters() {
        let mut l = light([0., 2., -3.], 10.);
        l.shape = LightShape::Rect { size: [8., 2.] };
        l.up = [0., 0., 1.];
        l.right = [4., 0., 0.];
        l.shadows = true;
        assert!(allocate_shadows(&[l.clone()], Vec3::ZERO).tiles.is_empty());
        l.area_luminance = true;
        let a = allocate_shadows(&[l], Vec3::ZERO);
        assert_eq!((a.requested, a.granted, a.tiles.len()), (1, 1, 1));
        assert_eq!(a.slots, [0]);
        let t = &a.tiles[0];
        let project = |offset| t.view_proj.project_point3(t.position + offset);
        for x in [-4., 4.] {
            for z in [-1., 1.] {
                let p = project(Vec3::new(x, -0.01, z));
                assert!(p.x.abs() < 1. && p.y.abs() < 1. && (0. ..1.).contains(&p.z));
            }
        }
        assert!(project(Vec3::Y).z < 0.);
        assert!(project(-11. * Vec3::Y).z > 1.);
    }

    fn view() -> ClusterView {
        ClusterView {
            view: Mat4::look_at_rh(Vec3::ZERO, -Vec3::Z, Vec3::Y),
            fov_y_radians: 60f32.to_radians(),
            orthographic: None,
            aspect: 16. / 9.,
            near: 0.1,
            far: 100.,
        }
    }
    #[test]
    fn lights_land_in_their_clusters_and_culled_ones_do_not() {
        let cv = view();
        // Centered small light 10 m ahead, a light behind the camera, one far left.
        let data = build(&[light([0., 0., -10.], 1.), light([0., 0., 20.], 2.), light([-500., 0., -10.], 1.)], &cv, |_| -1);
        assert_eq!(data.stats.visible, 1);
        let z = slice_of(10., cv.near, cv.far);
        let center = data.grid[cluster_index(CLUSTER_X / 2, CLUSTER_Y / 2, z)];
        assert_eq!(center[1], 1);
        assert_eq!(data.indices[center[0] as usize], 0);
        // Corner tile at the same depth does not see it.
        assert_eq!(data.grid[cluster_index(0, 0, z)][1], 0);
        // Slices far from the light's depth range do not see it either.
        assert_eq!(data.grid[cluster_index(CLUSTER_X / 2, CLUSTER_Y / 2, 0)][1], 0);
    }
    #[test]
    fn shadow_budget_prefers_near_lights_and_point_lights_take_six_tiles() {
        let mut ls: Vec<PbrLight> = (0..20).map(|i| PbrLight { shadows: true, ..light([0., 0., -(i as f32) * 10.], 2.) }).collect();
        ls[0].shape = LightShape::Spot { inner_degrees: 10., outer_degrees: 30. };
        ls[1].shadows = false;
        let a = allocate_shadows(&ls, Vec3::ZERO);
        assert_eq!(a.requested, 19);
        // 1 spot tile + 10 point lights × 6 = 61 ≤ 64; the 11th point light does not fit.
        assert_eq!((a.granted, a.tiles.len()), (11, 61));
        assert_eq!(a.slots[0], 0);
        assert_eq!(a.slots[1], -1);
        assert_eq!(a.slots[2], 1);
        assert!(a.slots[19] == -1 && a.slots[11] == 55);
        // Every cube face sees the point straight along its axis at the far plane.
        for (k, (dir, _)) in CUBE_FACES.iter().enumerate() {
            let t = &a.tiles[(a.slots[2] as usize) + k];
            let c = t.view_proj * (t.position + *dir * 1.).extend(1.);
            assert!((c.x / c.w).abs() < 1e-4 && (c.y / c.w).abs() < 1e-4 && (0. ..1.).contains(&(c.z / c.w)), "face {k}");
        }
        assert_eq!(tile_rect(9), (512, 512, 512));
    }
    #[test]
    fn upper_light_maps_to_top_rows_and_budget_is_counted() {
        let cv = view();
        let data = build(&[light([0., 4., -10.], 0.5)], &cv, |_| -1);
        let z = slice_of(10., cv.near, cv.far);
        let rows: Vec<u32> = (0..CLUSTER_Y).filter(|y| data.grid[cluster_index(CLUSTER_X / 2, *y, z)][1] > 0).collect();
        assert!(!rows.is_empty() && rows.iter().all(|y| *y < CLUSTER_Y / 2), "{rows:?}");
        let many: Vec<_> = (0..300).map(|_| light([0., 0., -10.], 1.)).collect();
        let data = build(&many, &cv, |_| -1);
        assert!(data.stats.overflow > 0);
        assert!(data.grid.iter().all(|g| g[1] as usize <= MAX_PER_CLUSTER));
    }
}
