// SPDX-License-Identifier: MPL-2.0
//! GUIUtility device alignment in the player's one-pixel GUI coordinates.
use super::{Runtime, Shared, Value, gui, on};
use crate::native::math::{f32_arg, pixel_grid::align, put};

const UTILITY: &str = "UnityEngine.GUIUtility";

// VisualElement.get_alignedRect supplies a local rect and worldTransform.
// Panel's pixel cache subtracts separately rounded world bounds. Later
// callers enter GUIClip.ParentClipScope and request both pixel counts.
pub(super) fn install(vm: &mut Runtime, e: &Shared) {
    on(vm, e, UTILITY, &["Internal_Roundf"], 1, true, |_, _, a| {
        Ok(Some(Value::F32(f32_arg(&a[0])?.round())))
    });
    on(
        vm,
        e,
        UTILITY,
        &["INTERNAL_CALL_Internal_AlignRectToDevice"],
        3,
        true,
        |e, vm, a| {
            let rect = e.layouts.rect(vm, &a[0])?;
            let transform = e.layouts.mat4(vm, &a[1])?;
            let (aligned, _) = align(rect, transform)?;
            e.layouts.put_rect(vm, &a[2], aligned)?;
            Ok(None)
        },
    );
    on(
        vm,
        e,
        UTILITY,
        &["AlignRectToDevice_Injected"],
        4,
        true,
        |e, vm, a| {
            let rect = e.layouts.rect(vm, &a[0])?;
            let (aligned, [w, h]) = align(rect, gui(e)?.object_matrix())?;
            put(vm, &a[1], Value::I32(w))?;
            put(vm, &a[2], Value::I32(h))?;
            e.layouts.put_rect(vm, &a[3], aligned)?;
            Ok(None)
        },
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::native::{bind, session};
    use crysirror_dotnet::clr::value::ManagedByRef;
    use glam::{Mat4, Vec3};
    use std::{fs, path::PathBuf};

    #[test]
    fn neighbours_share_an_edge_and_flips_preserve_local_direction() {
        let (a, _) = align([0.375, 0., 2.25, 1.], Mat4::IDENTITY).unwrap();
        let (b, _) = align([2.625, 0., 2.25, 1.], Mat4::IDENTITY).unwrap();
        assert_eq!(a[0] + a[2], b[0]);
        assert_eq!(a[2] + b[2], 5.);
        let m = Mat4::from_scale(Vec3::new(-2., 4., 0.));
        assert_eq!(
            align([1.125, 0.25, 3.25, 2.5], m).unwrap(),
            ([1., 0.25, 3.5, 2.5], [7, 10])
        );
        assert!(align(a, Mat4::ZERO).is_err());
    }

    #[test]
    #[ignore = "requires Mono Core and IMGUI modules with GUIUtility device alignment"]
    fn original_device_alignment() -> anyhow::Result<()> {
        let dir = PathBuf::from(std::env::var("UNITY_FRAMEWORK_DIR")?);
        let version = std::env::var("UNITY_FRAMEWORK_VERSION")?;
        let mut vm = Runtime::with_game_config(Default::default());
        for module in ["SharedInternals", "Core", "TextRendering", "IMGUI"] {
            vm.load_assembly(&fs::read(
                dir.join(format!("UnityEngine.{module}Module.dll")),
            )?)?;
        }
        let e = session::empty_engine_for_target(&version, [320, 180], Some(19));
        bind::install(&mut vm, &e);
        let asm = e.managed_type(&vm, UTILITY)?.assembly;
        let m = Mat4::from_translation(Vec3::new(0.25, -0.25, 0.))
            * Mat4::from_scale(Vec3::new(2., 4., 1.));
        let rect = e.layouts.new_rect(&mut vm, [0.25, -0.25, 3.25, 2.625])?;
        let value =
            if let Ok(method) = vm.find_method(asm, UTILITY, "Internal_AlignRectToDevice", 2) {
                for (input, expected) in [(0.5, 1.), (-1.5, -2.), (2.125, 2.)] {
                    assert_eq!(
                        vm.invoke_static(asm, UTILITY, "Internal_Roundf", &[Value::F32(input)])?,
                        Some(Value::F32(expected))
                    );
                }
                let transform = e.layouts.new_mat4(&mut vm, m)?;
                vm.invoke(method, &[rect, transform])?
            } else {
                gui(&e)?.matrix = m;
                let int = vm.builtin("System.Int32");
                let array = vm.new_array(int, vec![Value::I32(-1); 2])?;
                let _root = vm.root(array)?;
                let out = |index| Value::ByRef(ManagedByRef::ArrayElement { array, index });
                let value =
                    vm.invoke_static(asm, UTILITY, "AlignRectToDevice", &[rect, out(0), out(1)])?;
                assert_eq!(
                    vm.array_values(&Value::Object(array))?,
                    [Value::I32(6), Value::I32(10)]
                );
                value
            };
        assert_eq!(
            e.layouts.rect(&mut vm, &value.unwrap())?,
            [0.375, -0.1875, 3., 2.5]
        );
        Ok(())
    }
}
