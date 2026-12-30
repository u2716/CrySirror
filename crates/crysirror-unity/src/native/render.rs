// SPDX-License-Identifier: MPL-2.0
//! Presentation of the engine state: camera clears and the UI canvases as
//! ordered ProjectedMesh layers. Canvas renderers are drawn in hierarchy
//! order per sorting group (root canvases and nested canvases that override
//! sorting), with CanvasGroup alpha, RectMask2D clip rects and stencil
//! `Mask` regions applied on the CPU, then the last IMGUI Repaint on top.
//! Textures are referenced by instance id;
//! the player uploads changed pixels before submitting the batch.
pub(crate) mod alpha_pages;
mod canvas_geometry;
pub(crate) mod canvas_pass;
mod sprites;
pub(crate) use sprites::rgba_color;
pub(crate) mod static_world;
pub(crate) mod skybox;

use super::{
    Engine, R,
    bind::{
        camera, material, props,
        ui::{CLASS_CANVAS, CLASS_CANVAS_GROUP, CLASS_CANVAS_RENDERER, component},
    },
    world::{Kind, World},
};
use crysirror_dotnet::clr::Runtime;
use crysirror_scene::projected_mesh::{Part, Vertex};
use glam::{Vec2, Vec3, Vec4};

/// One textured part; `texture` is an instance id (None draws white).
#[derive(Clone)]
pub(crate) struct DrawPart {
    pub texture: Option<i32>,
    /// Texture instances for program samplers after the primary image.
    pub auxiliary: Vec<i32>,
    pub part: Part,
    /// Diagnostic label (GameObject path) when draw reports are enabled.
    pub label: Option<String>,
}

/// `CRYSIRROR_UNITY_DRAW_REPORT=<file>`: each presented frame's parts.
pub(crate) fn draw_report() -> Option<&'static std::path::Path> {
    static PATH: std::sync::OnceLock<Option<std::path::PathBuf>> = std::sync::OnceLock::new();
    PATH.get_or_init(|| std::env::var_os("CRYSIRROR_UNITY_DRAW_REPORT").map(Into::into)).as_deref()
}

/// Expand only the existing draw report. No asset loads, shader compilation
/// or managed property getters while inspecting an authored canvas.
fn canvas_trace() -> bool {
    static ENABLED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ENABLED.get_or_init(|| std::env::var("CRYSIRROR_UNITY_CANVAS_TRACE").as_deref() == Ok("1"))
}

/// A sorting group: drawn in `key` order.
/// GL immediate-mode (and UIR) triangles of the frame as overlay parts:
/// their model-view-projection maps to the GL viewport (the screen when
/// unset), drawn below the screen-space canvases. Line modes are not drawn.
fn gl_parts(e: &Engine, screen: Vec2) -> R<Vec<DrawPart>> {
    let g = e.gfx()?;
    let viewport = if g.gl.viewport[2] > 0. && g.gl.viewport[3] > 0. { g.gl.viewport } else { [0., 0., screen.x, screen.y] };
    let mut parts = Vec::new();
    for (mode, mvp, verts, texture, blend) in &g.gl.primitives {
        let corner = |(p, color, uv): &(glam::Vec3, glam::Vec4, glam::Vec3)| {
            let c = *mvp * p.extend(1.0);
            let w = if c.w.abs() < 1e-12 { 1e-12 } else { c.w };
            let ndc = c.truncate() / w;
            Corner { p: Vec2::new(viewport[0] + (ndc.x + 1.) * 0.5 * viewport[2], viewport[1] + (ndc.y + 1.) * 0.5 * viewport[3]), uv: uv.truncate(), color: *color }
        };
        let tris: Vec<[usize; 3]> = match mode {
            4 => (0..verts.len() / 3).map(|i| [3 * i, 3 * i + 1, 3 * i + 2]).collect(),
            5 => (2..verts.len()).map(|i| if i % 2 == 0 { [i - 2, i - 1, i] } else { [i - 1, i - 2, i] }).collect(),
            7 => (0..verts.len() / 4).flat_map(|q| [[4 * q, 4 * q + 1, 4 * q + 2], [4 * q, 4 * q + 2, 4 * q + 3]]).collect(),
            _ => continue,
        };
        let mut part = Part { program: None, depth_test: false, depth_write: false, vertices: Vec::new(), indices: Vec::new(), texture: None, blend: *blend, add: [0.0; 3], linear: true };
        let mut geom = canvas_geometry::Geometry::new(&mut part, screen.y);
        for t in tris {
            geom.triangle(t.map(|i| corner(&verts[i])), None);
        }
        if !part.indices.is_empty() {
            parts.push(DrawPart { auxiliary: vec![], texture: *texture, part, label: draw_report().is_some().then(|| format!("GL mode {mode}")) });
        }
    }
    Ok(parts)
}

#[derive(Clone)]
pub(crate) struct Group {
    /// Screen-space camera canvases finish their camera before the next clear.
    pub camera: Option<i32>,
    pub key: (i32, i32, i32, usize),
    pub parts: Vec<DrawPart>,
}

pub(crate) struct Frame {
    pub size: Vec2,
    /// Solid clears, bottom first: rect (top-left origin) and RGBA.
    pub clears: Vec<(usize, [f32; 4], [u8; 4])>,
    pub groups: Vec<Group>,
    pub skyboxes: Vec<skybox::Submission>,
}

fn canvas_num(e: &Engine, c: i32, field: &str, default: f64) -> f64 {
    props::get_num(e, c, field, default).unwrap_or(default)
}

/// A screen-space clip rect (x0, y0, x1, y1 in bottom-left pixels).
pub(crate) type Clip = [f32; 4];

fn intersect(a: Option<Clip>, b: Clip) -> Clip {
    match a {
        None => b,
        Some(a) => [a[0].max(b[0]), a[1].max(b[1]), a[2].min(b[2]), a[3].min(b[3])],
    }
}

#[derive(Clone, Copy)]
pub(crate) struct Corner {
    pub p: Vec2,
    pub uv: Vec2,
    pub color: Vec4,
}

fn lerp(a: &Corner, b: &Corner, t: f32) -> Corner {
    Corner { p: a.p.lerp(b.p, t), uv: a.uv.lerp(b.uv, t), color: a.color.lerp(b.color, t) }
}

/// Clip a convex polygon to an axis-aligned rect.
pub(crate) fn clip_polygon(poly: Vec<Corner>, clip: Clip) -> Vec<Corner> {
    let mut poly = poly;
    for edge in 0..4 {
        if poly.is_empty() {
            break;
        }
        let inside = |c: &Corner| match edge {
            0 => c.p.x - clip[0],
            1 => clip[2] - c.p.x,
            2 => c.p.y - clip[1],
            _ => clip[3] - c.p.y,
        };
        let mut out = Vec::with_capacity(poly.len() + 2);
        for i in 0..poly.len() {
            let a = &poly[i];
            let b = &poly[(i + 1) % poly.len()];
            let (da, db) = (inside(a), inside(b));
            if da >= 0.0 {
                out.push(Corner { p: a.p, uv: a.uv, color: a.color });
            }
            if (da >= 0.0) != (db >= 0.0) {
                out.push(lerp(a, b, da / (da - db)));
            }
        }
        poly = out;
    }
    poly
}

struct Walk<'a> {
    e: &'a Engine,
    vm: &'a mut Runtime,
    screen: Vec2,
    groups: Vec<Group>,
    seq: usize,
    // Per-walk scratch. Parents retain a snapshot of their pending children,
    // but a finished renderer never needs its transformed corners again.
    children: Vec<i32>,
    corners: Vec<Corner>,
}

impl Walk<'_> {
    fn emit(&mut self, group: usize, renderer: i32, transform: i32, alpha: f32, clip: Option<Clip>) -> R<Option<Clip>> {
        let (mesh, material_id, rect, color, opacity, texture) = {
            let gfx = self.e.gfx()?;
            let Some(state) = gfx.renderers.get(&renderer) else { return Ok(None) };
            let Some(mesh) = &state.mesh else { return Ok(None) };
            if state.cull || mesh.positions.is_empty() {
                return Ok(None);
            }
            (mesh.clone(), state.materials.first().copied().flatten(), state.clip,
                state.color, state.alpha, state.texture)
        };
        // Missing vertex colours default to opaque white. Inspect the
        // submitted mesh before tinting, projection and stencil writes.
        if mesh.colors.len() == mesh.positions.len()
            && mesh.colors.iter().all(|c| c[3] <= 0.)
            && props::get_num(self.e, renderer, "m_CullTransparentMesh", 0.)? != 0.
        {
            return Ok(None);
        }
        let mat = match material_id {
            Some(m) => Some(material::material(self.e, self.vm, m)?),
            None => None,
        };
        let float = |name: &str| mat.as_ref().and_then(|m| m.floats.get(name).copied());
        // A stencil-writing mask defines a region for its subtree.
        let writes_stencil = float("_StencilOp") == Some(2.0);
        let hidden = float("_ColorMask") == Some(0.0);
        let mut clip = clip;
        if let Some(rect) = rect {
            let a = matrix_root(self, renderer, rect)?;
            clip = Some(intersect(clip, a));
        }
        let tint = mat.as_ref().and_then(|m| m.colors.get("_Color").copied()).unwrap_or(Vec4::ONE);
        let (additive, distance_field) = mat.as_ref().and_then(|m| m.shader)
            .and_then(|id| {
                let w = self.e.world().ok()?;
                let name = w.obj(id).ok()?.name.as_str();
                Some((name == "UI/Particles/Additive", name.contains("Distance Field")))
            }).unwrap_or_default();
        let tint = if additive {
            mat.as_ref().and_then(|m| m.colors.get("_TintColor")).copied()
                .unwrap_or(Vec4::splat(0.5)) * 2.
        } else { tint };
        let base = Vec4::from_array(color) * Vec4::new(1.0, 1.0, 1.0, opacity * alpha) * tint;
        if !writes_stencil && (hidden || base.w <= 0.) {
            return Ok(None);
        }
        let matrix = self.e.world()?.world_matrix(transform)?;
        let texture = texture.or_else(|| mat.as_ref().and_then(|m| m.textures.get("_MainTex").and_then(|t| t.texture)));
        // World positions are pixels with a bottom-left origin.
        let corners = &mut self.corners;
        corners.clear();
        corners.extend(mesh
            .positions
            .iter()
            .enumerate()
            .map(|(i, p)| {
                let w = matrix.transform_point3(*p);
                let c = mesh.colors.get(i).copied().map_or(Vec4::ONE, Vec4::from_array);
                let uv = mesh.uv[0].get(i).map_or(Vec2::ZERO, |u| Vec2::new(u.x, u.y));
                Corner { p: Vec2::new(w.x, w.y), uv, color: c * base }
            }));
        let mut bounds = [f32::MAX, f32::MAX, f32::MIN, f32::MIN];
        if writes_stencil || draw_report().is_some() {
            for c in corners.iter() {
                bounds = [bounds[0].min(c.p.x), bounds[1].min(c.p.y), bounds[2].max(c.p.x), bounds[3].max(c.p.y)];
            }
        }
        let region = writes_stencil.then_some(bounds);
        if hidden {
            return Ok(region);
        }
        let mut part = Part { program: None, depth_test: false, depth_write: false, vertices: Vec::new(), indices: Vec::new(), texture: None, blend: None, add: [0.0; 3], linear: true };
        if additive {
            part.blend = Some(crysirror_scene::layer::Blend::Add);
        }
        let mut geometry = canvas_geometry::Geometry::new(&mut part, self.screen.y);
        for sub in &mesh.submeshes {
            let Some(faces) = sub.triangles() else {
                self.e.warn(format!("CanvasRenderer: unsupported topology or incomplete primitive (topology {}, {} indices)",
                    sub.topology, sub.indices.len()));
                continue;
            };
            for tri in faces {
                let [Some(a), Some(b), Some(c)] = tri.map(|index| {
                    index.checked_add(sub.base_vertex).and_then(|i| corners.get(i as usize)).copied()
                }) else {
                    continue;
                };
                geometry.triangle([a, b, c], clip);
            }
        }
        if !part.indices.is_empty() {
            if texture.is_some() && let Some(m) = mat.as_deref() {
                // TMP bitmap fonts also use _MainTex. Only a distance-field
                // material supplies the gradient scale and face parameters.
                let sdf = float("_GradientScale").is_some_and(|v| v > 0.)
                    && (float("_FaceDilate").is_some() || m.colors.contains_key("_FaceColor")
                        || distance_field);
                if sdf {
                    let ratio = float("_ScaleRatioA").unwrap_or(1.).max(0.);
                    let weight = float("_WeightNormal").unwrap_or(0.) / 4.;
                    let edge = 0.5 - 0.5 * (weight + float("_FaceDilate").unwrap_or(0.)) * ratio;
                    crysirror_scene::projected_mesh::shade_distance_glyphs(
                        &mut part, edge, 0.5 * float("_OutlineWidth").unwrap_or(0.).max(0.) * ratio,
                        float("_OutlineSoftness").unwrap_or(0.).max(0.) * ratio,
                        (1. + float("_Sharpness").unwrap_or(0.)).max(0.01),
                        m.colors.get("_FaceColor").copied().unwrap_or(Vec4::ONE).to_array(),
                        m.colors.get("_OutlineColor").copied().unwrap_or(Vec4::W).to_array(),
                    );
                }
            }
            let auxiliary = if part.program.is_none() && !additive && !writes_stencil {
                mat.as_deref().and_then(|m| canvas_pass::prepare(self.e, m, texture, &mut part)).unwrap_or_default()
            } else {
                vec![]
            };
            let label = draw_report().is_some().then(|| {
                let w = self.e.world().ok()?;
                let go = w.owner(renderer).ok()?;
                let tex = texture.and_then(|t| w.obj(t).ok().map(|o| o.name.clone())).unwrap_or_default();
                let rt = w.transform_of(go).ok().and_then(|t| w.tr(t).ok()).map(|t| format!("{:?} pos={:?} scale={:?}", t.rect, t.position, t.scale)).unwrap_or_default();
                let source = texture.and_then(|t| match &w.obj(t).ok()?.kind {
                    Kind::Asset(a) => a.fields.as_ref(),
                    _ => None,
                }).map(|f| (f.int("m_Width"), f.int("m_Height"), f.int("m_TextureFormat")));
                let visible_triangles = part.indices.chunks_exact(3).filter(|tri| {
                    let [a,b,c] = [0,1,2].map(|k| {
                        let p = part.vertices[tri[k] as usize].position;
                        Vec2::new(p[0], p[1])
                    });
                    (b-a).perp_dot(c-a) != 0.
                }).count();
                let mut label = format!("{} tex={tex} color={:?} bounds={:?} rt={rt} source={source:?} triangles={visible_triangles}/{} uv={:?}", w.path(go), base.to_array(), bounds, part.indices.len()/3, corners.first().map(|c|c.uv));
                if canvas_trace() {
                    use std::fmt::Write;
                    let scripts = w.go(go).ok().into_iter().flat_map(|g| &g.components)
                        .filter_map(|&id| {
                            let obj = w.obj(id).ok()?;
                            let Kind::Script(script) = &obj.kind else { return None };
                            Some((id, self.vm.type_name(&obj.ty).ok()?, script.enabled))
                        }).collect::<Vec<_>>();
                    let shader_id = mat.as_ref().and_then(|m| m.shader);
                    let shader = shader_id.and_then(|id| w.obj(id).ok());
                    let origin = shader.and_then(|o| match &o.kind {
                        Kind::Asset(asset) => asset.source,
                        _ => None,
                    });
                    let shader_name = shader.map(|o| o.name.as_str());
                    let output_alpha = part.vertices.iter().fold([1.0_f32, 0.0_f32], |[lo, hi], v| {
                        [lo.min(v.color[3]), hi.max(v.color[3])]
                    });
                    let _ = write!(label, " renderer={renderer} scripts={scripts:?} mesh_rev={} vertex0={:?} renderer_color={color:?} opacity={opacity} group_alpha={alpha} tint={tint:?} output0={:?} output_alpha={output_alpha:?} texture_id={texture:?} material={material_id:?} shader={shader_id:?}/{shader_name:?} shader_source={origin:?} program={}",
                        mesh.revision, mesh.colors.first(), part.vertices.first().map(|v| v.color), part.program.is_some());
                    drop(w);
                    if let Some(src) = origin && let Ok(files) = self.e.files()
                        && let Some(file) = files.files.get(src.file)
                    {
                        let _ = write!(label, " shader_file={:?}", file.name);
                    }
                    if let Some(m) = mat.as_ref() {
                        let floats = m.floats.iter().collect::<std::collections::BTreeMap<_, _>>();
                        let colors = m.colors.iter().collect::<std::collections::BTreeMap<_, _>>();
                        let textures = m.textures.iter().collect::<std::collections::BTreeMap<_, _>>();
                        let _ = write!(label, " keywords={:?} floats={floats:?} colors={colors:?} textures={textures:?}", m.keywords);
                    }
                }
                Some(label)
            }).flatten();
            self.groups[group].parts.push(DrawPart { texture, auxiliary, part, label });
        }
        Ok(region)
    }

    /// Preorder walk of a canvas subtree; nested canvases that override
    /// sorting start their own group.
    fn walk(&mut self, group: usize, go: i32, alpha: f32, clip: Option<Clip>) -> R<()> {
        let (renderer, tr, first, group_alpha) = {
            let w = self.e.world()?;
            if !w.go(go).is_ok_and(|g| g.active_self) {
                return Ok(());
            }
            let tr = w.transform_of(go)?;
            let first = self.children.len();
            self.children.extend(w.tr(tr)?.children.iter().filter_map(|&c| w.tr(c).ok().map(|t| t.go)));
            let renderer = component(&w, go, CLASS_CANVAS_RENDERER);
            let group = component(&w, go, CLASS_CANVAS_GROUP);
            (renderer, tr, first, group)
        };
        let mut alpha = alpha;
        if let Some(g) = group_alpha {
            let a = canvas_num(self.e, g, "m_Alpha", 1.0) as f32;
            alpha = if canvas_num(self.e, g, "m_IgnoreParentGroups", 0.0) != 0.0 { a } else { alpha * a };
        }
        let mut clip = clip;
        if let Some(r) = renderer {
            if let Some(region) = self.emit(group, r, tr, alpha, clip)? {
                clip = Some(intersect(clip, region));
            }
        }
        for i in first..self.children.len() {
            let child = self.children[i];
            let nested = {
                let w = self.e.world()?;
                component(&w, child, CLASS_CANVAS)
            };
            if let Some(c) = nested
                && canvas_num(self.e, c, "m_OverrideSorting", 0.0) != 0.0
            {
                // overrideSorting changes the layer and order, but a nested
                // canvas is still drawn in the render pass of its root.
                let mut key = self.sort_key(c)?;
                key.0 = self.groups[group].key.0;
                self.groups.push(Group { camera: self.groups[group].camera, key, parts: Vec::new() });
                let g = self.groups.len() - 1;
                self.walk(g, child, alpha, clip)?;
            } else {
                self.walk(group, child, alpha, clip)?;
            }
        }
        self.children.truncate(first);
        Ok(())
    }

    fn sort_key(&mut self, canvas: i32) -> R<(i32, i32, i32, usize)> {
        let (overlay, layer, order) = props::with_fields(self.e, canvas, |f, _| {
            super::bind::ui::canvas_sort_key(self.e, f)
        })?;
        self.seq += 1;
        Ok((overlay, layer, order, self.seq))
    }
}

/// A RectMask2D clip rect (root canvas space) in screen pixels.
fn matrix_root(walk: &mut Walk, renderer: i32, rect: [f32; 4]) -> R<Clip> {
    let w = walk.e.world()?;
    let go = w.owner(renderer)?;
    let root = root_canvas_go(&w, go).unwrap_or(go);
    let m = w.world_matrix(w.transform_of(root)?)?;
    let a = m.transform_point3(Vec3::new(rect[0], rect[1], 0.0));
    let b = m.transform_point3(Vec3::new(rect[2], rect[3], 0.0));
    Ok([a.x.min(b.x), a.y.min(b.y), a.x.max(b.x), a.y.max(b.y)])
}

fn root_canvas_go(w: &World, go: i32) -> Option<i32> {
    let mut found = None;
    let mut g = Some(go);
    while let Some(x) = g {
        if component(w, x, CLASS_CANVAS).is_some() {
            found = Some(x);
        }
        g = w.transform_of(x).ok().and_then(|t| w.tr(t).ok()?.parent).and_then(|p| w.tr(p).ok().map(|t| t.go));
    }
    found
}

pub(crate) fn screen_camera(fields: &crate::managed::Fields) -> bool {
    fields.int("m_TargetDisplay").unwrap_or(0) == 0
        && fields.pptr("m_TargetTexture").is_none_or(|p| p.is_null())
}

pub(crate) type OverlaySnapshot = std::sync::Arc<Vec<Group>>;

enum CanvasPass {
    All,
    Camera,
    Overlay,
}

pub(super) fn frame_canvases(e: &Engine, vm: &mut Runtime, screen: Vec2) -> R<Vec<Group>> {
    // Explicit SRP overlay submissions already contain the canvas geometry
    // recorded by the pipeline. Keep automatic screen-space camera canvases.
    let overlays = std::mem::take(&mut e.gfx()?.srp.submitted.overlays);
    let pass = if overlays.is_empty() { CanvasPass::All } else { CanvasPass::Camera };
    let mut groups = canvas_groups(e, vm, screen, pass)?;
    for overlay in overlays {
        groups.extend(std::sync::Arc::unwrap_or_clone(overlay));
    }
    Ok(groups)
}

pub(crate) fn overlay_snapshot(e: &Engine, vm: &mut Runtime) -> R<OverlaySnapshot> {
    let mut groups = canvas_groups(e, vm, super::bind::core::screen_size(e), CanvasPass::Overlay)?;
    groups.retain(|g| !g.parts.is_empty());
    Ok(std::sync::Arc::new(groups))
}

fn canvas_groups(e: &Engine, vm: &mut Runtime, screen: Vec2, pass: CanvasPass) -> R<Vec<Group>> {
    let roots: Vec<(i32, i32)> = {
        let w = e.world()?;
        w.component_ids(CLASS_CANVAS)
            .iter()
            .copied()
            .filter_map(|id| {
                let o = w.objects.get(&id)?;
                let Kind::Component(c) = &o.kind else { return None };
                if !c.enabled || w.go(c.go).ok()?.scene == super::loader::ASSET_SCENE || !w.active_in_hierarchy(c.go) {
                    return None;
                }
                (root_canvas_go(&w, c.go) == Some(c.go)).then_some((id, c.go))
            })
            .collect()
    };
    let mut walk = Walk { e, vm, screen, groups: Vec::new(), seq: 0, children: Vec::new(), corners: Vec::new() };
    for (canvas, go) in roots {
        // World-space canvases need the camera projection; not presented yet.
        if canvas_num(e, canvas, "m_RenderMode", 0.0) as i32 == 2 {
            continue;
        }
        let key = walk.sort_key(canvas)?;
        match pass {
            CanvasPass::Camera if key.0 != 0 => continue,
            CanvasPass::Overlay if key.0 == 0 || canvas_num(e, canvas, "m_TargetDisplay", 0.) != 0. => continue,
            _ => {}
        }
        let camera = if key.0 == 0 {
            props::object_id(walk.e, walk.vm, canvas, "m_Camera")?
        } else {
            None
        };
        walk.groups.push(Group { camera, key, parts: Vec::new() });
        let g = walk.groups.len() - 1;
        walk.walk(g, go, 1.0, None)?;
    }
    Ok(walk.groups)
}

pub(crate) fn frame(e: &Engine, vm: &mut Runtime) -> R<Frame> {
    let screen = super::bind::core::screen_size(e);

    super::bind::srp::run(e,vm)?;
    // Runtime UIElements panels repaint after cameras (UIR draws).
    super::bind::uir::repaint_overlays(e, vm)?;
    super::bind::graphics::render_events(e, vm)?;
    let mut clears = Vec::new();
    let mut skyboxes = Vec::new();
    let mut cameras = camera::cameras(e)?;
    let automatic = cameras.len();
    cameras.append(&mut e.gfx()?.gl.explicit_clears);
    for (order, cam) in cameras.into_iter().enumerate() {
        if order >= automatic && e.world()?.obj(cam).is_err() { continue; }
        let (fields, _) = props::component_fields(e, cam)?;
        if !screen_camera(&fields) {
            if fields.pptr("m_TargetTexture").is_some_and(|p| !p.is_null()) {
                camera::render_target(e, vm, cam)?;
            }
            continue;
        }
        let mut flags = canvas_num(e, cam, "m_ClearFlags", 1.0) as i32;
        { let gfx=e.gfx()?;if gfx.srp.active{flags=if gfx.srp.submitted.sky.contains(&cam){1}else{4};} }
        if !matches!(flags, 1 | 2) {
            continue;
        }
        let rect = props::get_floats(e, cam, "m_NormalizedViewPortRect", &[0.0, 0.0, 1.0, 1.0])?;
        let color = props::get_floats(e, cam, "m_BackGroundColor", &[0.19, 0.3, 0.47, 0.0])?;
        let mut rgba = [0u8; 4];
        for (i, v) in color.iter().take(3).enumerate() {
            rgba[i] = (v.clamp(0.0, 1.0) * 255.0).round() as u8;
        }
        rgba[3] = 255;
        let (x0, x1) = (rect[0].clamp(0.0, 1.0) * screen.x, (rect[0] + rect[2]).clamp(0.0, 1.0) * screen.x);
        let (y0, y1) = ((1.0 - (rect[1] + rect[3])).clamp(0.0, 1.0) * screen.y, (1.0 - rect[1]).clamp(0.0, 1.0) * screen.y);
        if x1 > x0 && y1 > y0 {
            clears.push((order, [x0, y0, x1 - x0, y1 - y0], rgba));
            if flags == 1 && let Some(sky) = skybox::prepare(e, vm, cam)? {
                skyboxes.push(sky);
            }
        }
    }
    let mut groups = frame_canvases(e, vm, screen)?;
    sprites::emit(e, vm, screen, &mut groups)?;
    super::bind::legacy_gui::emit(e, vm, screen, &mut groups)?;
    groups.retain(|g| !g.parts.is_empty());
    groups.sort_by_key(|g| g.key);
    // The last IMGUI Repaint draws above every canvas.
    let gui = super::bind::imgui::presented(e, screen)?;
    if !gui.is_empty() {
        groups.push(Group { camera: None, key: (2, 0, 0, usize::MAX), parts: gui });
    }
    let mut immediate = gl_parts(e, screen)?;
    immediate.extend(super::bind::uir::parts(e, screen)?);
    if !immediate.is_empty() {
        groups.push(Group { camera: None, key: (0, i32::MIN, i32::MIN, usize::MAX), parts: immediate });
    }
    let splash = super::bind::splash::draw(e, vm, screen)?;
    if !splash.is_empty() { groups.push(Group { camera: None, key: (3,0,0,usize::MAX), parts:splash }); }
    // Immediate submissions last one frame.
    {
        // The mesh draw queue is consumed by the static world afterwards.
        let mut g = e.gfx()?;
        g.gl.primitives.clear();
    }
    Ok(Frame { size: screen, clears, groups, skyboxes })
}

#[cfg(test)]
fn canvas_runtime() -> anyhow::Result<(Runtime, super::Shared)> {
    use crate::native::{bind, session};
    let dir = std::path::PathBuf::from(std::env::var("UNITY_FRAMEWORK_DIR")?);
    let mut vm = Runtime::with_game_config(Default::default());
    for module in [
        "mscorlib", "netstandard", "UnityEngine.SharedInternalsModule",
        "UnityEngine.ManagedKernelModule", "UnityEngine.ScriptingModule",
        "UnityEngine.CoreModule", "UnityEngine.UIModule",
    ] {
        let file = dir.join(format!("{module}.dll"));
        if file.is_file() {
            vm.load_assembly(&std::fs::read(file)?)?;
        }
    }
    let version = std::env::var("UNITY_FRAMEWORK_VERSION")?;
    let e = session::empty_engine_for_target(&version, [320, 180], Some(24));
    bind::install(&mut vm, &e);
    Ok((vm, e))
}

#[test]
#[ignore = "requires original Unity Core and UI modules"]
fn original_canvas_projects_quads_without_turning_lines_into_faces() -> anyhow::Result<()> {
    use super::{bind, gfx::{MeshData, SubMesh}};
    let (mut vm, e) = canvas_runtime()?;
    let ty = e.managed_type(&vm, "UnityEngine.CanvasRenderer")?;
    let go = bind::core::create_game_object(&e, &mut vm, None, "Panel", true)?;
    let id = bind::core::add_component(&e, &mut vm, go, &ty)?;
    let tr = e.world()?.transform_of(go)?;
    let mut walk = Walk {
        e: &e, vm: &mut vm, screen: Vec2::new(320., 180.),
        groups: vec![Group { camera: None, key: (0, 0, 0, 0), parts: vec![] }],
        seq: 0, children: vec![], corners: vec![],
    };
    let mut mesh = MeshData {
        positions: vec![Vec3::splat(100.), Vec3::ZERO, Vec3::X, Vec3::X + Vec3::Y, Vec3::Y,
            Vec3::X * 2., Vec3::X * 2. + Vec3::Y],
        submeshes: vec![],
        ..Default::default()
    };
    for topology in [3, 4, 5] {
        mesh.submeshes.push(SubMesh { topology, base_vertex: 1, indices: vec![0, 1, 2, 3, 4, 5] });
    }
    e.gfx()?.renderers.entry(id).or_default().mesh = Some(std::sync::Arc::new(mesh.clone()));
    walk.emit(0, id, tr, 1., None)?;
    assert!(walk.groups[0].parts.is_empty());
    mesh.submeshes.push(SubMesh { topology: 2, base_vertex: 1, indices: vec![0, 1, 2, 3, 1, 4, 5, 2] });
    e.gfx()?.renderers.entry(id).or_default().mesh = Some(std::sync::Arc::new(mesh));
    walk.emit(0, id, tr, 1., None)?;
    let part = &walk.groups[0].parts[0].part;
    assert_eq!(part.indices, [0, 1, 2, 2, 3, 0, 1, 4, 5, 5, 2, 1]);
    assert_eq!(part.vertices.len(), 6);
    assert_eq!(part.vertices[5].position[0] - part.vertices[0].position[0], 2.);
    Ok(())
}

#[test]
#[ignore = "requires original Unity Core and UI modules with cullTransparentMesh"]
fn original_canvas_transparent_mesh_culls_only_fully_transparent_vertices() -> anyhow::Result<()> {
    use super::{bind, gfx::{MeshData, SubMesh}};
    use crate::managed::Value as Field;
    use crysirror_dotnet::clr::Value;
    let (mut vm, e) = canvas_runtime()?;
    let ty = e.managed_type(&vm, "UnityEngine.CanvasRenderer")?;
    let go = bind::core::create_game_object(&e, &mut vm, None, "Quad", true)?;
    let id = bind::core::add_component(&e, &mut vm, go, &ty)?;
    let tr = e.world()?.transform_of(go)?;
    let receiver = e.world()?.wrapper(id)?;
    let get = vm.find_method(ty.assembly, "UnityEngine.CanvasRenderer", "get_cullTransparentMesh", 0)?;
    let set = vm.find_method(ty.assembly, "UnityEngine.CanvasRenderer", "set_cullTransparentMesh", 1)?;
    props::update_fields(&e, id, |f| props::set_field(f, "m_CullTransparentMesh", Field::Bool(true)))?;
    assert_eq!(vm.invoke(get.clone(), std::slice::from_ref(&receiver))?, Some(Value::I32(1)));

    let emit = |vm: &mut Runtime, alpha: &[f32]| -> anyhow::Result<usize> {
        let mesh = MeshData {
            positions: vec![Vec3::ZERO, Vec3::X, Vec3::Y],
            colors: alpha.iter().map(|a| [1., 1., 1., *a]).collect(),
            submeshes: vec![SubMesh { indices: vec![0, 1, 2], ..Default::default() }],
            ..Default::default()
        };
        e.gfx()?.renderers.entry(id).or_default().mesh = Some(std::sync::Arc::new(mesh));
        let mut walk = Walk {
            e: &e, vm, screen: Vec2::new(320., 180.),
            groups: vec![Group { camera: None, key: (0, 0, 0, 0), parts: vec![] }],
            seq: 0, children: vec![], corners: vec![],
        };
        walk.emit(0, id, tr, 1., None)?;
        Ok(walk.groups[0].parts.len())
    };
    assert_eq!(emit(&mut vm, &[0.; 3])?, 0);
    assert_eq!(emit(&mut vm, &[0., 0., 1. / 255.])?, 1);
    assert_eq!(emit(&mut vm, &[])?, 1);
    vm.invoke(set, &[receiver.clone(), Value::I32(0)])?;
    assert_eq!(vm.invoke(get, &[receiver])?, Some(Value::I32(0)));
    assert_eq!(emit(&mut vm, &[0.; 3])?, 1);
    Ok(())
}

#[test]
#[ignore = "requires original Unity Core and UI modules"]
fn original_nested_canvas_preserves_root_pass_and_own_sorting_order() -> anyhow::Result<()> {
    use crate::managed::Value as Field;
    use crate::native::bind;
    let (mut vm, e) = canvas_runtime()?;
    let ty = e.managed_type(&vm, "UnityEngine.Canvas")?;
    let root = bind::core::create_game_object(&e, &mut vm, None, "Root", false)?;
    let child = bind::core::create_game_object(&e, &mut vm, None, "Overlay", false)?;
    let canvas = bind::core::add_component(&e, &mut vm, root, &ty)?;
    let nested = bind::core::add_component(&e, &mut vm, child, &ty)?;
    {
        let mut w = e.world()?;
        let (parent, tr) = (w.transform_of(root)?, w.transform_of(child)?);
        w.set_parent(tr, Some(parent), false)?;
    }
    for (parent_mode, child_mode, order) in [(0, 1, 100), (1, 0, -12)] {
        props::update_fields(&e, canvas, |f| {
            props::set_field(f, "m_RenderMode", Field::Int(parent_mode));
        })?;
        props::update_fields(&e, nested, |f| {
            props::set_field(f, "m_RenderMode", Field::Int(child_mode));
            props::set_field(f, "m_SortingOrder", Field::Int(order));
            props::set_field(f, "m_OverrideSorting", Field::Int(1));
        })?;
        let mut walk = Walk { e: &e, vm: &mut vm, screen: Vec2::new(320., 180.), groups: vec![], seq: 0, children: Vec::new(), corners: Vec::new() };
        let key = walk.sort_key(canvas)?;
        walk.groups.push(Group { camera: Some(42), key, parts: Vec::new() });
        walk.walk(0, root, 1., None)?;
        assert_eq!(walk.groups.len(), 2);
        assert_eq!(walk.groups[1].camera, Some(42));
        let nested_key = walk.groups[1].key;
        assert_eq!(nested_key.0, key.0);
        assert_eq!(nested_key.2, order as i32);
        assert_eq!(key < nested_key, order > 0);
        assert!(walk.children.is_empty());
    }
    {
        // The hidden stencil parent still clips its descendants. A later
        // smaller sibling must not inherit its bounds or vertex indices.
        use super::gfx::{CanvasRendererState, MaterialData, MeshData, SubMesh};
        use std::sync::Arc;
        let tr = e.world()?.transform_of(child)?;
        e.world()?.set_local_position(tr, Vec3::new(2., 5., 0.))?;
        let mut mask = MaterialData::default();
        mask.floats.insert("_ColorMask".into(), 0.);
        mask.floats.insert("_StencilOp".into(), 2.);
        let triangle = MeshData {
            positions: vec![Vec3::ZERO, Vec3::X, Vec3::Y],
            submeshes: vec![SubMesh { indices: vec![0, 1, 2, 0, 1, 3], ..Default::default() }],
            ..Default::default()
        };
        let mut large = triangle.clone();
        large.positions.push(Vec3::new(8., 4., 0.));
        {
            let mut g = e.gfx()?;
            g.materials.insert(-10, Arc::new(mask));
            g.renderers.insert(-11, CanvasRendererState {
                mesh: Some(Arc::new(large)), materials: vec![Some(-10)], ..Default::default()
            });
            g.renderers.insert(-12, CanvasRendererState {
                mesh: Some(Arc::new(triangle)), ..Default::default()
            });
        }
        let mut walk = Walk {
            e: &e, vm: &mut vm, screen: Vec2::new(320., 180.),
            groups: vec![Group { camera: None, key: (0, 0, 0, 0), parts: vec![] }],
            seq: 0, children: vec![], corners: vec![],
        };
        assert_eq!(walk.emit(0, -11, tr, 0., None)?, Some([2., 5., 10., 9.]));
        walk.emit(0, -12, tr, 0., None)?;
        assert!(walk.groups[0].parts.is_empty());
        walk.emit(0, -12, tr, 1., None)?;
        assert_eq!(walk.groups[0].parts.len(), 1);
        assert_eq!(walk.groups[0].parts[0].part.indices.len(), 3);
        e.world()?.set_local_position(tr, Vec3::ZERO)?;
    }
    let (parent, tr) = {
        let mut w = e.world()?;
        let scene = w.new_scene("UI", "UI.unity", 0);
        w.set_scene_recursive(root, scene)?;
        let parent = w.transform_of(root)?;
        let tr = w.transform_of(child)?;
        let Kind::Component(c) = &mut w.obj_mut(nested)?.kind else { unreachable!() };
        c.enabled = false;
        w.set_local_position(tr, Vec3::new(3., 4., 0.))?;
        (parent, tr)
    };
    bind::ui::drive_root_canvases(&e, &mut vm)?;
    let w = e.world()?;
    assert_eq!(w.local_position(parent)?, Vec3::new(160., 90., 0.));
    assert_eq!(w.local_position(tr)?, Vec3::new(3., 4., 0.));
    Ok(())
}
