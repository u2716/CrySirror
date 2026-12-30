// SPDX-License-Identifier: MPL-2.0
//! Adjacent face texels share a direction at an edge. Group them using
//! integer face coordinates so corners are averaged once across three faces.
use super::*;
use crate::native::{bind::rendertexture, math::f32_arg};
fn direction(face: usize, x: i32, y: i32, r: i32) -> [i32; 3] {
    match face {
        0 => [r, y, -x],
        1 => [-r, y, x],
        2 => [x, r, -y],
        3 => [x, -r, y],
        4 => [x, y, r],
        _ => [-x, y, -r],
    }
}
fn smooth(pixels: &mut [Pixel], n: usize, width: usize) {
    use std::collections::HashMap;
    let mut groups = HashMap::<[i32; 3], Vec<usize>>::new();
    for ring in 0..width.min(n.div_ceil(2)) {
        groups.clear();
        let span = n - 1 - 2 * ring;
        for face in 0..6 {
            for row in 0..=span {
                let step = if row == 0 || row == span { 1 } else { span };
                for col in (0..=span).step_by(step) {
                    let d = direction(
                        face,
                        (2 * col) as i32 - span as i32,
                        (2 * row) as i32 - span as i32,
                        span as i32,
                    );
                    groups
                        .entry(d)
                        .or_default()
                        .push((face * n + row + ring) * n + col + ring);
                }
            }
        }
        for ids in groups.values() {
            let sum: [usize; 4] =
                std::array::from_fn(|c| ids.iter().map(|&i| pixels[i][c] as usize).sum());
            let scale = (width - ring) as f32 / width as f32;
            for &i in ids {
                for c in 0..4 {
                    let base = pixels[i][c] as f32;
                    pixels[i][c] =
                        (base + (sum[c] as f32 / ids.len() as f32 - base) * scale).round() as u8;
                }
            }
        }
    }
}
// TextureDimension.Cube is 4. Tex3D (3) may have depth six at level
// zero, but its depth shrinks with each mip and it has no cube faces.
fn cube_target(class: i32, fields: &Fields) -> Option<(usize, i32)> {
    let side = fields.int("m_Width")?;
    if !rendertexture::is_render_texture(class)
        || fields.int("m_Dimension") != Some(4)
        || fields.int("m_Height") != Some(side)
        || !(1..=2048).contains(&side)
    {
        return None;
    }
    Some((side as usize, rendertexture::mip_count(fields)))
}

fn cube_source(e: &Engine, id: i32, side: usize) -> R<bool> {
    let class = e.world()?.obj(id)?.class;
    if class == CUBE_CLASS {
        return Ok(true);
    }
    if !rendertexture::is_render_texture(class) {
        return Ok(false);
    }
    props::with_fields(e, id, |fields, _| {
        cube_target(class, fields).is_some_and(|(size, _)| size == side)
    })
}

fn blend(
    a: &Volume,
    b: &Volume,
    weight: f32,
    target: (usize, i32),
    auto: bool,
) -> R<Option<Volume>> {
    let (side, mips) = target;
    if !a.array || !b.array || a.dims != b.dims || a.dims != [side, side, 6] || !weight.is_finite()
    {
        return Ok(None);
    }
    let mut out = Volume::with_kind([side as i32, side as i32, 6], 4, mips, true)?;
    let t = weight.clamp(0., 1.);
    for mip in 0..out.published.len() {
        let (Some(Some(left)), Some(Some(right))) = (a.published.get(mip), b.published.get(mip))
        else {
            if mip == 0 {
                return Ok(None);
            }
            // Manual mip targets retain independently blended levels.
            // Only auto-mip targets generate a missing chain from level 0.
            out.apply(auto, false)?;
            return Ok(Some(out));
        };
        let mut buf = Vec::new();
        buf.try_reserve_exact(left.len())
            .map_err(|_| host("cubemap blend allocation"))?;
        for (l, r) in left.iter().zip(right.iter()) {
            buf.push(std::array::from_fn(|i| {
                (l[i] as f32 + (r[i] as f32 - l[i] as f32) * t).round() as u8
            }))
        }
        out.write(mip as i32, buf)?;
    }
    out.apply(false, false)?;
    Ok(Some(out))
}
pub(super) fn install(vm: &mut Runtime, e: &Shared) {
    on(vm, e, CUBE, &["SmoothEdges"], 1, false, |e, _, a| {
        let id = e.world()?.id(&a[0])?;
        let width = usize::try_from(a[1].as_i32()?)
            .map_err(|_| host("negative cubemap smoothing width"))?;
        let mut g = e.gfx()?;
        let v = g
            .volumes
            .get_mut(&id)
            .ok_or_else(|| host("missing cubemap data"))?;
        let (_, dims) = v.level(0)?;
        if dims[2] != 6 || dims[0] != dims[1] {
            return Err(host("expected square cubemap faces"));
        }
        for (mip, level) in v.edits.iter_mut().enumerate() {
            if let Some(p) = level {
                smooth(
                    Arc::make_mut(p).as_mut_slice(),
                    (dims[0] >> mip).max(1),
                    width,
                );
            }
        }
        Ok(None)
    });
    on(
        vm,
        e,
        "UnityEngine.ReflectionProbe",
        &["BlendCubemap"],
        4,
        true,
        |e, _, a| {
            let (Some(left), Some(right), Some(target)) = ({
                let w = e.world()?;
                (w.try_id(&a[0]), w.try_id(&a[1]), w.try_id(&a[3]))
            }) else {
                return Ok(boolean(false));
            };
            let class = e.world()?.obj(target)?.class;
            if !rendertexture::is_render_texture(class) {
                return Ok(boolean(false));
            }
            let Some(layout) = props::with_fields(e, target, |f, _| cube_target(class, f))? else {
                return Ok(boolean(false));
            };
            if !cube_source(e, left, layout.0)? || !cube_source(e, right, layout.0)? {
                return Ok(boolean(false));
            }
            let auto = rendertexture::auto_mips(e, target)?;
            // Stage the entire cube before allocating or replacing target
            // storage. A rejected blend must preserve its previous revision.
            let out = {
                let g = e.gfx()?;
                let (Some(l), Some(r)) = (g.volumes.get(&left), g.volumes.get(&right)) else {
                    return Ok(boolean(false));
                };
                let Some(out) = blend(l, r, f32_arg(&a[2])?, layout, auto)? else {
                    return Ok(boolean(false));
                };
                out
            };
            rendertexture::ensure_pixels(e, target)?;
            let mut g = e.gfx()?;
            let revision = g.revision();
            g.textures
                .get_mut(&target)
                .ok_or_else(|| host("cubemap target released during blend"))?
                .revision = revision;
            if let Some(surface) = g.offscreen_samples.get_mut(&target) {
                surface.revision = revision;
            }
            g.volumes.insert(target, out);
            g.texture_updated(target);
            Ok(boolean(true))
        },
    );
}
#[test]
fn corner_average_and_face_interpolation() -> anyhow::Result<()> {
    let mut pixels = (0..6u8)
        .flat_map(|f| vec![[30 * f; 4]; 25])
        .collect::<Vec<_>>();
    smooth(&mut pixels, 5, 1);
    assert_eq!(pixels[12], [0; 4]);
    // +X left edge meets +Z right edge; its lower corner also meets -Y.
    assert_eq!(pixels[10], [60; 4]);
    assert_eq!(pixels[10], pixels[114]);
    assert_eq!(pixels[0], [70; 4]);
    let mut a = Volume::with_kind([2, 2, 6], 4, -1, true)?;
    let mut b = Volume::with_kind([2, 2, 6], 4, -1, true)?;
    a.write(0, vec![[10; 4]; 24])?;
    a.apply(true, true)?;
    b.write(0, vec![[90; 4]; 24])?;
    b.apply(true, true)?;
    let out = blend(&a, &b, 0.25, (2, 2), false)?.unwrap();
    assert_eq!(out.read_slice(1, 5)?, vec![[30; 4]]);
    Ok(())
}

#[test]
fn blend_validates_the_cube_descriptor_and_destination_mip_count() -> anyhow::Result<()> {
    let mut fields = rendertexture::defaults(4, 4);
    let class = rendertexture::CLASS_RENDER_TEXTURE;
    for dimension in [2, 3, 5, 6] {
        props::set_field(&mut fields, "m_Dimension", Field::Int(dimension));
        assert_eq!(cube_target(class, &fields), None);
    }
    props::set_field(&mut fields, "m_Dimension", Field::Int(4));
    assert_eq!(cube_target(CUBE_CLASS, &fields), None);
    assert_eq!(cube_target(class, &fields), Some((4, 1)));
    props::set_field(&mut fields, "m_Flags", Field::Int(3));
    assert_eq!(
        cube_target(rendertexture::CLASS_CUSTOM_RENDER_TEXTURE, &fields),
        Some((4, 3))
    );
    props::set_field(&mut fields, "m_Height", Field::Int(2));
    assert_eq!(cube_target(class, &fields), None);
    let cube = Volume::rendered_cube(4, 1, vec![[18; 4]; 96], false)?;
    let volume = Volume::new([4, 4, 6], 4, 1)?;
    assert!(blend(&cube, &volume, 0.5, (4, 1), false)?.is_none());
    assert!(blend(&cube, &cube, 0.5, (2, 1), false)?.is_none());
    let full = blend(&cube, &cube, 0.5, (4, 3), true)?.unwrap();
    assert_eq!(full.published_level(2).unwrap().0, [1, 1, 6]);
    let base = blend(&full, &full, 0.5, (4, 1), false)?.unwrap();
    assert!(base.published_level(1).is_none());
    Ok(())
}

#[test]
#[ignore = "requires original CoreModule with ReflectionProbe.BlendCubemap"]
fn installed_blend_rejects_a_volume_without_replacing_the_published_cube() -> anyhow::Result<()> {
    use crate::native::{bind, session};
    let dir = std::path::PathBuf::from(std::env::var("UNITY_FRAMEWORK_DIR")?);
    let mut vm = Runtime::with_game_config(Default::default());
    for name in [
        "mscorlib.dll",
        "netstandard.dll",
        "UnityEngine.ScriptingModule.dll",
    ] {
        if dir.join(name).is_file() {
            vm.load_assembly(&std::fs::read(dir.join(name))?)?;
        }
    }
    let asm = vm.load_assembly(&std::fs::read(dir.join("UnityEngine.CoreModule.dll"))?)?;
    let e = session::empty_engine(&std::env::var("UNITY_FRAMEWORK_VERSION")?, [64, 64]);
    bind::install(&mut vm, &e);
    let blend = vm.find_method(asm, "UnityEngine.ReflectionProbe", "BlendCubemap", 4)?;
    let mut asset = |name: &str, class, fields| -> anyhow::Result<(i32, Value)> {
        let object = vm.new_object(&vm.find_type(asm, name)?)?;
        let id = new_asset(&e, &mut vm, object, class, "Cube", fields)?;
        Ok((id, Value::Object(object)))
    };
    let mut rt = rendertexture::defaults(2, 2);
    props::set_field(&mut rt, "m_Dimension", Field::Int(4));
    props::set_field(&mut rt, "m_Flags", Field::Int(3));
    let (a, left) = asset(CUBE, CUBE_CLASS, Fields::default())?;
    let (b, right) = asset(
        "UnityEngine.RenderTexture",
        rendertexture::CLASS_RENDER_TEXTURE,
        rt.clone(),
    )?;
    let (id, target) = asset(
        "UnityEngine.RenderTexture",
        rendertexture::CLASS_RENDER_TEXTURE,
        rt,
    )?;
    for (source, bias) in [(a, 10u8), (b, 90u8)] {
        let faces = (0..6u8)
            .flat_map(|face| vec![[bias + face; 4]; 4])
            .collect();
        e.gfx()?
            .volumes
            .insert(source, Volume::rendered_cube(2, 2, faces, true)?);
    }
    let args = [left, right, Value::F32(0.25), target];
    assert_eq!(vm.invoke(blend.clone(), &args)?, Some(Value::I32(1)));
    let snapshot = || -> R<_> {
        let gfx = e.gfx()?;
        let (_, level) = gfx.volumes[&id].published_level(1).unwrap();
        Ok((gfx.texture_updates[&id], gfx.textures[&id].revision, level))
    };
    let before = snapshot()?;
    assert_eq!(
        &*before.2,
        &(30..36u8).map(|value| [value; 4]).collect::<Vec<_>>()
    );
    for (key, value) in [("m_Dimension", 3), ("m_Height", 1)] {
        props::update_fields(&e, id, |f| {
            props::set_field(f, "m_Dimension", Field::Int(4));
            props::set_field(f, key, Field::Int(value));
        })?;
        assert_eq!(vm.invoke(blend.clone(), &args)?, Some(Value::I32(0)));
        assert_eq!(snapshot()?, before);
    }
    Ok(())
}
