// SPDX-License-Identifier: MPL-2.0
//! Unity's serialized resource tables map property names to DXBC slots.
//! Work on private snapshots; missing bindings and unsupported instructions
//! cannot leak partially written results into a managed or mesh buffer.
use super::kernel::{name, platform, record, select, table};
use super::*;
use crate::native::bind::rendertexture;
use crate::managed::{Fields, Value as M};
use crysirror_dxbc::compute as cs;

pub(in crate::native::bind) mod material_params;

#[cfg(test)]
mod comparison_tests;
#[cfg(test)]
mod indirect_tests;
#[cfg(test)]
mod parameter_tests;

pub(super) fn groups(e: &Engine, vm: &mut Runtime, a: &[Value]) -> R<[u32; 3]> {
    match a {
        [_, _, x, y, z] => Ok([index(x)? as u32, index(y)? as u32, index(z)? as u32]),
        [_, _, value, offset] => {
            let b = lookup(e, vm, value)?;
            indirect_groups(vm, b, index(offset)?)
        }
        _ => Err(host("invalid Dispatch arguments")),
    }
}

// ComputeBufferType and GraphicsBuffer.Target both reserve bit 8 for
// IndirectArguments. argsOffset addresses a uint3 in bytes, even when the
// buffer stride covers multiple words and CopyCount supplied only its X.
pub(super) fn indirect_address(b: Buffer, offset: usize) -> R<usize> {
    if b.kind & 0x100 == 0 {
        return Err(host("dispatch requires an IndirectArguments buffer"));
    }
    if offset % 4 != 0 {
        return Err(host("unaligned indirect dispatch arguments"));
    }
    range(b, offset, 12)
}

fn indirect_groups(vm: &mut Runtime, b: Buffer, offset: usize) -> R<[u32; 3]> {
    let bytes = vm.read_native(indirect_address(b, offset)?, 12)?;
    Ok(std::array::from_fn(|i| {
        u32::from_le_bytes(bytes.as_chunks::<4>().0[i])
    }))
}

fn number(f: &Fields, key: &str) -> R<usize> {
    f.int(key)
        .and_then(|v| v.try_into().ok())
        .ok_or_else(|| host(format!("missing or invalid {key}")))
}
fn slot(f: &Fields) -> R<u32> {
    u32::try_from(number(f, "bindPoint")?).map_err(|_| host("invalid slot"))
}
fn label(f: &Fields) -> R<&str> {
    name(f).ok_or_else(|| host("missing resource name"))
}

fn sampler(filter: i64, u: i64, v: i64, w: i64) -> R<cs::Sampler> {
    use cs::{AddressMode, Filter};
    let filter = match filter {
        0 => Filter::Point,
        1 => Filter::Bilinear,
        2 => Filter::Trilinear,
        _ => return Err(host("invalid compute texture filter")),
    };
    let address = |mode| match mode {
        0 => Ok(AddressMode::Repeat),
        1 => Ok(AddressMode::Clamp),
        2 => Ok(AddressMode::Mirror),
        3 => Ok(AddressMode::MirrorOnce),
        _ => Err(host("invalid compute texture address mode")),
    };
    Ok(cs::Sampler {
        filter,
        u: address(u)?,
        v: address(v)?,
        w: address(w)?,
    })
}

// D3D11 player kernels use the reversed depth convention advertised by
// SystemInfo and produced by the RenderTexture shader view.
const DEPTH_COMPARE: cs::Comparison = cs::Comparison::GreaterEqual;

pub(super) fn inline_sampler(bits: i64) -> R<(cs::Sampler, Option<cs::Comparison>)> {
    // Filter, U, V and W occupy two bits each. Bit 8 is Compare.
    if !(0..=0x1ff).contains(&bits) {
        return Err(host("unsupported compute sampler flags"));
    }
    let state = sampler(bits & 3, (bits >> 2) & 3, (bits >> 4) & 3, (bits >> 6) & 3)?;
    Ok((state, (bits & 0x100 != 0).then_some(DEPTH_COMPARE)))
}

pub(in crate::native::bind) struct Kernel {
    samplers: BTreeMap<u32, cs::Sampler>,
    comparisons: BTreeMap<u32, cs::Comparison>,
    texture_samplers: BTreeMap<u32, u32>,
    pub(in crate::native::bind) program: crysirror_dxbc::Program,
    pub(in crate::native::bind) cb: Vec<(u32, Fields)>,
    pub(in crate::native::bind) views: Vec<(bool, u32, String)>,
    typed_buffers: BTreeSet<u32>,
    images: Vec<(bool, u32, String, i64)>,
}

pub(super) fn load(f: &Fields, k: usize, local: &[String], global: &[String]) -> R<Kernel> {
    let p = platform(f).ok_or_else(|| host("compute platform"))?;
    let parent = table(f)
        .and_then(|a| a.get(k))
        .and_then(record)
        .ok_or_else(|| host("missing kernel"))?;
    let v = select(parent, local, global).ok_or_else(|| host("missing kernel variant"))?;
    let Some(M::Bytes(code)) = v.get("code") else {
        return Err(host("missing kernel code"));
    };
    let start = code
        .windows(4)
        .position(|x| x == b"DXBC")
        .ok_or_else(|| host("expected DXBC kernel"))?;
    let program = crysirror_dxbc::Shader::parse(&code[start..])
        .map_err(|err| host(err.to_string()))?
        .program;
    let mut samplers = BTreeMap::new();
    let mut comparisons = BTreeMap::new();
    let mut texture_samplers = BTreeMap::new();
    let mut linked_samplers = BTreeSet::new();
    for row in v.array("builtinSamplers").unwrap_or_default() {
        let r = record(row).ok_or_else(|| host("invalid compute sampler"))?;
        let (state, comparison) = inline_sampler(
            r.int("sampler")
                .ok_or_else(|| host("missing sampler state"))?,
        )?;
        let index = slot(r)?;
        if let Some(compare) = comparison {
            comparisons.insert(index, compare);
        }
        if samplers.insert(index, state).is_some() {
            return Err(host("duplicate inline sampler"));
        }
    }
    let mut views = vec![];
    let mut typed_buffers = BTreeSet::new();
    let mut images = Vec::new();
    for (out, key) in [
        (false, "textures"),
        (false, "inBuffers"),
        (true, "outBuffers"),
    ] {
        for row in v.array(key).unwrap_or_default() {
            let r = record(row).ok_or_else(|| host("buffer binding"))?;
            // Unity serializes writable textures in outBuffers alongside
            // structured buffers. Check the DXBC declaration for that slot.
            let slot = slot(r)?;
            let typed = program.instructions.iter().find(|i| {
                i.opcode == if out { 156 } else { 88 }
                    && i.operands.first().is_some_and(|v| v.reg() == slot)
            });
            // RESOURCE_DIMENSION_BUFFER in dcl_uav_typed is a buffer,
            // not a texture. DXBC validates the UAV register and return type.
            if out && typed.is_some_and(|i| i.controls & 31 == 1) {
                typed_buffers.insert(slot);
                views.push((out, slot, label(r)?.to_owned()));
            } else if let Some(decl) = typed {
                // TextureDimension and D3D_RESOURCE_DIMENSION use different
                // numbers. An array of one slice still needs an array SRV.
                // The actual MS count comes from the bound texture.
                let dim = match decl.controls & 31 {
                    3 => 2,
                    4 if !out => 2,
                    5 => 3,
                    6 if !out => 4,
                    8 => 5,
                    9 if !out => 5,
                    10 if !out => 6,
                    _ => return Err(host("unsupported compute texture declaration")),
                };
                if r.int("texDimension") != Some(dim) {
                    return Err(host(format!("compute texture dimension mismatch for {}", label(r)?)));
                }
                if !out && let Some(index) = r.int("samplerBindPoint").filter(|&n| n >= 0) {
                    let index = u32::try_from(index).map_err(|_| host("invalid texture sampler slot"))?;
                    if samplers.contains_key(&index) || !linked_samplers.insert(index) {
                        return Err(host(format!("conflicting compute sampler slot s{index}")));
                    }
                    texture_samplers.insert(slot, index);
                }
                images.push((out, slot, label(r)?.to_owned(), dim));
            } else if key == "textures" {
                return Err(host("unsupported compute texture declaration"));
            } else {
                views.push((out, slot, label(r)?.to_owned()));
            }
        }
    }
    // Before any user bindings exist each declared sN needs one provider.
    // An inline sampler already specifies comparison. A linked texture
    // supplies filtering/addressing at dispatch and inherits comparison
    // from dcl_sampler. The associated tN need not have the same index.
    for decl in program.instructions.iter().filter(|i| i.opcode == 90) {
        let index = decl.operands.first().ok_or_else(|| host("missing sampler register"))?.reg();
        if linked_samplers.contains(&index) {
            if decl.controls == 1 {
                comparisons.insert(index, DEPTH_COMPARE);
            }
        } else if !samplers.contains_key(&index) || comparisons.contains_key(&index) != (decl.controls == 1) {
            return Err(host(format!("missing or incompatible compute sampler s{index}")));
        }
    }
    let mut cb = vec![];
    let desc = p.array("constantBuffers").unwrap_or_default();
    for (i, r) in v.array("cbs").unwrap_or_default().iter().enumerate() {
        let r = record(r).ok_or_else(|| host("constant binding"))?;
        let key = label(r)?;
        let layout = if let Some(indices) = v.array("cbVariantIndices").filter(|a| !a.is_empty()) {
            let Some(M::Int(index)) = indices.get(i) else {
                return Err(host("constant variant index"));
            };
            usize::try_from(*index)
                .ok()
                .and_then(|n| desc.get(n))
                .and_then(record)
                .filter(|x| name(x) == Some(key))
        } else {
            desc.iter()
                .filter_map(record)
                .find(|x| name(x) == Some(key))
        };
        cb.push((
            slot(r)?,
            layout
                .ok_or_else(|| host("missing constant layout"))?
                .clone(),
        ));
    }
    Ok(Kernel {
        samplers,
        comparisons,
        texture_samplers,
        program,
        views,
        typed_buffers,
        cb,
        images,
    })
}

/// VFX graph tasks reference a self-contained processor by PPtr. Reuse the
/// regular compute platform, keyword, resource and constant-buffer decoder.
pub(in crate::native::bind) fn buffer_kernel(f: &Fields) -> R<(Kernel, u32)> {
    let [entry] = table(f).unwrap_or_default() else {
        return Err(host("VFX processor requires one compute kernel"));
    };
    if record(entry).and_then(name) != Some("CSMain") {
        return Err(host("VFX processor entry point"));
    }
    let k = load(f, 0, &[], &[])?;
    if !k.images.is_empty() || !k.samplers.is_empty() {
        return Err(host("VFX processor needs textures"));
    }
    if !k.typed_buffers.is_empty() {
        return Err(host("VFX processor has no typed indirect buffer binding"));
    }
    let dims = k.program.instructions.iter().find(|op| op.opcode == 155)
        .ok_or_else(|| host("missing VFX thread group"))?;
    let &[width @ 1..=1024, 1, 1] = dims.extra.as_slice() else {
        return Err(host("VFX processor requires a linear dispatch"));
    };
    Ok((k, width))
}

fn dimensions(p: &Fields) -> R<(usize, usize)> {
    let rows = number(p, "rowCount")?;
    let cols = number(p, "colCount")?;
    if !(1..=4).contains(&rows) || !(1..=4).contains(&cols) {
        return Err(host("constant dimensions"));
    }
    Ok((rows, cols))
}

// Flat global and material property arrays do not carry their own type tag.
// Their source stride comes from the managed Single, Vector4 or Matrix4x4.
fn property_width(rows: usize, cols: usize) -> usize {
    match (rows, cols) {
        (1, 1) => 1,
        (1, _) => 4,
        _ => 16,
    }
}

fn write_element(data: &mut [u32], at: usize, rows: usize, cols: usize, element: &[f32]) -> R<()> {
    for row in 0..rows {
        let start = at + 4 * row;
        let dst = data.get_mut(start..start + cols)
            .ok_or_else(|| host("constant array outside layout"))?;
        let src = element.get(row * 4..row * 4 + cols)
            .ok_or_else(|| host("constant array element too narrow"))?;
        for (word, component) in dst.iter_mut().zip(src) {
            *word = component.to_bits();
        }
    }
    Ok(())
}

fn constants(e: &Engine, vm: &mut Runtime, id: i32, f: &Fields) -> R<Vec<u32>> {
    let size = number(f, "byteSize")?;
    if size > 65536 || size % 4 != 0 {
        return Err(host("invalid constant buffer size"));
    }
    let mut g = e.gfx()?;
    let key = label(f)?;
    let pid = g.property_id(key);
    if let Some(r) = g
        .compute_constants
        .get(&(id, pid))
        .or_else(|| g.global_constants.get(key))
        .copied()
        .filter(|r| r.buffer != 0)
    {
        drop(g);
        return constant::read(e, vm, r, size);
    }
    let mut data = vec![0; size / 4];
    for p in f.array("params").unwrap_or_default() {
        let p = record(p).ok_or_else(|| host("constant descriptor"))?;
        let prop = label(p)?;
        let key = g.property_id(prop).to_string();
        let offset = number(p, "offset")?;
        if offset % 4 != 0 {
            return Err(host("unaligned constant"));
        }
        let value = g.compute_params.get(&id).and_then(|m| m.get(&key));
        // Explicit struct arrays preserve the source register stride. Raw
        // SetFloats and SetInts below remain densely packed component lists.
        if let Some(M::Array(values)) = value {
            let (rows, cols) = dimensions(p)?;
            let count = number(p, "arraySize")?.max(1);
            for (i, item) in values.iter().take(count).enumerate() {
                let M::Floats(element) = item else {
                    return Err(host("invalid compute array element"));
                };
                write_element(&mut data, offset / 4 + 4 * i * rows, rows, cols, element)?;
            }
            continue;
        }
        if value.is_none()
            && let Some(count) = p.int("arraySize").filter(|n| *n > 0)
            && let Some(values) = g.global_arrays.get(prop)
        {
            let (rows, cols) = dimensions(p)?;
            let width = property_width(rows, cols);
            for (i, element) in values.chunks_exact(width).take(count as usize).enumerate() {
                write_element(&mut data, offset / 4 + 4 * i * rows, rows, cols, element)?;
            }
            continue;
        }
        let vals: Vec<u32> = match value {
            Some(M::Int(n)) => vec![*n as u32],
            Some(M::Float(x)) => vec![(*x as f32).to_bits()],
            Some(M::Floats(v)) => v.iter().map(|x| x.to_bits()).collect(),
            Some(M::Bytes(v)) => v
                .as_chunks::<4>()
                .0
                .iter()
                .map(|w| u32::from_le_bytes(*w))
                .collect(),
            None if g.global_integers.contains_key(prop) => vec![g.global_integers[prop] as u32],
            None if g.global_floats.contains_key(prop) => vec![g.global_floats[prop].to_bits()],
            None if g.global_vectors.contains_key(prop) => {
                g.global_vectors[prop].to_array().map(f32::to_bits).to_vec()
            }
            None if g.global_matrices.contains_key(prop) => {
                g.global_matrices[prop].to_cols_array().map(f32::to_bits).to_vec()
            }
            None => continue,
            _ => return Err(host("invalid compute parameter")),
        };
        let (rows, cols) = dimensions(p)?;
        let n = number(p, "arraySize")?.max(1).min(16384);
        for (i, word) in vals.into_iter().take(rows * cols * n).enumerate() {
            let dst = offset / 4 + 4 * (i / cols) + i % cols;
            *data
                .get_mut(dst)
                .ok_or_else(|| host("constant outside layout"))? = word;
        }
    }
    Ok(data)
}

fn snapshot_buffer(vm: &mut Runtime, b: Buffer, typed: bool, budget: &mut usize) -> R<cs::Buffer> {
    if b.stride % 4 != 0 {
        return Err(host("packed graphics buffer cannot be a compute word view"));
    }
    if typed && b.uav != BufferUav::Indirect {
        return Err(host("typed buffer UAV requires IndirectArguments"));
    }
    // The declared R32_UINT view addresses individual words even when
    // count/stride describe an array of multiword draw or dispatch records.
    let size = b.count.checked_mul(b.stride).ok_or_else(|| host("buffer size"))?;
    *budget = budget.checked_sub(size).ok_or_else(|| host("software dispatch scratch limit"))?;
    let data = vm.read_native(b.base, size)?;
    Ok(cs::Buffer {
        stride: if typed { 4 } else { b.stride },
        data: data.as_chunks::<4>().0.iter().map(|v| u32::from_le_bytes(*v)).collect(),
    })
}

// Resolve exactly the same local/global keyword variant for capability
// queries and dispatch. User resources need not yet be bound for a query.
fn selected(e: &Engine, id: i32, k: i32) -> R<R<Kernel>> {
    let (local, global) = {
        let g = e.gfx()?;
        (
            g.compute_keywords.get(&id).cloned().unwrap_or_default(),
            g.global_keywords.clone(),
        )
    };
    props::with_fields(e, id, |f, _| load(f, k as usize, &local, &global))
}

pub(super) fn supported(e: &Engine, id: i32, k: i32) -> R<bool> {
    let Ok(kernel) = selected(e, id, k)? else { return Ok(false) };
    Ok(cs::validate_kernel(&kernel.program).is_ok())
}

#[cfg(test)]
mod support_tests;

pub(super) fn run(e: &Engine, vm: &mut Runtime, id: i32, k: i32, groups: [u32; 3]) -> R<()> {
    let kernel = selected(e, id, k)??;
    let mut bindings = cs::Bindings::default();
    for (slot, layout) in kernel.cb {
        bindings
            .constants
            .insert(slot, constants(e, vm, id, &layout)?);
    }
    let mut publish = BTreeMap::new();
    let mut used = BTreeMap::new();
    let mut budget = 128usize << 20;
    for (out, slot, key) in kernel.views {
        let handle = {
            let mut g = e.gfx()?;
            let pid = g.property_id(&key);
            match g
                .compute_params
                .get(&id)
                .and_then(|m| m.get(&format!("{k}.{pid}")))
            {
                Some(M::Int(n)) => *n as isize,
                _ => g.global_buffers.get(&key).copied().unwrap_or(0),
            }
        };
        let b = buffers(e)?
            .get(&handle)
            .copied()
            .ok_or_else(|| host(format!("unbound buffer {key}")))?;
        if used.insert(b.base, out).is_some_and(|prev| prev || out) {
            return Err(host("overlapping compute views"));
        }
        let buf = snapshot_buffer(vm, b, out && kernel.typed_buffers.contains(&slot), &mut budget)?;
        let slots = if out {
            if b.uav == BufferUav::Counted {
                bindings.counters.insert(slot, b.counter);
            }
            publish.insert(slot, (handle, b));
            &mut bindings.outputs
        } else {
            &mut bindings.inputs
        };
        if slots.insert(slot, buf).is_some() {
            return Err(host("duplicate buffer slot"));
        }
    }
    let mut images = cs::Images {
        samplers: kernel.samplers,
        comparisons: kernel.comparisons,
        ..Default::default()
    };
    let mut destinations = BTreeMap::new();
    // A read-only SRV covers all mips. A typed UAV only covers its
    // selected mip, so one dispatch may generate several levels.
    let mut aliases = BTreeMap::<i32, (bool, std::collections::BTreeSet<i32>)>::new();
    for (out, slot, key, dim) in kernel.images {
        let view = textures::View::resolve(e, id, k, &key, dim, out)?;
        let (texture, mip) = view.resource();
        if !out && let Some(&index) = kernel.texture_samplers.get(&slot) {
            let prop = |key, default| props::get_num(e, texture, key, default).map(|n| n as i64);
            let state = sampler(
                prop("m_TextureSettings.m_FilterMode", 1.)?,
                prop("m_TextureSettings.m_WrapU", 0.)?,
                prop("m_TextureSettings.m_WrapV", 0.)?,
                prop("m_TextureSettings.m_WrapW", 0.)?,
            )?;
            if images.samplers.insert(index, state).is_some() {
                return Err(host("conflicting compute sampler slot"));
            }
        }
        let (writable, levels) = aliases
            .entry(texture)
            .or_insert_with(|| (out, Default::default()));
        if *writable != out || (out && !levels.insert(mip)) {
            return Err(host("overlapping compute texture views"));
        }
        let is_ms = !out && kernel.program.instructions.iter().any(|i| {
            i.opcode == 88 && matches!(i.controls & 31, 4 | 9)
                && i.operands.first().is_some_and(|v| v.reg() == slot)
        });
        let data = if is_ms {
            let (data, positions) = view.snapshot_ms(e, &mut budget)?;
            if images.sample_positions.insert(slot, positions).is_some() || images.inputs.contains_key(&slot) {
                return Err(host("duplicate compute multisample slot"));
            }
            match data {
                textures::Multisample::Color(image) => image,
                textures::Multisample::Attachment(input) => {
                    images.attachments.insert(slot, input);
                    continue;
                }
            }
        } else {
            if !out && rendertexture::is_render_texture(e.world()?.obj(texture)?.class)
                && rendertexture::msaa::count(e, texture)? > 1 && rendertexture::msaa::bind_samples(e, texture)?
            {
                return Err(host("multisampled color requires a Texture2DMS declaration"));
            }
            view.snapshot(e, out, &mut budget)?
        };
        let map = if out {
            destinations.insert(slot, view);
            &mut images.outputs
        } else {
            &mut images.inputs
        };
        if map.insert(slot, data).is_some() {
            return Err(host("duplicate compute texture slot"));
        }
    }
    let results = cs::dispatch_resources(&kernel.program, groups, bindings, images)
        .map_err(|err| host(err.to_string()))?;
    for (slot, buf) in results.buffers {
        let (_, b) = publish[&slot];
        for (i, chunk) in buf.data.chunks(16384).enumerate() {
            let data = chunk
                .iter()
                .copied()
                .flat_map(u32::to_le_bytes)
                .collect::<Vec<_>>();
            vm.write_native(b.base + i * 65536, &data)?;
        }
        written(e, vm, b)?;
    }
    for (slot, counter) in results.counters {
        let (handle, _) = publish[&slot];
        buffers(e)?
            .get_mut(&handle)
            .ok_or_else(|| host("released counter UAV"))?
            .counter = counter;
    }
    for (slot, image) in results.images {
        destinations
            .remove(&slot)
            .ok_or_else(|| host("missing image destination"))?
            .publish(e, image)?;
    }
    Ok(())
}
