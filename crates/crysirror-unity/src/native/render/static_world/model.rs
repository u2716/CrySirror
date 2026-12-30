// SPDX-License-Identifier: MPL-2.0
mod graph;
mod gbuffer;
mod normal;
mod cloth;
mod coverage;
mod eye;
use super::{Engine, Geometry, Runtime, UnityMaterial, material, renderer};
use crate::{
    PPtr,
    gltf::GlbBuilder,
    native::gfx::{MeshData, Pixels},
    unity6::{Mesh6, SubMesh6},
    world6::{self, ShaderSupport, TexEnv},
};
use anyhow::{Context, Result, ensure};
use crysirror_image::ImageSurface;

pub(super) fn materials(
    e: &Engine,
    vm: &mut Runtime,
    id: i32,
) -> Result<Vec<Option<UnityMaterial>>> {
    let ids = renderer::shared_materials(e, vm, id)?;
    materials_from_ids(e, vm, id, &ids)
}

pub(super) fn materials_from_ids(
    e: &Engine,
    vm: &mut Runtime,
    id: i32,
    ids: &[Option<i32>],
) -> Result<Vec<Option<UnityMaterial>>> {
    let mut out = Vec::with_capacity(ids.len());
    for (slot, material_id) in ids.iter().copied().enumerate() {
        let Some(mid) = material_id else {
            out.push(None);
            continue;
        };
        let block = {
            let gfx = e.gfx()?;
            gfx.property_blocks.get(&(id, slot as i32)).or_else(|| gfx.property_blocks.get(&(id, -1))).cloned()
        };
        out.push(Some(draw_material(e, vm, mid, block.as_deref())?));
    }
    Ok(out)
}

pub(super) fn draw_material(e:&Engine,vm:&mut Runtime,mid:i32,block:Option<&crate::native::gfx::MaterialData>) -> Result<UnityMaterial> {
    let mut m = std::sync::Arc::unwrap_or_clone(material::material(e, vm, mid)?);
    if let Some(b) = block {
        m.colors.extend(b.colors.clone());
        m.textures.extend(b.textures.clone());
        m.floats.extend(b.floats.clone());
    }
    let name = e.world()?.obj(mid)?.name.clone();
    let mut mapped = UnityMaterial {
        shader_id: m.shader,
        name,
        shader: m
            .shader
            .map(|s| material::shader_name(e, s))
            .transpose()?
            .unwrap_or_default(),
        floats: m.floats.into_iter().collect(),
        colors: m
            .colors
            .into_iter()
            .map(|(n, c)| (n, c.to_array()))
            .collect(),
        textures: m
            .textures
            .into_iter()
            .filter_map(|(n, t)| {
                Some((
                    n,
                    TexEnv {
                        texture: PPtr {
                            file_id: 0,
                            path_id: i64::from(t.texture?),
                        },
                        scale: t.scale.to_array(),
                        offset: t.offset.to_array(),
                    },
                ))
            })
            .collect(),
        keywords: m.keywords,
        render_queue: m.render_queue,
        ..Default::default()
    };
    if let Some(id) = m.shader {
        graph::resolve(e, id, &mut mapped);
        cloth::resolve(e, id, &mut mapped);
        normal::resolve(e, id, &mut mapped);
        map_graph_tint(&mut mapped, || {
            material::shader_info(e, id).is_ok_and(|info| {
                let declares = |name: &str| info.properties.iter().any(|p| p.name == name);
                declares("_Color") && !declares("_BaseColor")
            })
        }, || rgb_only_tint(e, id))?;
    }
    Ok(mapped)
}

// Shader Graph can use _Color for RGB mixing while deriving coverage from
// textures. Only change the PBR proxy, never the live material or its block.
fn map_graph_tint(
    m: &mut UnityMaterial,
    uses_color: impl FnOnce() -> bool,
    check: impl FnOnce() -> Result<bool>,
) -> Result<()> {
    if !m.shader.starts_with("Shader Graphs/") || m.color("_Color").is_none() {
        return Ok(());
    }
    // m_SavedProperties survives shader changes. An undeclared _BaseColor
    // must not shadow the active graph's _Color (including block overrides).
    if m.color("_BaseColor").is_some() {
        if !uses_color() {
            return Ok(());
        }
        m.colors.remove("_BaseColor");
    }
    if m.float("_AlphaCutoffEnable") == Some(1.)
        && m.texture("_MainTex").is_some()
        && let Some(tint) = m.colors.get_mut("_Color")
        && tint[3] != 1.
        && check()?
    {
        tint[3] = 1.;
    }
    Ok(())
}

fn rgb_only_tint(e: &Engine, id: i32) -> Result<bool> {
    if let Some(&cached) = e.gfx()?.rgb_only_tints.get(&id) {
        return Ok(cached);
    }
    // Stripped or non-D3D builds retain the ordinary tint semantics.
    let result = inspect_tint(e, id).unwrap_or(false);
    e.gfx()?.rgb_only_tints.insert(id, result);
    Ok(result)
}

fn inspect_tint(e: &Engine, id: i32) -> Result<bool> {
    use crate::{native::bind::props, shader};
    let info = material::shader_info(e, id)?;
    let blob = props::with_fields(e, id, |fields, _| shader::d3d11_blob(fields))??;
    let mut seen = false;
    for pass in info.sub_shaders.iter().flat_map(|s| &s.passes) {
        if !matches!(pass.name.as_str(), "Forward" | "GBuffer" | "ForwardOnly") {
            continue;
        }
        if pass.fragment.is_empty() {
            return Ok(false);
        }
        for variant in &pass.fragment {
            let ps = variant.resolved_d3d11(&blob)?;
            let Some((slot, param)) = ps.buffers.iter()
                .filter(|b| b.name == "UnityPerMaterial")
                .find_map(|b| b.params.iter().find(|p| p.name == "_Color").map(|p| (b.slot, p)))
            else { return Ok(false) };
            if param.offset % 16 != 0 || param.array != 0
                || !matches!(param.kind, shader::ParamKind::Vector { dim: 4 })
            {
                return Ok(false);
            }
            let dxbc = crysirror_dxbc::Shader::parse(shader::program(&blob, ps.blob_index)?)?;
            if !reads_rgb_only(&dxbc.program.instructions, slot, param.offset / 16) {
                return Ok(false);
            }
            seen = true;
        }
    }
    Ok(seen)
}

fn reads_rgb_only(ins: &[crysirror_dxbc::decode::Instruction], slot: u32, reg: u32) -> bool {
    use crysirror_dxbc::decode::RegType;
    let mut lanes = 0u8;
    for op in ins.iter().filter(|i| i.opcode != 89) { // dcl_constantBuffer
        for src in &op.operands {
            if src.ty != RegType::ConstantBuffer {
                continue;
            }
            let [buffer, index] = src.indices.as_slice() else { return false };
            if buffer.rel.is_some() {
                return false;
            }
            if buffer.imm != slot {
                continue;
            }
            if index.rel.is_some() {
                return false;
            }
            if index.imm == reg {
                for lane in src.swizzle() {
                    lanes |= 1 << lane;
                }
            }
        }
    }
    lanes == 0b0111
}

/// Encoded texture images by texture, usage and pixel revision, shared by
/// the models of all renderers (renderers share textures).
pub(super) type EncodedImages = std::collections::HashMap<String, std::sync::Arc<Vec<u8>>>;

/// How `build` stores texture images: embedded in each GLB, or registered
/// once with the host (`publish` returns the image URI) and referenced.
pub(super) struct ModelImages<'a> {
    pub engine: Option<&'a Engine>,
    pub encoded: &'a mut EncodedImages,
    pub revision: Option<&'a dyn Fn(i32) -> Result<u64>>,
    pub publish: Option<Publication<'a>>,
}

pub(super) struct Publication<'a> {
    // A URI is valid while a successfully submitted model still names it.
    // The weak index cannot keep a host resource alive after the last lease.
    pub uris: &'a mut std::collections::HashMap<String, std::sync::Weak<str>>,
    pub leases: &'a mut Vec<std::sync::Arc<str>>,
    pub register: &'a mut dyn FnMut(&[u8]) -> Result<String>,
}

impl<'a> ModelImages<'a> {
    pub fn embedded(encoded: &'a mut EncodedImages) -> Self {
        Self { engine: None, encoded, revision: None, publish: None }
    }
}

// Distinguish missing decoded input from failures writing or publishing
// the image. Only the former can be omitted for an optional atlas.
#[derive(Debug)]
struct MissingTexture(i32);

impl std::fmt::Display for MissingTexture {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "unavailable texture {}", self.0)
    }
}

pub(super) fn build(
    name: &str,
    data: &MeshData,
    geometry: &Geometry,
    pose: Option<&crysirror_scene::components::AnimationState>,
    mut pixels: impl FnMut(i32) -> Result<Option<Pixels>>,
    images: &mut ModelImages,
) -> Result<Option<Vec<u8>>> {
    if data.positions.is_empty() || geometry.materials.iter().all(Option::is_none) {
        return Ok(None);
    }
    let mut b = GlbBuilder::new("CrySirror Unity MeshRenderer");
    let node = b.node(name, None, [0.; 3], [0., 0., 0., 1.], [1.; 3])?;
    let mut maps = Vec::new();
    for material in &geometry.materials {
        let Some(m) = material else {
            maps.push(None);
            continue;
        };
        let surface = images.engine.zip(cloth::Surface::read(m));
        let layered = surface.as_ref().map(|_| {
            let mut mapped = m.clone();
            cloth::map_inputs(&mut mapped);
            mapped
        });
        let m = layered.as_ref().unwrap_or(m);
        let graph = graph::Conversion::for_material(m, images.engine);
        let nonmetal = images.engine.is_some_and(|e| gbuffer::resolve(e, m));
        let coverage = images.engine.and_then(|e| coverage::Coverage::read(e, m).map(|s| (e, s)));
        let gradient = images.engine.filter(|_| surface.is_none())
            .and_then(|e| coverage::Gradient::read(e, m).map(|g| (e, g)));
        let factor = gradient.as_ref().and_then(|(_, g)| g.factor());
        let eye = if gradient.is_none() { images.engine.zip(eye::Layers::read(m)) } else { None };
        let mut image = |t: &TexEnv, usage: world6::TexUse| -> Result<Option<usize>> {
            let id = i32::try_from(t.texture.path_id)?;
            let main = usage == world6::TexUse::Color && m.texture("_MainTex") == Some(t);
            let ramp = gradient.as_ref().filter(|(_, g)| factor.is_none() && usage == world6::TexUse::Color && t == &g.albedo);
            let active = graph.as_ref().filter(|_| main);
            let masks = coverage.as_ref().filter(|(_, c)| usage == world6::TexUse::Color && t == &c.albedo);
            let layers = eye.as_ref().filter(|_| main);
            let cloth = surface.as_ref().filter(|_| main || matches!(usage,
                world6::TexUse::MetallicGloss { .. } | world6::TexUse::Occlusion));
            let mut key = format!("{id}:{usage:?}");
            if let Some((_, s)) = cloth {
                s.key(&mut key, images.revision)?;
            }
            if let Some((_, s)) = masks {
                s.key(&mut key, images.revision)?;
            }
            if let Some((_,g))=ramp {
                g.key(&mut key,images.revision)?;
                if !data.uv[1].is_empty() {
                    key.push_str(&format!(":uv1:{}:{}",geometry.mesh,geometry.revision));
                }
            }
            if let Some(op) = active {
                op.key(&mut key);
            }
            if let Some((_, layers)) = layers {
                layers.key(&mut key, images.revision)?;
                if !data.uv[1].is_empty() {
                    key.push_str(&format!(":uv1:{}:{}", geometry.mesh, geometry.revision));
                }
            }
            let source = images.revision.map(|lookup| lookup(id)).transpose()?
                .map(|revision| format!("{key}:{revision}"));
            let embedded = images.publish.is_none();
            let mut encode = || -> Result<std::sync::Arc<Vec<u8>>> {
                if let Some(source) = &source
                    && let Some(png) = images.encoded.get(source)
                {
                    return Ok(png.clone());
                }
                let p = pixels(id)?.context(MissingTexture(id))
                    .with_context(|| format!("MeshRenderer material {} requires texture {id}", m.name))?;
                let shared = format!("{key}:{}", p.revision);
                if let Some(png) = images.encoded.get(&shared) {
                    return Ok(png.clone());
                }
                // The identity paths can encode the shared pixels directly.
                // Any bake, material operation or channel conversion still works
                // on its own copy and cannot mutate an imported or live texture.
                let unchanged = matches!(usage, world6::TexUse::Color
                    | world6::TexUse::BakedRadiance | world6::TexUse::BakedShadowMask)
                    && cloth.is_none() && active.is_none() && ramp.is_none()
                    && layers.is_none() && masks.is_none();
                let png = std::sync::Arc::new(if unchanged {
                    crysirror_image::encode_png_quick_pixels(p.width, p.height, &p.rgba)?
                } else {
                    let mut img = ImageSurface {
                        width: p.width,
                        height: p.height,
                        rgba: p.rgba.to_vec(),
                    };
                    if let Some((e, s)) = cloth {
                        s.convert(e, id, usage, &mut img)?;
                    } else {
                        world6::convert_texels(&mut img, usage);
                    }
                    if let Some(op) = active {
                        op.convert(&mut img);
                    }
                    let mut inputs = coverage::BakeMaps::new(id, &p);
                    if let Some((e, g)) = ramp {
                        g.bake(e, &mut img, data, &mut inputs)?;
                        inputs.retain_for(masks.map(|(_, mask)| mask));
                    }
                    if let Some((e, layers)) = layers {
                        layers.bake(e, &mut img, data)?;
                    }
                    if let Some((e, s)) = masks {
                        s.bake(e, &mut img, &mut inputs)?;
                    }
                    drop(inputs);
                    crysirror_image::encode_png_quick(&img)?
                });
                // The host owns the published PNG. Only the embedded GLB
                // builder needs to retain a second copy for repeated use.
                if !embedded {
                    return Ok(png);
                }
                const MAX: usize = 256 << 20;
                let used = images.encoded.values().map(|p| p.capacity()).sum::<usize>();
                if used.saturating_add(png.capacity()) > MAX {
                    images.encoded.clear();
                }
                if png.capacity() <= MAX {
                    images.encoded.insert(shared, png.clone());
                }
                Ok(png)
            };
            Ok(Some(match images.publish.as_mut() {
                Some(publish) => b.image_uri(&key, || {
                    if let Some(uri) = source.as_ref().and_then(|k| publish.uris.get(k))
                        .and_then(std::sync::Weak::upgrade)
                    {
                        let name = uri.to_string();
                        publish.leases.push(uri);
                        return Ok((name, "image/png"));
                    }
                    let uri = (publish.register)(&encode()?)?;
                    if let Some(k) = &source {
                        let lease: std::sync::Arc<str> = uri.as_str().into();
                        publish.uris.insert(k.clone(), std::sync::Arc::downgrade(&lease));
                        publish.leases.push(lease);
                    }
                    Ok((uri, "image/png"))
                })?,
                // Cache the encoded image inside this GLB by both identity and usage.
                None => b.image(&key, || Ok((encode()?.to_vec(), "image/png")))?,
            }))
        };
        let (mut pbr, support) = world6::engine_material(m, &mut image)?;
        gbuffer::apply(&mut pbr, nonmetal);
        if let Some(op) = &graph {
            op.adjust(&mut pbr.base_color_factor);
        }
        if gradient.is_some() && pbr.base_color_texture.is_some() {
            pbr.base_color_factor[..3].copy_from_slice(&factor.unwrap_or([1.; 3]));
        }
        if surface.is_some() && pbr.base_color_texture.is_some() {
            pbr.base_color_factor[..3].fill(1.);
            pbr.occlusion_strength = 1.;
        }
        if eye.is_some() && pbr.base_color_texture.is_some() {
            pbr.base_color_factor = [1.; 4];
        }
        if coverage.is_some() && pbr.base_color_texture.is_some() {
            pbr.base_color_factor[3] = 1.;
            pbr.alpha_cutoff = 0.5;
        }
        if let Some(lm) = geometry.atlas
            && !pbr.unlit && pbr.effect.is_none() && support != ShaderSupport::Skipped
        {
            use super::atlas::Receiver;
            let color = image(&Receiver::texture(lm.color), world6::TexUse::BakedRadiance)?;
            let direction = lm.direction.map(|id| image(&Receiver::texture(id), world6::TexUse::BakedDirection))
                .transpose()?.flatten();
            if let Some(color) = color {
                let mask = match lm.shadowmask.map(|id| image(&Receiver::texture(id), world6::TexUse::BakedShadowMask)).transpose() {
                    Ok(value) => value.flatten(),
                    Err(err) if err.is::<MissingTexture>() => None,
                    Err(err) => return Err(err),
                };
                if lm.direction.is_some() && direction.is_none() {
                    b.dropped(format!("{}: missing lightmap direction", m.name));
                }
                if lm.shadowmask.is_some() && mask.is_none() {
                    b.dropped(format!("{}: missing lightmap shadow mask", m.name));
                }
                if let Err(err) = world6::bind_irradiance_masked(&mut pbr, color, direction, mask, lm.st, true) {
                    b.dropped(format!("{}: {err}", m.name));
                    // Keep the original material and radiance if the extra
                    // texture cannot coexist with independent surface maps.
                    if mask.is_some() && let Err(err) = world6::bind_irradiance(&mut pbr, color, direction, lm.st, true) {
                        b.dropped(format!("{}: {err}", m.name));
                    }
                }
            } else {
                b.dropped(format!("{}: missing lightmap radiance", m.name));
            }
        }
        maps.push(match support {
            ShaderSupport::Skipped => None,
            support => {
                if support == ShaderSupport::Approximated {
                    b.dropped(format!("approximated shader {}", m.shader));
                }
                Some(b.material(&m.name, pbr))
            }
        });
    }
    let mut mesh = Mesh6 {
        name: name.into(),
        ..Mesh6::default()
    };
    mesh.positions = data
        .positions
        .iter()
        .map(|p| geometry.residual.transform_point3(*p).to_array())
        .collect();
    let normal = geometry.residual.inverse().transpose();
    mesh.normals = data
        .normals
        .iter()
        .map(|n| normal.transform_vector3(*n).normalize_or_zero().to_array())
        .collect();
    if data.tangents.len() == data.positions.len() {
        let residual = geometry.residual;
        let sign = residual.determinant().signum();
        mesh.tangents = data.tangents.iter().map(|t| {
            if residual == glam::Mat4::IDENTITY {
                return t.to_array();
            }
            residual.transform_vector3(t.truncate()).normalize_or_zero().extend(t.w * sign).to_array()
        }).collect();
    }
    mesh.uv[0] = data.uv[0].iter().map(|v| [v.x, v.y]).collect();
    if geometry.atlas.is_some() {
        mesh.uv[1] = if data.uv[1].is_empty() {
            mesh.uv[0].clone()
        } else {
            data.uv[1].iter().map(|v| [v.x, v.y]).collect()
        };
    }
    let (start, count) = geometry.batch.unwrap_or((0, data.submeshes.len()));
    let end = start
        .checked_add(count)
        .context("static batch range overflow")?;
    let slices = data
        .submeshes
        .get(start..end)
        .context("static batch submesh range exceeds mesh")?;
    // An all-line/point draw cannot carry the GLB dropped-primitive report
    // because there would be no GLB. Surface the limitation to the renderer.
    if slices.iter().any(|s| !s.indices.is_empty())
        && !slices.iter().any(|s| matches!(s.topology, 0 | 2) && !s.indices.is_empty())
    {
        anyhow::bail!("mesh {name}: no triangle or quad surfaces");
    }
    for (offset, sub) in slices.iter().enumerate() {
        let indices = data.lod_indices(start + offset, geometry.level).context("invalid mesh LOD interval")?;
        if matches!(sub.topology, 0 | 2) {
            ensure!(
                sub.triangles_in(indices).is_some()
                    && indices.iter().all(|i| i
                        .checked_add(sub.base_vertex)
                        .is_some_and(|v| (v as usize) < mesh.positions.len())),
                "mesh {name}: invalid face indices"
            );
        }
        mesh.submeshes.push(SubMesh6 {
            first_index: u32::try_from(mesh.indices.len())?,
            index_count: u32::try_from(indices.len())?,
            topology: sub.topology,
            base_vertex: sub.base_vertex,
        });
        mesh.indices.extend_from_slice(indices);
    }
    let index = match &geometry.rig {
        Some(rig) => super::skin::add_mesh(
            &mut b,
            node,
            &mut mesh,
            &maps,
            rig,
            data,
            geometry.residual,
            pose.context("missing renderer pose")?,
        )?,
        None => b.mesh6(node, &mesh, 0..mesh.submeshes.len(), &maps)?,
    };
    let Some(index) = index else { return Ok(None) };
    if geometry.flip_winding {
        b.flip_winding(index);
    }
    Ok(Some(b.finish()?))
}

// Program draws own the visible material. Its depth-only companion needs
// the same alpha test, UV transform and culling, but no lighting maps.
pub(super) fn shadow_inputs(m: &mut UnityMaterial) -> Result<()> {
    let (pbr, _) = world6::engine_material(m, &mut |_, _| Ok(None))?;
    if pbr.alpha_mode == crysirror_asset::pbr::AlphaMode::Opaque {
        m.textures.clear();
    } else if m.shader_id.is_none() {
        m.textures.retain(|name, _| matches!(name.as_str(),
            "_BaseMap" | "_MainTex" | "_BaseColorMap" | "_AlbedoMap"));
    }
    Ok(())
}

#[test]
fn graph_tint_probe_checks_the_bound_buffer_and_swizzle() {
    // ps_5_0: mov r0.xyz, cb2[11].xyzx
    let read = |swizzle: u32, slot, index| {
        let tokens = [0x50, 8, (6 << 24) | 54, 0x00100072, 0,
            0x00208006 | (swizzle << 4), 2, 11];
        let code = tokens.into_iter().flat_map(u32::to_le_bytes).collect::<Vec<_>>();
        let p = crysirror_dxbc::decode::decode(&code).unwrap();
        reads_rgb_only(&p.instructions, slot, index)
    };
    assert!(read(0x24, 2, 11));
    assert!(!read(0xe4, 2, 11)); // xyzw
    assert!(!read(0x24, 1, 11));
    assert!(!read(0x24, 2, 12));
}

#[test]
fn graph_tint_preserves_texture_cutout_and_explicit_alpha() -> Result<()> {
    use crysirror_asset::pbr::AlphaMode;
    let mut m = UnityMaterial { shader: "Shader Graphs/Fabric".into(), ..Default::default() };
    m.textures.insert("_MainTex".into(), TexEnv {
        texture: PPtr { file_id: 0, path_id: 12 }, offset: [0.; 2], scale: [1.; 2],
    });
    m.floats.insert("_AlphaCutoffEnable".into(), 1.);
    m.floats.insert("_AlphaCutoff".into(), 0.375);
    m.colors.insert("_Color".into(), [0.9, 0.5, 0.2, 0.]);
    for (surface, mode) in [(0., AlphaMode::Mask), (1., AlphaMode::Blend)] {
        m.floats.insert("_SurfaceType".into(), surface);
        for rgb in [false, true] {
            let mut proxy = m.clone();
            map_graph_tint(&mut proxy, || false, || Ok(rgb))?;
            let (p, _) = world6::engine_material(&proxy, &mut |_, _| Ok(Some(7)))?;
            assert_eq!(p.alpha_mode, mode);
            assert_eq!(p.base_color_texture, Some(7));
            assert_eq!(p.alpha_cutoff, 0.375);
            assert_eq!(p.base_color_factor[3], if rgb { 1. } else { 0. });
            assert_eq!(m.color("_Color").unwrap()[3], 0.);
        }
    }
    m.colors.insert("_BaseColor".into(), [1., 1., 1., 0.25]);
    map_graph_tint(&mut m, || false, || panic!("explicit base color must take priority"))?;
    assert_eq!(m.color("_BaseColor").unwrap()[3], 0.25);
    m.colors.insert("_BaseColor".into(), [0.9, 0.9, 0.9, 0.]);
    m.colors.insert("_Color".into(), [0.5, 0.5, 0.5, 1.]);
    map_graph_tint(&mut m, || true, || panic!("opaque tint needs no inspection"))?;
    assert!(m.color("_BaseColor").is_none());
    let (p, _) = world6::engine_material(&m, &mut |_, _| Ok(Some(7)))?;
    assert_eq!(p.base_color_factor[3], 1.);
    assert!((p.base_color_factor[0] - 0.214).abs() < 0.001);
    Ok(())
}

#[test]
fn shadow_proxy_keeps_alpha_uvs_but_not_lighting_maps() {
    let mut m = UnityMaterial { shader: "Standard".into(), ..Default::default() };
    let t = TexEnv { texture: PPtr { file_id: 0, path_id: 12 }, offset: [0.1, 0.3], scale: [2., 3.] };
    m.textures.insert("_MainTex".into(), t.clone());
    m.textures.insert("_BumpMap".into(), t.clone());
    let mut opaque = m.clone();
    shadow_inputs(&mut opaque).unwrap();
    assert!(opaque.textures.is_empty());
    m.floats.insert("_Mode".into(), 1.);
    shadow_inputs(&mut m).unwrap();
    assert_eq!(m.textures.len(), 1);
    assert_eq!(m.textures["_MainTex"], t);
}
