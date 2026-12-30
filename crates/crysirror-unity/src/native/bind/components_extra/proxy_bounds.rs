// SPDX-License-Identifier: MPL-2.0
//! LightProbeProxyVolume.BoundingBoxMode. The automatic local fit must
//! happen before rotation, otherwise the loose world AABBs are expanded
//! twice. A skinned renderer can have a different root-bone frame.
use super::{Engine, R, Runtime, Vec3, host, props};
use crate::native::{bind::renderer, world::Kind};
use glam::Mat4;

type Bounds = (Vec3, Vec3);

fn transform(m: Mat4, (center, extent): Bounds) -> R<Bounds> {
    let c = m.transform_point3(center);
    let h = m.x_axis.truncate().abs() * extent.x
        + m.y_axis.truncate().abs() * extent.y
        + m.z_axis.truncate().abs() * extent.z;
    if !c.is_finite() || !h.is_finite() || extent.min_element() < 0. {
        return Err(host("invalid light probe proxy bounds"));
    }
    Ok((c, h))
}

fn inverse(m: Mat4) -> R<Mat4> {
    let det = m.determinant();
    if !det.is_finite() || det == 0. {
        return Err(host("singular light probe proxy transform"));
    }
    Ok(m.inverse())
}

#[derive(Default)]
struct Fit(Option<Bounds>);

impl Fit {
    fn add(&mut self, (c, h): Bounds) -> R<()> {
        if !c.is_finite() || !h.is_finite() || h.min_element() < 0. {
            return Err(host("invalid renderer bounds for light probe proxy"));
        }
        self.0 = Some(match self.0 {
            Some((min, max)) => (min.min(c - h), max.max(c + h)),
            None => (c - h, c + h),
        });
        Ok(())
    }

    fn finish(self, to_world: Mat4) -> R<Bounds> {
        let (min, max) = self
            .0
            .ok_or_else(|| host("automatic light probe proxy has no renderer"))?;
        transform(to_world, ((min + max) * 0.5, (max - min) * 0.5))
    }
}

pub(super) fn custom_vector(e: &Engine, id: i32, name: &str, absent: Vec3) -> R<Vec3> {
    props::with_fields(e, id, |fields, _| {
        if fields.get(name).is_none() {
            return Ok(absent);
        }
        fields
            .components(name)
            .and_then(|v| <[f32; 3]>::try_from(v).ok())
            .map(Vec3::from_array)
            .ok_or_else(|| host(format!("invalid LightProbeProxyVolume {name}")))
    })?
}

pub(super) fn global(e: &Engine, vm: &mut Runtime, id: i32) -> R<Bounds> {
    let (go, frame, model) = {
        let w = e.world()?;
        let go = w.owner(id)?;
        let tr = w.transform_of(go)?;
        (go, tr, w.world_matrix(tr)?)
    };
    let mode = props::with_fields(e, id, |f, _| match f.get("m_BoundingBoxMode") {
        None => Ok(0),
        Some(_) => f
            .int("m_BoundingBoxMode")
            .ok_or_else(|| host("invalid LightProbeProxyVolume bounding box mode")),
    })??;
    let local = match mode {
        0 => true,
        1 => false,
        2 => {
            let center = custom_vector(e, id, "m_BoundingBoxOrigin", Vec3::ZERO)?;
            let size = custom_vector(e, id, "m_BoundingBoxSize", Vec3::ONE)?;
            return transform(model, (center, size.abs() * 0.5));
        }
        _ => return Err(host("unknown LightProbeProxyVolume bounding box mode")),
    };
    let components = {
        let w = e.world()?;
        let mut out = Vec::new();
        for child in w.search_hierarchy(go, false) {
            for &cid in &w.go(child)?.components {
                let obj = w.obj(cid)?;
                if matches!(&obj.kind, Kind::Component(_)) && cid != id {
                    out.push((cid, obj.ty.clone()));
                }
            }
        }
        out
    };
    let mut fit = Fit::default();
    let mut local_from_world = None;
    let mut to_local = || -> R<Mat4> {
        if let Some(m) = local_from_world {
            return Ok(m);
        }
        let m = inverse(model)?;
        local_from_world = Some(m);
        Ok(m)
    };
    for (cid, ty) in components {
        if !e.derives(vm, &ty, "UnityEngine.Renderer")? {
            continue;
        }
        if !local {
            fit.add(renderer::world_bounds(e, vm, cid)?)?;
            continue;
        }
        let world_override = e.gfx()?.renderer_bounds.get(&cid).and_then(|b| b.world);
        if let Some(bounds) = world_override {
            fit.add(transform(to_local()?, bounds)?)?;
            continue;
        }
        let source = renderer::bounds_transform(e, vm, cid)?;
        let bounds = renderer::local_bounds(e, vm, cid)?;
        if source == frame {
            fit.add(bounds)?;
        } else {
            let matrix = e.world()?.world_matrix(source)?;
            fit.add(transform(to_local()? * matrix, bounds)?)?;
        }
    }
    fit.finish(if local { model } else { Mat4::IDENTITY })
}

#[cfg(test)]
mod tests {
    use super::*;
    use glam::Quat;

    #[test]
    fn rotated_local_fit_encloses_empty_corners_that_the_world_fit_does_not() -> anyhow::Result<()>
    {
        let m = Mat4::from_rotation_z(std::f32::consts::FRAC_PI_4);
        let mut local = Fit::default();
        let mut world = Fit::default();
        for center in [Vec3::X, Vec3::Y] {
            let b = (center, Vec3::splat(0.25));
            local.add(b)?;
            world.add(transform(m, b)?)?;
        }
        let (lc, lh) = local.finish(m)?;
        let (wc, wh) = world.finish(Mat4::IDENTITY)?;
        assert!(lc.distance(wc) < 1e-6);
        assert!((lh.x - wh.x).abs() < 1e-6);
        assert!((lh.y - 3. * wh.y).abs() < 1e-6);
        assert_eq!(lh.z, 0.25);
        assert!(Fit::default().finish(m).is_err());
        Ok(())
    }

    #[test]
    fn negative_parent_scale_and_nested_rotation_enclose_all_eight_corners() -> anyhow::Result<()> {
        let m = Mat4::from_scale_rotation_translation(
            Vec3::new(2., -3., 4.),
            Quat::from_rotation_y(0.4),
            Vec3::new(1., -1., 2.),
        ) * Mat4::from_rotation_z(0.7);
        let b = (Vec3::new(2., 3., 4.), Vec3::new(1., 2., 3.));
        let (center, extent) = transform(m, b)?;
        let mut expected = Fit::default();
        for x in [-1., 1.] {
            for y in [-1., 1.] {
                for z in [-1., 1.] {
                    expected.add((
                        m.transform_point3(b.0 + b.1 * Vec3::new(x, y, z)),
                        Vec3::ZERO,
                    ))?;
                }
            }
        }
        let (c, h) = expected.finish(Mat4::IDENTITY)?;
        assert!(center.distance(c) < 1e-5 && extent.distance(h) < 1e-5);
        assert!(inverse(Mat4::ZERO).is_err());
        Ok(())
    }

    #[test]
    #[ignore = "requires original CoreModule with LightProbeProxyVolume"]
    fn original_bounds_follow_child_renderers_and_custom_transform() -> anyhow::Result<()> {
        use crate::managed::Value as Field;
        use crate::native::{bind, session::empty_engine};
        use crysirror_dotnet::clr::Value;
        let dir = std::path::PathBuf::from(std::env::var("UNITY_FRAMEWORK_DIR")?);
        let mut vm = Runtime::with_game_config(Default::default());
        let asm = vm.load_assembly(&std::fs::read(dir.join("UnityEngine.CoreModule.dll"))?)?;
        let e = empty_engine(&std::env::var("UNITY_FRAMEWORK_VERSION")?, [64, 64]);
        bind::install(&mut vm, &e);
        let scene = e.world()?.new_scene("Bounds", "", 0);
        e.world()?.active_scene = scene;
        const PROXY: &str = "UnityEngine.LightProbeProxyVolume";
        let root = bind::core::create_game_object(&e, &mut vm, None, "Proxy", false)?;
        let tr = e.world()?.transform_of(root)?;
        let angle = Quat::from_rotation_z(std::f32::consts::FRAC_PI_4);
        e.world()?.set_local_rotation(tr, angle)?;
        let ty = vm.find_type(asm, PROXY)?;
        let id = bind::core::add_component(&e, &mut vm, root, &ty)?;
        let wrapper = e.world()?.wrapper(id)?;
        let ty = vm.find_type(asm, "UnityEngine.MeshRenderer")?;
        for position in [Vec3::X, Vec3::Y] {
            let go = bind::core::create_game_object(&e, &mut vm, None, "Child", false)?;
            let child = e.world()?.transform_of(go)?;
            e.world()?.set_parent(child, Some(tr), false)?;
            e.world()?.set_local_position(child, position)?;
            let renderer = bind::core::add_component(&e, &mut vm, go, &ty)?;
            renderer::override_bounds(&e, renderer, false, Some((Vec3::ZERO, Vec3::splat(0.25))))?;
        }
        props::update_fields(&e, id, |f| {
            props::set_field(f, "m_BoundingBoxOrigin", Field::Floats(vec![3., 2., 1.]));
            props::set_field(f, "m_BoundingBoxSize", Field::Floats(vec![2., 4., 6.]));
        })?;
        let set = vm.find_method(asm, PROXY, "set_boundingBoxMode", 1)?;
        let get = vm.find_method(asm, PROXY, "get_boundsGlobal", 0)?;
        let mut read = |mode| -> anyhow::Result<Bounds> {
            vm.invoke(set.clone(), &[wrapper.clone(), Value::I32(mode)])?;
            let value = vm
                .invoke(get.clone(), std::slice::from_ref(&wrapper))?
                .unwrap();
            Ok(bind::mesh::read_bounds(&e, &mut vm, &value)?)
        };
        let (lc, lh) = read(0)?;
        let (wc, wh) = read(1)?;
        assert!(lc.distance(wc) < 1e-5);
        assert!((lh.y - 3. * wh.y).abs() < 1e-5);
        let (c, h) = read(2)?;
        assert!(c.distance(angle * Vec3::new(3., 2., 1.)) < 1e-5);
        assert!((h.z - 3.).abs() < 1e-5);
        Ok(())
    }
}
