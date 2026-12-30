// SPDX-License-Identifier: MPL-2.0
//! Resolve the camera's actual render surface for both directions of
//! Camera.rect / Camera.pixelRect, including queries before the first pass.
use super::{
    C, Engine, R, Runtime, Shared, Value, Vec2, View, host, modern_surface, on, props, view,
    view_in,
};
use crysirror_dotnet::clr::metadata::TypeSig;

const RECT: &str = "m_NormalizedViewPortRect";

pub(super) fn extent(e: &Engine, id: i32) -> R<Vec2> {
    let current = {
        let gfx = e.gfx()?;
        gfx.active_render_texture
            .filter(|_| gfx.cameras.current == Some(id))
            .and_then(|t| gfx.textures.get(&t))
            .map(|t| Vec2::new(t.width as f32, t.height as f32))
    };
    match current {
        Some(size) => Ok(size),
        None => modern_surface::target_extent(e, id),
    }
}

fn pixels([x, y, w, h]: [f32; 4], size: Vec2) -> [f32; 4] {
    [x * size.x, y * size.y, w * size.x, h * size.y]
}

fn normalized([x, y, w, h]: [f32; 4], size: Vec2) -> R<[f32; 4]> {
    if !size.is_finite() || size.min_element() <= 0. {
        return Err(host("invalid camera viewport extent"));
    }
    Ok([x / size.x, y / size.y, w / size.x, h / size.y])
}

pub(super) fn set_pixel_rect(e: &Engine, id: i32, pixel: [f32; 4]) -> R<()> {
    let rect = normalized(pixel, extent(e, id)?)?;
    props::update_fields(e, id, |f| {
        props::set_field(f, RECT, crate::managed::Value::Floats(rect.to_vec()))
    })
}

pub(super) fn on_extent(e: &Engine, id: i32, size: Vec2) -> R<View> {
    if e.gfx()?.cameras.exact_surface_geometry {
        return modern_surface::view_on_extent(e, id, size);
    }
    let r = props::get_floats(e, id, RECT, &[0., 0., 1., 1.])?;
    view_in(e, id, pixels([r[0], r[1], r[2], r[3]], size))
}

// The monolithic Camera API declares Single dimensions in some assemblies
// and Int32 in others. The return type is absent from the host binding key.
pub(super) fn install_dimensions(vm: &mut Runtime, e: &Shared) {
    let Ok(Some(ty)) = e.managed_type_if_loaded(vm, C) else {
        return;
    };
    for (name, index) in [
        ("get_pixelWidth", 2),
        ("get_pixelHeight", 3),
        ("get_scaledPixelWidth", 2),
        ("get_scaledPixelHeight", 3),
    ] {
        let Ok(method) = vm.find_method(ty.assembly, C, name, 0) else {
            continue;
        };
        let Ok(asm) = vm.assembly(ty.assembly) else {
            continue;
        };
        let Ok(decl) = asm.method(method.token) else {
            continue;
        };
        if !decl.signature.has_this || !decl.signature.params.is_empty() {
            continue;
        }
        let float = match decl.signature.return_type {
            TypeSig::R4 => true,
            TypeSig::I4 => false,
            _ => continue,
        };
        on(vm, e, C, &[name], 0, false, move |e, _, a| {
            let id = e.world()?.id(&a[0])?;
            let n = view(e, id)?.pixel[index];
            Ok(Some(if float {
                Value::F32(n)
            } else {
                Value::I32(n.round() as i32)
            }))
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use glam::{Mat4, Vec3};

    #[test]
    fn split_target_pixel_rect_survives_resize_and_world_round_trip() -> anyhow::Result<()> {
        let rect = [0.125, 0.25, 0.5, 0.25];
        for (size, expected) in [
            (Vec2::new(320., 160.), [40., 40., 160., 40.]),
            (Vec2::new(128., 256.), [16., 64., 64., 64.]),
        ] {
            let pixel = pixels(rect, size);
            assert_eq!(pixel, expected);
            assert_eq!(normalized(pixel, size)?, rect);
            let view = View {
                world_to_camera: Mat4::from_scale(Vec3::new(1., 1., -1.)),
                projection: Mat4::perspective_rh_gl(1., pixel[2] / pixel[3], 0.25, 100.),
                pixel,
            };
            let center = Vec3::new(pixel[0] + pixel[2] * 0.5, pixel[1] + pixel[3] * 0.5, 3.);
            assert_eq!(view.world_to_screen(Vec3::Z * 3.), center);
            let world = Vec3::new(0.5, 0.75, 3.);
            assert!(
                view.screen_to_world(view.world_to_screen(world))
                    .distance(world)
                    < 1e-5
            );
        }
        assert!(normalized(rect, Vec2::ZERO).is_err());
        Ok(())
    }
}
