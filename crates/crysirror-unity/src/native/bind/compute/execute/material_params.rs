// SPDX-License-Identifier: MPL-2.0
//! CommandBuffer.SetComputeParamsFromMaterial forwards a shader, kernel
//! index and Material object. Resolve its properties at replay against the
//! same platform and keyword variant the following dispatch will use.
use super::*;
use crate::native::{bind::material, gfx::MaterialData};

fn value(e: &Engine, m: &MaterialData, field: &Fields) -> R<Option<M>> {
    let name = label(field)?;
    if field.int("arraySize").is_some_and(|n| n > 0)
        && let Some(items) = m.arrays.get(name)
    {
        let (rows, cols) = dimensions(field)?;
        let width = property_width(rows, cols);
        if width == 1 {
            return Ok(Some(M::Floats(items.clone())));
        }
        if items.len() % width != 0 {
            return Err(host("incomplete material array element"));
        }
        return Ok(Some(M::Array(
            items
                .chunks_exact(width)
                .map(|item| M::Floats(item.to_vec()))
                .collect(),
        )));
    }
    if let Some(&n) = m.integers.get(name) {
        return Ok(Some(M::Int(n.into())));
    }
    if let Some(&x) = m.floats.get(name) {
        return Ok(Some(M::Float(x.into())));
    }
    if let Some(v) = m.colors.get(name) {
        return Ok(Some(M::Floats(v.to_array().to_vec())));
    }
    if let Some(v) = m.matrices.get(name) {
        return Ok(Some(M::Floats(v.to_cols_array().to_vec())));
    }
    // Match the renderer's generated properties only when the material
    // actually has this texture environment and the kernel requests them.
    if let Some(key) = name.strip_suffix("_ST")
        && let Some(env) = m.textures.get(key)
    {
        return Ok(Some(M::Floats(vec![
            env.scale.x,
            env.scale.y,
            env.offset.x,
            env.offset.y,
        ])));
    }
    if let Some(key) = name.strip_suffix("_TexelSize")
        && let Some(texture) = m.textures.get(key).and_then(|env| env.texture)
    {
        let (w, h) = material::texture_size(e, texture)?;
        if w <= 0 || h <= 0 {
            return Err(host("material compute texture has no dimensions"));
        }
        return Ok(Some(M::Floats(vec![
            1. / w as f32,
            1. / h as f32,
            w as f32,
            h as f32,
        ])));
    }
    Ok(None)
}

pub(in crate::native::bind) fn apply(e: &Engine, vm: &mut Runtime, a: &[Value]) -> R<()> {
    let [shader, index, source] = a else {
        return Err(host("compute material arguments"));
    };
    let (id, mat) = {
        let world = e.world()?;
        let id = world.id(shader)?;
        let mat = world.id(source)?;
        if world.obj(id)?.class != 72 || world.obj(mat)?.class != material::CLASS_MATERIAL {
            return Err(host("expected ComputeShader and Material"));
        }
        (id, mat)
    };
    let k = index.as_i32()?;
    let kernel = selected(e, id, k)??;
    let m = material::material(e, vm, mat)?;
    let mut values = Vec::new();
    let mut constants = Vec::new();
    for (_, layout) in &kernel.cb {
        let name = label(layout)?;
        let range = e
            .gfx()?
            .material_constants
            .get(&(mat, name.into()))
            .copied()
            .or_else(|| m.constant_buffers.get(name).copied());
        if let Some(range) = range.filter(|r| r.buffer != 0) {
            constant::checked_size(e, range)?;
            constants.push((name, range));
        }
        for entry in layout.array("params").unwrap_or_default() {
            let field = record(entry).ok_or_else(|| host("material constant descriptor"))?;
            if let Some(data) = value(e, &m, field)? {
                values.push((label(field)?, data));
            }
        }
    }

    // Resolve all material resources before changing the shader. A released
    // view must not leave just the scalar part of a command applied.
    let mut views = Vec::new();
    {
        let mut g = e.gfx()?;
        for (_, _, name) in &kernel.views {
            let key = g.property_id(name);
            if let Some(handle) = g
                .material_buffers
                .get(&(mat, name.clone()))
                .copied()
                .or_else(|| m.compute_buffers.get(&key).copied())
            {
                views.push((key, handle));
            }
        }
    }
    if !views.is_empty() {
        let table = buffers(e)?;
        if views
            .iter()
            .any(|(_, handle)| *handle != 0 && !table.contains_key(handle))
        {
            return Err(host("released material compute buffer"));
        }
    }
    // Scalar and constant-buffer setters belong to the shader. Resource
    // views are per kernel. A missing material property leaves another
    // command's explicit binding intact.
    {
        let mut g = e.gfx()?;
        for (name, data) in values {
            let key = g.property_id(name).to_string();
            g.compute_params.entry(id).or_default().insert(key, data);
        }
        for (name, range) in constants {
            let key = g.property_id(name);
            g.compute_constants.insert((id, key), range);
        }
        for (key, handle) in views {
            g.compute_params
                .entry(id)
                .or_default()
                .insert(format!("{k}.{key}"), M::Int(handle as i64));
        }
    }
    for (_, _, name, _) in &kernel.images {
        if let Some(env) = m.textures.get(name) {
            let key = e.gfx()?.property_id(name);
            textures::set(
                e,
                &[shader.clone(), index.clone(), Value::I32(key)],
                env.texture,
            )?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests;
