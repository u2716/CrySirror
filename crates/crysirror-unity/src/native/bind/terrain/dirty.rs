// SPDX-License-Identifier: MPL-2.0
//! 2018.3/4 PaintContext writes to each terrain's own heightmapTexture.
//! It calls UpdateDirtyRegion with !drawInstanced, then applies delayed
//! changes through Terrain.ApplyDelayedHeightmapModification.
use super::*;
use crate::native::bind::{material, rendertexture};

fn preview(h: f32) -> u8 {
    (h.clamp(0., 1.) * HEIGHT_SCALE / 257.).round() as u8
}

// The renderer stores RGBA8 previews top first. Leave CPU heights at their
// original precision when an unchanged pixel is included in a dirty rectangle.
pub(super) fn upload(e: &Engine, id: i32, x: usize, y: usize, w: usize, h: usize) -> R<()> {
    let mut g = e.gfx()?;
    let Some(rt) = g.terrain_data.get(&id).and_then(|d| d.heightmap_rt) else {
        return Ok(());
    };
    let rev = g.revision();
    let g = &mut *g;
    let d = &g.terrain_data[&id];
    let Some(p) = g.textures.get_mut(&rt) else {
        return Ok(());
    };
    if (p.width as usize, p.height as usize) != (d.width, d.height) {
        return Err(host("heightmap texture size mismatch"));
    }
    let bytes = std::sync::Arc::make_mut(&mut p.rgba);
    for row in y..y.saturating_add(h).min(d.height) {
        for col in x..x.saturating_add(w).min(d.width) {
            let i = 4 * ((d.height - 1 - row) * d.width + col);
            bytes[i..i + 4].copy_from_slice(&[preview(d.heights[row * d.width + col]), 0, 0, 255]);
        }
    }
    p.revision = rev;
    g.texture_updated(rt);
    Ok(())
}

fn texture(e: &Engine, vm: &mut Runtime, id: i32) -> R<Value> {
    let d = load(e, id)?;
    let rt = match d.heightmap_rt {
        Some(rt) if e.world()?.obj(rt).is_ok() => rt,
        _ => {
            rendertexture::sample_len(d.width as u32, d.height as u32, 1)?;
            let ty = e.managed_type(vm, "UnityEngine.RenderTexture")?;
            let obj = vm.new_object(&ty)?;
            let mut fields = rendertexture::defaults(d.width as i32, d.height as i32);
            // 2018 CoreModule RenderTextureFormat.R16 / GraphicsFormat.R16_UNorm.
            for (key, value) in [
                ("m_Format", 28),
                ("m_GraphicsFormat", 21),
                ("m_Depth", 0),
                ("m_DepthStencilFormat", 0),
                ("m_Flags", 0),
            ] {
                props::set_field(&mut fields, key, managed::Value::Int(value));
            }
            let rt = material::new_asset(
                e,
                vm,
                obj,
                rendertexture::CLASS_RENDER_TEXTURE,
                "Terrain heightmap",
                fields,
            )?;
            e.gfx()?.terrain_data.get_mut(&id).unwrap().heightmap_rt = Some(rt);
            rt
        }
    };
    if !e.gfx()?.textures.contains_key(&rt) {
        rendertexture::ensure_pixels(e, rt)?;
        upload(e, id, 0, 0, d.width, d.height)?;
    }
    e.world()?.wrapper(rt)
}

fn sync(e: &Engine, id: i32, now: Option<[usize; 4]>) -> R<()> {
    let mut g = e.gfx()?;
    let Some(rt) = g.terrain_data.get(&id).and_then(|d| d.heightmap_rt) else {
        return Ok(());
    };
    let p = g
        .textures
        .get(&rt)
        .cloned()
        .ok_or_else(|| host("heightmap not resident"))?;
    let d = g.terrain_data.get_mut(&id).unwrap();
    if (p.width as usize, p.height as usize) != (d.width, d.height) {
        return Err(host("heightmap texture size mismatch"));
    }
    let rects = if let Some(rect) = now {
        vec![rect]
    } else {
        std::mem::take(&mut d.pending_heights)
    };
    if rects.is_empty() {
        return Ok(());
    }
    for [x, y, w, h] in rects {
        for row in y..y + h {
            for col in x..x + w {
                let r = p.rgba[4 * ((d.height - 1 - row) * d.width + col)];
                let height = &mut d.heights[row * d.width + col];
                if preview(*height) != r {
                    *height = (f32::from(r) * 257. / HEIGHT_SCALE).min(1.);
                }
            }
        }
    }
    d.revision = d.revision.wrapping_add(1);
    Ok(())
}

pub(super) fn install(vm: &mut Runtime, e: &Shared) -> bool {
    use crysirror_dotnet::clr::metadata::TypeSig::{Bool, I4, Void};
    if !e.unity_version.starts_with("2018.")
        || !vm.assemblies().any(|(asm, m)| {
            m.name == "UnityEngine.TerrainModule"
                && vm
                    .find_method(asm, TD, "UpdateDirtyRegion", 5)
                    .and_then(|h| m.method(h.token))
                    .is_ok_and(|f| scatter::instance_call(f, &[I4, I4, I4, I4, Bool], &Void))
        })
    {
        return false;
    }
    props::table(
        vm,
        e,
        T,
        &[("terrainData", "m_TerrainData", props::P::Object)],
    );
    for name in [
        "get_heightmapWidth",
        "get_heightmapHeight",
        "get_internalHeightmapResolution",
    ] {
        on(vm, e, TD, &[name], 0, false, move |e, _, a| {
            let id = e.world()?.id(&a[0])?;
            let d = load(e, id)?;
            Ok(Some(Value::I32(
                (if name == "get_heightmapHeight" {
                    d.height
                } else {
                    d.width
                }) as i32,
            )))
        });
    }
    on(
        vm,
        e,
        TD,
        &["get_heightmapTexture"],
        0,
        false,
        |e, vm, a| {
            let id = e.world()?.id(&a[0])?;
            Ok(Some(texture(e, vm, id)?))
        },
    );
    on(vm, e, TD, &["UpdateDirtyRegion"], 5, false, |e, _, a| {
        let id = e.world()?.id(&a[0])?;
        let (x, y, w, h) = (
            a[1].as_i32()? as usize,
            a[2].as_i32()? as usize,
            a[3].as_i32()? as usize,
            a[4].as_i32()? as usize,
        );
        let d = load(e, id)?;
        if w == 0 || h == 0 || x.saturating_add(w) > d.width || y.saturating_add(h) > d.height {
            return Err(host("dirty region outside terrain heightmap"));
        }
        if crate::native::math::bool_arg(&a[5])? {
            sync(e, id, Some([x, y, w, h]))?;
        } else if d.heightmap_rt.is_some() {
            let mut g = e.gfx()?;
            let pending = &mut g.terrain_data.get_mut(&id).unwrap().pending_heights;
            if !pending.contains(&[x, y, w, h]) {
                pending.push([x, y, w, h]);
            }
        }
        Ok(None)
    });
    on(
        vm,
        e,
        T,
        &["ApplyDelayedHeightmapModification"],
        0,
        false,
        |e, vm, a| {
            let id = e.world()?.id(&a[0])?;
            if let Some(data) = terrain_data(e, vm, id)? {
                sync(e, data, None)?;
            }
            Ok(None)
        },
    );
    true
}

#[test]
#[ignore = "requires 2018.3 or 2018.4 Win64 CoreModule and TerrainModule"]
fn original_terrain_dirty_heightmap() -> anyhow::Result<()> {
    use crate::native::{bind, session};
    use Value::I32 as I;
    use std::{env, fs, path::PathBuf};
    let dir = PathBuf::from(env::var("UNITY_FRAMEWORK_DIR")?);
    let version = env::var("UNITY_FRAMEWORK_VERSION")?;
    let mut vm = Runtime::with_game_config(Default::default());
    for name in [
        "mscorlib",
        "netstandard",
        "UnityEngine.SharedInternalsModule",
        "UnityEngine.CoreModule",
        "UnityEngine.TerrainModule",
    ] {
        let path = dir.join(format!("{name}.dll"));
        if path.is_file() {
            vm.load_assembly(&fs::read(path)?)?;
        }
    }
    let e = session::empty_engine_for_target(&version, [64, 64], Some(19));
    bind::install(&mut vm, &e);
    let td = e.managed_type(&vm, TD)?;
    let wrapper = vm.new_object(&td)?;
    let id = material::new_asset(
        &e,
        &mut vm,
        wrapper,
        CLASS_TERRAIN_DATA,
        "Ground",
        Default::default(),
    )?;
    let call = |vm: &mut Runtime, name: &str, args: &[Value]| -> R<Option<Value>> {
        let method = vm.find_method(td.assembly, TD, name, args.len())?;
        let mut values = vec![Value::Object(wrapper)];
        values.extend_from_slice(args);
        vm.invoke(method, &values)
    };
    let rt = call(&mut vm, "get_heightmapTexture", &[])?.unwrap();
    assert_eq!(
        call(&mut vm, "get_heightmapTexture", &[])?,
        Some(rt.clone())
    );
    let texture = e.world()?.id(&rt)?;
    let heights = vm.new_md_array(
        crysirror_dotnet::clr::TypeHandle::builtin(12),
        &[1, 1],
        vec![Value::F32(0.25)],
    )?;
    call(&mut vm, "SetHeights", &[I(1), I(3), Value::Object(heights)])?;
    let index = |x: usize, y: usize| 4 * ((32 - y) * 33 + x);
    let before = load(&e, id)?.revision;
    {
        let mut g = e.gfx()?;
        let p = g.textures.get_mut(&texture).unwrap();
        assert_eq!(p.rgba[index(1, 3)], 32);
        let raw = std::sync::Arc::make_mut(&mut p.rgba);
        raw[index(2, 3)] = 64;
        raw[index(4, 7)] = 96;
        raw[index(3, 2)] = 127;
    }
    let read = |vm: &mut Runtime, x, y| call(vm, "GetHeight", &[I(x), I(y)]);
    call(
        &mut vm,
        "UpdateDirtyRegion",
        &[I(4), I(7), I(1), I(1), I(0)],
    )?;
    assert_eq!(load(&e, id)?.revision, before);
    call(
        &mut vm,
        "UpdateDirtyRegion",
        &[I(1), I(3), I(2), I(1), I(1)],
    )?;
    assert_eq!(read(&mut vm, 1, 3)?, Some(Value::F32(0.25)));
    assert_eq!(
        read(&mut vm, 2, 3)?,
        Some(Value::F32(64. * 257. / HEIGHT_SCALE))
    );
    assert_eq!(read(&mut vm, 4, 7)?, Some(Value::F32(0.)));
    let go = bind::core::create_game_object(&e, &mut vm, None, "Terrain", false)?;
    let ty = e.managed_type(&vm, T)?;
    let terrain = bind::core::add_component(&e, &mut vm, go, &ty)?;
    let receiver = e.world()?.wrapper(terrain)?;
    let setter = vm.find_method(ty.assembly, T, "set_terrainData", 1)?;
    vm.invoke(setter, &[receiver.clone(), Value::Object(wrapper)])?;
    let apply = vm.find_method(ty.assembly, T, "ApplyDelayedHeightmapModification", 0)?;
    vm.invoke(apply.clone(), std::slice::from_ref(&receiver))?;
    assert_eq!(
        read(&mut vm, 4, 7)?,
        Some(Value::F32(96. * 257. / HEIGHT_SCALE))
    );
    assert_eq!(read(&mut vm, 3, 2)?, Some(Value::F32(0.)));
    let after = load(&e, id)?.revision;
    vm.invoke(apply, &[receiver])?;
    assert!(
        call(
            &mut vm,
            "UpdateDirtyRegion",
            &[I(32), I(7), I(2), I(1), I(1)]
        )
        .is_err()
    );
    assert_eq!(load(&e, id)?.revision, after);
    Ok(())
}
