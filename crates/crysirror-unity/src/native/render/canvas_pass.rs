// SPDX-License-Identifier: MPL-2.0
//! Retain discard operations in straight-alpha Canvas passes. A material
//! supplies live uniform values, but only the linked stages determine the
//! expression, UV interpolator and texture/sampler registers.
mod contract;

use super::{Engine, material, props};
use crate::{native::{bind::graphics::offscreen::sampling, gfx::MaterialData}, shader::{self, ParamKind, ShaderInfo, SubProgram}};
use crysirror_dxbc::{Shader, fragment::Coverage};
use crysirror_image::mip_sampler::{Filter, Wrap};
use crysirror_scene::projected_mesh::{MAX_SAMPLERS, MeshImage, MeshProgram, Part};
use std::{fmt::Write, sync::Arc};

pub(crate) struct Linked {
    pixel: Shader,
    bindings: SubProgram,
    uv: u32,
    end: usize,
}

fn link(e: &Engine, id: i32, vs: &SubProgram, ps: &SubProgram) -> Option<Arc<Linked>> {
    let key = (id, vs.blob_index, ps.blob_index);
    if let Some(pass) = e.gfx().ok()?.canvas_programs.get(&key) {
        return pass.clone();
    }
    let linked = props::with_fields(e, id, |fields, _| {
        let blob = shader::d3d11_blob(fields).ok()?;
        let vertex = Shader::parse(shader::program(&blob, vs.blob_index).ok()?).ok()?;
        let pixel = Shader::parse(shader::program(&blob, ps.blob_index).ok()?).ok()?;
        let bindings = ps.resolved_d3d11(&blob).ok()?;
        let vb = vs.resolved(&blob).ok()?;
        let (uv, end) = contract::check(&vertex, &pixel, &vb, &bindings)?;
        Some(Arc::new(Linked { pixel, bindings, uv, end }))
    }).ok()?;
    e.gfx().ok()?.canvas_programs.insert(key, linked.clone());
    linked
}

fn scalar(m: &MaterialData, info: &ShaderInfo, ps: &SubProgram, slot: u32, word: u32) -> Option<u32> {
    let buf = ps.buffers.iter().find(|b| b.slot == slot && matches!(b.name.as_str(), "$Globals" | "UnityPerMaterial"))?;
    let offset = word.checked_mul(4)?;
    let p = buf.params.iter().find(|p| p.offset == offset && p.array == 0
        && matches!(p.kind, ParamKind::Vector { dim: 1 }) && matches!(p.ty, 0 | 3))?;
    let prop = info.properties.iter().find(|v| v.name == p.name && matches!(v.ty, 2 | 3))?;
    Some(m.floats.get(&p.name).copied().unwrap_or(prop.default[0]).to_bits())
}

fn image(e: &Engine, id: Option<i32>) -> Option<MeshImage> {
    let Some(id) = id else { return Some(MeshImage { asset: None, linear: true, repeat: false }) };
    let ([x, y], filter, _, _) = sampling(e, id).ok()?;
    if x != y || !matches!(x, Wrap::Repeat | Wrap::Clamp) { return None; }
    Some(MeshImage { asset: None, linear: filter != Filter::Point, repeat: x == Wrap::Repeat })
}

fn emit(coverage: &Coverage, images: Vec<MeshImage>) -> Option<MeshProgram> {
    if images.len() > MAX_SAMPLERS || images.len() != 1 + coverage.samples.len() { return None; }
    let (code, constants) = coverage.canvas_glsl()?;
    let mut glsl = String::from("#version 300 es\nprecision highp float;\nprecision highp int;\nin vec2 vUV;\nin vec4 vTint;\nout vec4 resultColor;\nuniform sampler2D mainImage;\n");
    for i in 0..coverage.samples.len() {
        writeln!(glsl, "uniform sampler2D mask{i};").ok()?;
    }
    for i in 0..constants.len() {
        writeln!(glsl, "uniform vec4 c{i};").ok()?;
    }
    writeln!(glsl, "void main() {{\n{code}\nresultColor = texture(mainImage, vUV) * vTint;\n}}").ok()?;
    Some(MeshProgram { glsl, varyings: vec!["vUV".into(), "vTint".into()],
        params: constants.into_iter().flatten().collect(), images })
}

pub(crate) fn prepare(e: &Engine, m: &MaterialData, main: Option<i32>, part: &mut Part) -> Option<Vec<i32>> {
    if !m.textures.iter().any(|(n, t)| n != "_MainTex" && t.texture.is_some()) { return None; }
    let id = m.shader?;
    let info = material::shader_info(e, id).ok()?;
    let [pass] = info.sub_shaders.first()?.passes.as_slice() else { return None };
    if pass.kind != 0 || pass.extra_stages || pass.state.separate_blend { return None; }
    let prop = |key: &str| m.floats.get(key).copied();
    let blend = pass.state.blend.first()?;
    if [blend.src.resolve(&prop), blend.dst.resolve(&prop), blend.op.resolve(&prop), blend.mask.resolve(&prop)]
        != [5., 10., 0., 15.] || pass.state.alpha_to_mask.resolve(&prop) != 0. { return None; }
    let keywords = m.keywords.iter().cloned().collect();
    let vs = shader::select(&pass.vertex, &keywords)?;
    let ps = shader::select(&pass.fragment, &keywords)?;
    let link = link(e, id, vs, ps)?;
    let pb = &link.bindings;
    let cover = Coverage::canvas(&link.pixel, link.uv, link.end, |slot, word| scalar(m, &info, pb, slot, word))?;
    let mut images = vec![image(e, main)?];
    let mut extra = Vec::new();
    for &(slot, sampler) in &cover.samples {
        let map = pb.textures.iter().find(|p| p.slot == slot && p.dim == 2 && p.sampler == Some(sampler))?;
        let texture = if map.name == "_MainTex" { main? } else { m.textures.get(&map.name)?.texture? };
        images.push(image(e, Some(texture))?);
        extra.push(texture);
    }
    let program = emit(&cover, images)?;
    for v in &mut part.vertices {
        v.varyings = vec![[v.uv[0], v.uv[1], 0., 0.], crysirror_scene::projected_mesh::gamma(v.color)];
        v.color = [1.; 4];
    }
    part.program = Some(program);
    Some(extra)
}
