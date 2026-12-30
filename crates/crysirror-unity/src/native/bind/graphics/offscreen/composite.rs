// SPDX-License-Identifier: MPL-2.0
//! Synchronous material blits. Evaluate straight-line D3D11 pixel programs
//! on 2x2 quads so transformed UVs supply the derivatives for mip selection.
//! Validate the whole pass before touching the target. Unsupported programs
//! still take the reported fallback in Graphics.Blit.
use super::*;
use crate::shader::{self, ParamKind, ShaderInfo, SubProgram};
use crysirror_dxbc::{
    Shader,
    decode::{Operand, RegType},
};

const TEMP: usize = 16;
const UV: usize = TEMP;
const OUT: usize = UV + 1;
type Registers = [Vec4; OUT + 1];

#[derive(Clone, Copy)]
enum Arg {
    Literal(Vec4),
    Reg(usize, [u8; 4], bool),
}

impl Arg {
    fn read(self, r: &Registers) -> Vec4 {
        match self {
            Self::Literal(v) => v,
            Self::Reg(i, s, neg) => {
                let v = match s {
                    [0, 1, 2, 3] => r[i],
                    [a, b, c, d] if a == b && a == c && a == d => Vec4::splat(r[i][a as usize]),
                    _ => Vec4::from_array(s.map(|k| r[i][k as usize])),
                };
                if neg { -v } else { v }
            }
        }
    }
    fn new(o: &Operand, constants: &[Vec4]) -> Option<Self> {
        if o.abs {
            return None;
        }
        let s = o.swizzle();
        let v = match o.ty {
            RegType::Input if o.reg() == 1 => return Some(Self::Reg(UV, s, o.neg)),
            RegType::Temp if o.reg() < TEMP as u32 => {
                return Some(Self::Reg(o.reg() as usize, s, o.neg));
            }
            RegType::ConstantBuffer if o.reg() == 0 => {
                *constants.get(o.indices.get(1)?.imm as usize)?
            }
            RegType::Immediate32 if o.imm.len() == 1 => Vec4::splat(f32::from_bits(o.imm[0])),
            RegType::Immediate32 => Vec4::from_array(
                <[u32; 4]>::try_from(o.imm.as_slice())
                    .ok()?
                    .map(f32::from_bits),
            ),
            _ => return None,
        };
        let v = Vec4::from_array(s.map(|k| v[k as usize]));
        Some(Self::Literal(if o.neg { -v } else { v }))
    }
}

#[derive(Clone, Copy)]
struct Dest(usize, u8);
impl Dest {
    fn new(o: &Operand) -> Option<Self> {
        match o.ty {
            RegType::Output if o.reg() == 0 => Some(Self(OUT, o.mask())),
            RegType::Temp if o.reg() < TEMP as u32 => Some(Self(o.reg() as usize, o.mask())),
            _ => None,
        }
    }
    fn write(self, r: &mut Registers, v: Vec4) {
        if self.1 == 15 {
            r[self.0] = v;
            return;
        }
        for k in 0..4 {
            if self.1 & (1 << k) != 0 {
                r[self.0][k] = v[k];
            }
        }
    }
}
#[derive(Clone, Copy)]
enum Op {
    Add,
    And,
    Div,
    Dot2,
    Dot3,
    GreaterEqual,
    Min,
    Less,
    Mad,
    Max,
    Mov,
    Select,
    Mul,
    Sample(usize),
    SinCos(Dest),
}
#[derive(Clone, Copy)]
struct Step {
    op: Op,
    dst: Dest,
    args: [Arg; 3],
    sat: bool,
}

fn compile(pixel: &Shader, ps: &SubProgram, constants: &[Vec4]) -> Option<Vec<Step>> {
    let ins = &pixel.program.instructions;
    if ins.len() > 256 || ins.last()?.opcode != 62 {
        return None;
    }
    let mut steps = vec![];
    let mut written = 0;
    for i in &ins[..ins.len() - 1] {
        if i.offsets.0 != [0; 3]
            || i.operands
                .iter()
                .flat_map(|o| &o.indices)
                .any(|x| x.rel.is_some())
        {
            return None;
        }
        let o = &i.operands;
        let (op, n) = match i.opcode {
            88..=90 | 98 | 101 | 104 | 106 => continue,
            0 => (Op::Add, 2),
            1 => (Op::And, 2),
            14 => (Op::Div, 2),
            15 => (Op::Dot2, 2),
            16 => (Op::Dot3, 2),
            29 => (Op::GreaterEqual, 2),
            49 => (Op::Less, 2),
            50 => (Op::Mad, 3),
            51 => (Op::Min, 2),
            52 => (Op::Max, 2),
            54 => (Op::Mov, 1),
            55 => (Op::Select, 3),
            56 => (Op::Mul, 2),
            69 if o.len() == 4
                && o[2].ty == RegType::Resource
                && o[3].ty == RegType::Sampler
                && o[2].swizzle() == [0, 1, 2, 3] =>
            {
                let slot = ps.textures.iter().position(|t| {
                    t.slot == o[2].reg() && t.sampler == Some(o[3].reg()) && t.dim == 2
                })?;
                (Op::Sample(slot), 1)
            }
            77 if o.len() == 3 && !i.saturate => (Op::SinCos(Dest::new(&o[1])?), 1),
            _ => return None,
        };
        let dst = Dest::new(o.first()?)?;
        let mut args = [Arg::Literal(Vec4::ZERO); 3];
        let start = if i.opcode == 77 { 2 } else { 1 };
        for (a, s) in args.iter_mut().zip(o.get(start..start + n)?) {
            *a = Arg::new(s, constants)?
        }
        if dst.0 == OUT {
            written |= dst.1
        }
        steps.push(Step {
            op,
            dst,
            args,
            sat: i.saturate,
        });
    }
    (written == 15).then_some(steps)
}

enum Input<'a> {
    Solid(Vec4),
    Texture(Sampler<'a>),
}

mod lanes;

#[cfg(test)]
fn quad(steps: &[Step], images: &[Input<'_>], uv: Vec2, delta: Vec2) -> [Vec4; 4] {
    let mut regs = [[Vec4::ZERO; OUT + 1]; 4];
    for (i, r) in regs.iter_mut().enumerate() {
        r[UV] = (uv + delta * Vec2::new((i & 1) as f32, (i >> 1) as f32))
            .extend(0.)
            .extend(0.);
    }
    execute(steps, images, &mut regs);
    regs.map(|r| r[OUT])
}

#[inline]
fn execute(steps: &[Step], images: &[Input<'_>], regs: &mut [Registers; 4]) {
    for &Step {
        op,
        dst,
        args: [a, b, c],
        sat,
    } in steps
    {
        if let Op::Sample(slot) = op {
            let p = regs.each_ref().map(|r| a.read(r).truncate().truncate());
            let dx = (p[1] - p[0]).to_array();
            let dy = (p[2] - p[0]).to_array();
            for (r, coord) in regs.iter_mut().zip(p) {
                let v = match &images[slot] {
                    Input::Solid(v) => *v,
                    Input::Texture(t) => Vec4::from_array(t.sample(coord.to_array(), dx, dy)),
                };
                dst.write(
                    r,
                    if sat {
                        v.max(Vec4::ZERO).min(Vec4::ONE)
                    } else {
                        v
                    },
                );
            }
            continue;
        }
        for r in regs.iter_mut() {
            let x = a.read(r);
            let v = match op {
                Op::Add => x + b.read(r),
                Op::And => {
                    let y = b.read(r);
                    Vec4::from_array(std::array::from_fn(|k| {
                        f32::from_bits(x[k].to_bits() & y[k].to_bits())
                    }))
                }
                Op::Dot3 => Vec4::splat(x.truncate().dot(b.read(r).truncate())),
                Op::GreaterEqual => Vec4::select(
                    x.cmpge(b.read(r)),
                    Vec4::splat(f32::from_bits(u32::MAX)),
                    Vec4::ZERO,
                ),
                Op::Min => x.min(b.read(r)),
                Op::Div => x / b.read(r),
                Op::Dot2 => {
                    Vec4::splat(x.truncate().truncate().dot(b.read(r).truncate().truncate()))
                }
                Op::Less => Vec4::select(
                    x.cmplt(b.read(r)),
                    Vec4::splat(f32::from_bits(u32::MAX)),
                    Vec4::ZERO,
                ),
                Op::Mad => x.mul_add(b.read(r), c.read(r)),
                Op::Max => x.max(b.read(r)),
                Op::Mov => x,
                Op::Select => {
                    let y = b.read(r);
                    let z = c.read(r);
                    Vec4::from_array(std::array::from_fn(|k| {
                        if x[k].to_bits() != 0 { y[k] } else { z[k] }
                    }))
                }
                Op::Mul => x * b.read(r),
                Op::SinCos(cos) => {
                    cos.write(r, Vec4::from_array(x.to_array().map(f32::cos)));
                    Vec4::from_array(x.to_array().map(f32::sin))
                }
                Op::Sample(_) => unreachable!(),
            };
            dst.write(
                r,
                if sat {
                    v.max(Vec4::ZERO).min(Vec4::ONE)
                } else {
                    v
                },
            );
        }
    }
}

mod specialize;

fn uniforms(
    info: &ShaderInfo,
    ps: &SubProgram,
    m: &MaterialData,
    linear: bool,
) -> Option<Vec<Vec4>> {
    let [buf] = ps.buffers.as_slice() else {
        return None;
    };
    if buf.slot != 0 || buf.name != "$Globals" || buf.size > 65536 || !ps.loose.is_empty() {
        return None;
    }
    let mut constants = vec![Vec4::ZERO; buf.size.div_ceil(16) as usize];
    for p in &buf.params {
        let ParamKind::Vector { dim } = p.kind else {
            return None;
        };
        if p.array != 0 || !matches!(p.ty, 0 | 3) || p.offset % 4 != 0 || !(1..=4).contains(&dim) {
            return None;
        }
        let n = &p.name;
        let prop = info.properties.iter().find(|v| v.name == *n);
        let mut value = if let Some(base) = n.strip_suffix("_ST") {
            m.textures.get(base).map_or(Vec4::new(1., 1., 0., 0.), |t| {
                Vec4::new(t.scale.x, t.scale.y, t.offset.x, t.offset.y)
            })
        } else if let Some(c) = m.colors.get(n) {
            *c
        } else if let Some(f) = m.floats.get(n) {
            Vec4::splat(*f)
        } else {
            Vec4::from_array(prop?.default)
        };
        if linear
            && prop.is_some_and(|v| {
                v.ty == 0 || v.flags & 8 != 0 || v.attributes.iter().any(|s| s == "Gamma")
            })
        {
            for k in 0..3 {
                value[k] = crate::native::render::static_world::project_color(value[k], true)
            }
        }
        let start = (p.offset % 16 / 4) as usize;
        let out = constants.get_mut((p.offset / 16) as usize)?;
        if start + dim as usize > 4 {
            return None;
        }
        for k in 0..dim as usize {
            out[start + k] = value[k]
        }
    }
    Some(constants)
}

// Only the object-to-world / view-projection quad vertex stage with an
// unmodified TEXCOORD0 is compatible with the screen-space raster below.
fn passthrough(v: &Shader) -> bool {
    let ins = &v.program.instructions;
    // Additional COLOR declarations can shift the TEXCOORD input. Match
    // the signature, and allow only extra MOVs that leave o1.xy untouched.
    let Some(start) = ins.iter().position(|i| i.opcode == 104) else { return false };
    if !ins[..start].iter().all(|i| matches!(i.opcode, 89 | 95 | 101 | 103))
        || !ins[start..].iter().take(9).map(|i| i.opcode)
            .eq([104, 56, 50, 50, 0, 56, 50, 50, 50])
        || ins.last().is_none_or(|i| i.opcode != 62)
        || ins.len() < start + 11
    {
        return false;
    }
    let uv = &ins[start + 9];
    if uv.opcode != 54 || uv.saturate || !ins[start+10..ins.len()-1].iter().all(|i| {
        i.opcode == 54 && i.operands.first().is_some_and(|o| {
            o.ty == RegType::Output && (o.reg() > 1 || (o.reg() == 1 && o.mask() & 3 == 0))
        })
    }) {
        return false;
    }
    let [dst, src] = uv.operands.as_slice() else { return false };
    v.inputs
        .iter()
        .any(|i| i.register == src.reg() && i.semantic == "TEXCOORD" && i.index == 0)
        && dst.ty == RegType::Output
        && dst.reg() == 1
        && dst.mask() == 3
        && src.ty == RegType::Input
        && src.swizzle()[..2] == [0, 1]
        && !src.abs
        && !src.neg
}

fn prepare_pass(
    info: &ShaderInfo,
    m: &MaterialData,
    linear: bool,
    load: impl FnOnce() -> Option<shader::ProgramBlob>,
) -> Option<(SubProgram, Vec<Step>, bool)> {
    let [pass] = info.sub_shaders.first()?.passes.as_slice() else {
        return None;
    };
    if pass.kind != 0 || pass.extra_stages {
        return None;
    }
    let b = pass.state.blend.first()?;
    let value = |n: &str| m.floats.get(n).copied();
    let blend = match (b.src.resolve(&value), b.dst.resolve(&value)) {
        (1., 0.) => false,
        (5., 10.) => true,
        _ => return None,
    };
    if b.op.resolve(&value) != 0.
        || b.op_alpha.resolve(&value) != 0.
        || b.src_alpha.resolve(&value) != b.src.resolve(&value)
        || b.dst_alpha.resolve(&value) != b.dst.resolve(&value)
        || b.mask.resolve(&value) != 15.
        || pass.state.separate_blend
    {
        return None;
    }
    let blob = load()?;
    let keys = m.keywords.iter().cloned().collect();
    let vs = shader::select(&pass.vertex, &keys)?.resolved(&blob).ok()?;
    let vertex = Shader::parse(shader::program(&blob, vs.blob_index).ok()?).ok()?;
    if !passthrough(&vertex) {
        return None;
    }
    let ps = pass
        .fragment
        .iter()
        .find(|p| p.tier == vs.tier && p.keywords == vs.keywords)
        .or_else(|| shader::select(&pass.fragment, &vs.keywords))?
        .resolved_d3d11(&blob)
        .ok()?;
    if ps.textures.is_empty() || ps.textures.len() > 16 || !ps.resources.is_empty() {
        return None;
    }
    let pixel = Shader::parse(shader::program(&blob, ps.blob_index).ok()?).ok()?;
    // The inter-stage semantic index can differ from the quad's input UV0.
    // Match the actual VS output carrying that UV to the sole live PS input.
    let mut live = pixel.inputs.iter().filter(|i| i.used != 0);
    let uv = live.next()?;
    if live.next().is_some()
        || uv.register != 1
        || uv.semantic != "TEXCOORD"
        || uv.used != 3
        || !vertex.outputs.iter().any(|o| {
            o.register == 1 && o.semantic == uv.semantic && o.index == uv.index && o.mask & 3 == 3
        })
    {
        return None;
    }
    let constants = uniforms(info, &ps, m, linear)?;
    let ops = compile(&pixel, &ps, &constants)?;
    Some((ps, ops, blend))
}

fn encode_byte(v: Vec4, k: usize, encode: bool) -> u8 {
    if encode && k < 3 {
        crysirror_image::color::linear_to_srgb8(v[k])
    } else {
        (v[k].clamp(0., 1.) * 255.).round() as u8
    }
}

fn paint(
    output: &mut [u8],
    width: usize,
    height: usize,
    steps: &[Step],
    inputs: &[Input<'_>],
    encode: bool,
    blend: bool,
) {
    // A fully folded pass has no texture or coordinate dependency. Evaluate
    // masked writes once, including saturation. Blending still needs each
    // original destination pixel.
    let solid = if steps.iter().all(|step| matches!((step.op, step.args[0]), (Op::Mov, Arg::Literal(_)))) {
        let mut regs = [[Vec4::ZERO; OUT + 1]; 4];
        execute(steps, inputs, &mut regs);
        Some(regs[0][OUT])
    } else {
        None
    };
    if let Some(value) = solid && !blend {
        let bytes: [u8; 4] = std::array::from_fn(|k| encode_byte(value, k, encode));
        for pixel in output.chunks_exact_mut(4) {
            pixel.copy_from_slice(&bytes);
        }
        return;
    }
    let delta = Vec2::new(1. / width as f32, -1. / height as f32);
    // Give each band an integral number of quads, including helper lanes
    // outside the target on its last odd row or column.
    super::super::weather::bands(output, 2 * width, 8192, |start, lines| {
        for (pair, rows) in lines.chunks_mut(8 * width).enumerate() {
            let y = 2 * (start + pair);
            for x in (0..width).step_by(2 * lanes::N) {
                let origins = std::array::from_fn(|j| {
                    Vec2::new((x + j * 2) as f32 + 0.5, y as f32 + 0.5) * delta + Vec2::Y
                });
                let strip = match solid {
                    Some(v) => [[v; 4]; lanes::N],
                    None => lanes::strip(steps, inputs, origins, delta),
                };
                for (pixel, v) in strip.into_iter().flatten().enumerate() {
                    let lane = pixel % 4;
                    let col = x + (pixel / 4) * 2 + (lane & 1);
                    if col >= width || y + (lane >> 1) >= height {
                        continue;
                    }
                    let index = 4 * ((lane >> 1) * width + col);
                    // Blend SrcAlpha OneMinusSrcAlpha applies to alpha too.
                    // Decode destination RGB only for an sRGB render target.
                    let v = if blend {
                        let old = Vec4::from_array(std::array::from_fn(|k| {
                            let b = rows[index + k];
                            if encode && k < 3 {
                                crysirror_image::color::srgb8_to_linear(b)
                            } else {
                                b as f32 / 255.
                            }
                        }));
                        old.lerp(v, v.w.clamp(0., 1.))
                    } else {
                        v
                    };
                    for k in 0..4 {
                        rows[index + k] = encode_byte(v, k, encode);
                    }
                }
            }
        }
    })
}

// Quad rasterization has exact UV gradients for power-of-two targets.
// A transformed lookup or two-level interpolation still needs the chain.
fn fixed_level(src: [u32; 2], dst: [u32; 2], count: i32, bias: f32, filter: Filter) -> Option<i32> {
    if count <= 1 || !bias.is_finite() || !dst.iter().all(|n| n.is_power_of_two()) {
        return None;
    }
    let dx = src[0] as f32 / dst[0] as f32;
    let dy = src[1] as f32 / dst[1] as f32;
    let lod = (0.5 * (dx * dx).max(dy * dy).log2() + bias).clamp(0., (count - 1) as f32);
    (filter != Filter::Trilinear || lod.fract() == 0.).then_some(lod.round() as i32)
}

fn blit_texture(e: &Engine, id: i32, dst: [u32; 2], steps: &[Step], slot: usize) -> R<Texture> {
    let direct = steps.iter().all(|s| {
        !matches!(s.op, Op::Sample(i) if i == slot)
            || matches!(s.args[0], Arg::Reg(UV, [0, 1, _, _], false))
    });
    let count = material::mips::count(e, id)?;
    if direct && count > 1 {
        let (sw, sh) = material::texture_size(e, id)?;
        validate_mips(sw as u32, sh as u32, count.into())?;
        let (wrap, filter, bias, srgb) = sampling(e, id)?;
        if let Some(level) = fixed_level([sw as u32, sh as u32], dst, count, bias, filter) {
            let p = super::sampled_level(e, id, level)?;
            return Ok(Texture {
                levels: Levels::Single(p),
                wrap, filter, bias: 0., srgb, bottom_up: false,
                border: e.gfx()?.texture_borders.get(&id).copied(),
            });
        }
    }
    texture(e, Some(id))
}

/// All fallible pass translation and texture reads precede painting. Workers
/// only access the captured inputs and their own disjoint output bands. Reuse
/// the target allocation unless an input or a previous draw still owns it.
fn paint_target(
    target: &mut Pixels,
    steps: &[Step],
    inputs: &[Input<'_>],
    encode: bool,
    blend: bool,
) -> R<()> {
    let (w, h) = (target.width, target.height);
    if target.rgba.len() != crysirror_image::rgba_len(w, h).map_err(anyhow_err)? {
        return Err(host("invalid material blit target size"));
    }
    let program = specialize::for_inputs(steps, inputs);
    paint(Arc::make_mut(&mut target.rgba), w as usize, h as usize, &program, inputs, encode, blend);
    Ok(())
}

fn paint_planes(
    surface: &mut rendertexture::msaa::Surface, steps: &[Step], inputs: &[Input<'_>],
    encode: bool, blend: bool,
) -> R<()> {
    if blend {
        for plane in &mut surface.planes {
            paint_target(plane, steps, inputs, encode, true)?;
        }
    } else {
        // Pixel-frequency full overwrite: all samples receive one result.
        let (first, rest) = surface.planes.split_first_mut().ok_or_else(|| host("empty MSAA target"))?;
        paint_target(first, steps, inputs, encode, false)?;
        rest.fill(first.clone());
    }
    Ok(())
}

pub(in crate::native::bind::graphics) fn try_blit(
    e: &Engine,
    vm: &mut Runtime,
    src: Option<i32>,
    mat: Option<i32>,
    dst: Option<i32>,
    pass: i32,
) -> R<bool> {
    let (Some(mat), Some(dst), -1 | 0) = (mat, dst, pass) else {
        return Ok(false);
    };
    let m = material::material(e, vm, mat)?;
    let Some(sid) = m.shader else {
        return Ok(false);
    };
    let Ok(info) = material::shader_info(e, sid) else {
        return Ok(false);
    };
    let linear = e.settings()?.quality.color_space == 1;
    let Some((ps, steps, blend)) = prepare_pass(&info, &m, linear, || {
        props::with_fields(e, sid, |f, _| shader::d3d11_blob(f)).ok()?.ok()
    }) else {
        return Ok(false);
    };
    rendertexture::ensure_pixels(e, dst)?;
    let (w, h) = {
        let g = e.gfx()?;
        let Some(p) = g.textures.get(&dst) else {
            return Ok(false);
        };
        (p.width, p.height)
    };
    if w == 0 || h == 0 {
        return Ok(false);
    }
    let mut textures = Vec::new();
    for (slot, t) in ps.textures.iter().enumerate() {
        let source = src
            .filter(|_| t.name == "_MainTex")
            .or_else(|| m.textures.get(&t.name)?.texture);
        textures.push(source.map(|id| blit_texture(e, id, [w, h], &steps, slot)).transpose()?);
    }
    let mut inputs = vec![];
    for (binding, t) in ps.textures.iter().zip(&textures) {
        inputs.push(if let Some(t) = t {
            Input::Texture(t.sampler()?)
        } else {
            let default = info
                .texture_defaults
                .get(&binding.name)
                .map_or("gray", String::as_str);
            Input::Solid(Vec4::from_array(shader::default_texture_value(default)))
        });
    }
    let encode = sampling(e, dst)?.3;
    let auto = rendertexture::auto_mips(e, dst)?;
    let n = rendertexture::msaa::count(e, dst)?;
    let keep_samples = n > 1 && rendertexture::msaa::bind_samples(e, dst)?;
    let mut graphics = e.gfx()?;
    let gfx = &mut *graphics;
    let target = gfx.textures.get_mut(&dst).ok_or_else(|| host("missing material blit target"))?;
    if (target.width, target.height) != (w, h) {
        return Err(host("material blit target changed during preparation"));
    }
    if let Some(surface) = gfx.offscreen_samples.get_mut(&dst) {
        surface.check(target, n)?;
        paint_planes(surface, &steps, &inputs, encode, blend)?;
        if keep_samples {
            gfx.texture_updated(dst);
            return Ok(true);
        }
        if blend {
            surface.resolve(target, encode);
        } else {
            target.rgba = surface.planes[0].rgba.clone();
        }
    } else {
        paint_target(target, &steps, &inputs, encode, blend)?;
    }
    gfx.share_first_blit(dst);
    let revision = gfx.revision();
    gfx.textures.get_mut(&dst).unwrap().revision = revision;
    if let Some(surface) = gfx.offscreen_samples.get_mut(&dst) {
        surface.revision = revision;
    }
    if auto {
        gfx.mip_chains.remove(&dst);
    }
    gfx.texture_updated(dst);
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blit_reuses_only_unshared_targets_and_preserves_prior_draws() {
        let mut target = Pixels { width: 3, height: 1, rgba: vec![0; 12].into(), revision: 0 };
        let color = |v| [Step {
            op: Op::Mov, dst: Dest(OUT, 15),
            args: [Arg::Literal(v); 3], sat: false,
        }];
        let original = target.rgba.as_ptr();
        paint_target(&mut target, &color(Vec4::X), &[], false, false).unwrap();
        assert_eq!(target.rgba.as_ptr(), original);
        let published = target.rgba.clone();
        paint_target(&mut target, &color(Vec4::new(0., 0., 1., 0.5)), &[], false, true).unwrap();
        assert!(!Arc::ptr_eq(&target.rgba, &published));
        assert_eq!(&*published, &[255, 0, 0, 0].repeat(3));
        assert_eq!(&*target.rgba, &[128, 0, 128, 64].repeat(3));
        let before = target.rgba.clone();
        target.width = 4;
        assert!(paint_target(&mut target, &color(Vec4::ONE), &[], false, false).is_err());
        assert!(Arc::ptr_eq(&target.rgba, &before));
    }

    #[test]
    fn blit_blends_each_sample_before_resolve_and_shares_only_overwrites() {
        let plane = |v: u8| Pixels { width: 1, height: 1, rgba: vec![v,0,0,0].into(),revision:0 };
        let mut ms = rendertexture::msaa::Surface { planes:vec![plane(255),plane(0)],revision:0 };
        let steps = [Step {op:Op::Mov, dst: Dest(OUT,15),
            args:[Arg::Literal(Vec4::new(0.,0.,1.,0.5));3],sat:false}];
        paint_planes(&mut ms, &steps, &[], false, true).unwrap();
        assert_eq!(&*ms.planes[0].rgba, &[128,0,128,64]);
        assert_eq!(&*ms.planes[1].rgba, &[0,0,128,64]);
        let mut p = plane(0);
        ms.resolve(&mut p,false);
        assert_eq!(&*p.rgba, &[64,0,128,64]);
        paint_planes(&mut ms, &steps,&[],false,false).unwrap();
        assert!(Arc::ptr_eq(&ms.planes[0].rgba,&ms.planes[1].rgba));
    }

    #[test]
    fn blit_fixed_level_respects_bias_and_trilinear_pairs() {
        let lod = |w, bias, filter| fixed_level([4096, 2048], [w, 1024], 13, bias, filter);
        assert_eq!(lod(1024, 0., Filter::Trilinear), Some(2));
        assert_eq!(lod(1024, -0.25, Filter::Trilinear), None);
        assert_eq!(lod(1024, -0.25, Filter::Bilinear), Some(2));
        assert_eq!(lod(1024, -5., Filter::Point), Some(0));
        assert_eq!(lod(1023, 0., Filter::Point), None);
    }

    #[test]
    fn blit_predicate_masks_and_three_channel_dot() {
        let val = Arg::Literal;
        let reg = Arg::Reg(0, [0, 1, 2, 3], false);
        let step = |op, dst, a, b| Step {
            op, dst, args: [a, b, val(Vec4::ZERO)], sat: false,
        };
        let steps = [
            step(Op::GreaterEqual, Dest(0, 15), val(Vec4::new(2., 1., 0., f32::NAN)), val(Vec4::ONE)),
            step(Op::And, Dest(0, 15), reg, val(Vec4::new(0.25, 0.75, 1., 1.))),
            step(Op::Min, Dest(OUT, 15), reg, val(Vec4::splat(0.5))),
            step(Op::Dot3, Dest(OUT, 8), reg, val(Vec4::new(1., 0.5, 1., 1.))),
        ];
        for p in quad(&steps, &[], Vec2::ZERO, Vec2::ONE) {
            assert_eq!(p, Vec4::new(0.25, 0.5, 0., 0.625));
        }
    }

    #[test]
    #[ignore = "set UNITY_DATA, UNITY_QA_STATE, UNITY_BLIT_SHADERS"]
    fn installed_material_blit_programs() -> anyhow::Result<()> {
        use crate::native::assets::{Files, Source};
        use anyhow::Context;
        use crysirror_core::state::ClientId;
        let data = std::path::PathBuf::from(std::env::var("UNITY_DATA")?);
        let qa = std::path::PathBuf::from(std::env::var("UNITY_QA_STATE")?);
        let mut vfs = crysirror_runtime::vfs::DiskVfs::new(data.parent().context("game root")?, &qa)?;
        let client = ClientId(1);
        vfs.register(client, "unity", "material-blit")?;
        let storage = vfs.storage(client)?;
        let dir = data.file_name().and_then(|n| n.to_str()).context("data dir")?;
        let trees = crate::native::trees::build(&*storage, dir, &|| Ok(()), &mut Vec::new())?;
        let mut files = Files::new(storage.clone(), dir, trees);
        let mut sources = vec![files.player_file("globalgamemanagers.assets")?];
        if let Ok(bundles) = std::env::var("UNITY_BUNDLES") {
            for path in bundles.split(',') {
                use crysirror_core::path::{Mount, VfsPath};
                let path = VfsPath::new(Mount::Asset, path)?;
                let bundle = crate::bundle::Bundle::open(storage.open_asset(&path)?)?;
                let index = files.open_bundle(&path, bundle)?;
                sources.extend_from_slice(&files.bundles[index].files);
            }
        }
        for name in std::env::var("UNITY_BLIT_SHADERS")?.split(',') {
            let source = sources.iter().find_map(|&file| {
                files.fallback_shader(file, name).map(|path_id| Source { file, path_id })
            }).with_context(|| format!("shader not found: {name}"))?;
            let fields = files.decode(source)?;
            let info = ShaderInfo::decode(&fields)?;
            let (ps, steps, _) = prepare_pass(&info, &MaterialData::default(), true,
                || shader::d3d11_blob(&fields).ok()).with_context(|| format!("unsupported {name}"))?;
            let images: Vec<_> = ps.textures.iter().map(|_| Input::Solid(Vec4::splat(0.5))).collect();
            // Check uniforms and mixed texture inputs against the original
            // interpreter, including nonuniform coordinates and edge samples.
            let levels = [ImageSurface {
                width: 4, height: 4, rgba: (0..64u8).map(|i| i.wrapping_mul(73)).collect(),
            }];
            for mode in 0..3 {
                let inputs: Vec<_> = (0..ps.textures.len()).map(|i| {
                    if mode == 0 || (mode == 1 && i % 2 == 0) {
                        Input::Solid(Vec4::new(0.125, 0.75, 0.25, 1.))
                    } else {
                        Input::Texture(Sampler::new(&levels).unwrap())
                    }
                }).collect();
                let optimized = specialize::for_inputs(&steps, &inputs);
                eprintln!("blit {name} mode {mode}: {} -> {} ops", steps.len(), optimized.len());
                for i in 0..24 {
                    let uv = Vec2::new(i as f32/19., (i*7%23) as f32/21.);
                    let delta = Vec2::new(0.0625, -0.03125);
                    let bits = |v: Vec4| v.to_array().map(f32::to_bits);
                    assert_eq!(quad(&steps, &inputs, uv, delta).map(bits),
                        quad(&optimized, &inputs, uv, delta).map(bits), "{name} mode {mode}");
                    let origins = std::array::from_fn(|j| uv + Vec2::X * (delta.x * (2*j) as f32));
                    let result = lanes::strip(&optimized, &inputs, origins, delta);
                    for (origin, actual) in origins.into_iter().zip(result) {
                        assert_eq!(quad(&steps, &inputs, origin, delta).map(bits),
                            actual.map(bits), "{name} mode {mode} at {origin}");
                    }
                }
                if std::env::var_os("UNITY_BLIT_BENCH").is_some() {
                    lanes::compare_cost(&optimized, &inputs);
                }
            }
            for pixel in quad(&steps, &images, Vec2::splat(0.5), Vec2::splat(0.01)) {
                assert!(pixel.is_finite(), "{name}: {pixel:?}");
            }
        }
        Ok(())
    }

    #[test]
    fn mask_blit_tints_rgb_preserves_alpha_and_odd_edges() {
        let zero = Arg::Literal(Vec4::ZERO);
        let steps = [
            Step {
                op: Op::Sample(0),
                dst: Dest(0, 15),
                args: [Arg::Reg(UV, [0, 1, 2, 3], false), zero, zero],
                sat: false,
            },
            Step {
                op: Op::Mad,
                dst: Dest(OUT, 7),
                args: [
                    Arg::Reg(0, [0; 4], false),
                    Arg::Literal(Vec4::new(0.8, 0.2, -0.5, 0.)),
                    Arg::Literal(Vec4::new(0.3, 0.1, 0.8, 0.)),
                ],
                sat: true,
            },
            Step {
                op: Op::Mov,
                dst: Dest(OUT, 8),
                args: [Arg::Reg(0, [3; 4], false), zero, zero],
                sat: false,
            },
        ];
        let image = [ImageSurface {
            width: 3,
            height: 3,
            rgba: (0..9u8)
                .flat_map(|i| [if i < 4 { 255 } else { 0 }, 0, 0, i])
                .collect(),
        }];
        let mut sampler = Sampler::new(&image).unwrap();
        sampler.filter = Filter::Point;
        let mut bytes = [0; 36];
        paint(
            &mut bytes,
            3,
            3,
            &steps,
            &[Input::Texture(sampler)],
            false,
            false,
        );
        for (i, px) in bytes.chunks_exact(4).enumerate() {
            assert_eq!(
                &px[..3],
                if i < 4 {
                    &[255, 77, 77]
                } else {
                    &[77, 26, 204]
                }
            );
            assert_eq!(px[3], i as u8);
        }
    }

    #[test]
    fn blit_blends_over_existing_target_in_the_correct_color_space() {
        let steps = [Step {
            op: Op::Mov,
            dst: Dest(OUT, 15),
            args: [Arg::Literal(Vec4::new(1., 0., 0., 0.5)); 3],
            sat: false,
        }];
        for (encode, expected) in [(false, 128), (true, 188)] {
            let mut bytes = [0, 0, 255, 255];
            paint(&mut bytes, 1, 1, &steps, &[], encode, true);
            assert_eq!(bytes, [expected, 0, expected, 191]);
        }
    }
}
