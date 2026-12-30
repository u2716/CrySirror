// SPDX-License-Identifier: MPL-2.0
//! EvaluateInternal pins the caller's Color[] and wraps it with
//! BlittableArrayWrapper(void*, int). Its finally block calls Unmarshal.
//! Filling the original storage leaves UpdateFlags.NoUpdateNeeded intact.
use super::{R, Runtime, Shared, Value, Vec3, evaluate, host, read};
use crate::native::bind::{
    extras::get_field,
    managed_utf16::{SPAN, typed_referenced_value},
    matches_static_icall, native_row_matches,
    props::mono6,
};
use crysirror_dotnet::clr::{metadata::TypeSig, runtime::MethodKey};

const SH: &str = "UnityEngine.Rendering.SphericalHarmonicsL2";
const OUTPUT: &str = "UnityEngine.Bindings.BlittableArrayWrapper";
const METHOD: &str = "EvaluateInternal_Injected";

pub(super) fn install(vm: &mut Runtime, e: &Shared) {
    if mono6::conflicting_core_target(vm, e) {
        return;
    }
    let Some((asm, _)) = vm
        .assemblies()
        .find(|(_, a)| a.name == "UnityEngine.CoreModule")
    else {
        return;
    };
    let (Ok(owner), Ok(span), Ok(array)) = (
        vm.find_type(asm, SH),
        vm.find_type(asm, SPAN),
        vm.find_type(asm, OUTPUT),
    ) else {
        return;
    };
    let params = [owner.token, span.token, array.token]
        .map(|t| TypeSig::ByRef(Box::new(TypeSig::ValueType(t))));
    if !vm
        .find_method(asm, SH, METHOD, params.len())
        .and_then(|m| vm.assembly(asm)?.method(m.token))
        .is_ok_and(|m| m.owner == owner.token && matches_static_icall(m, &params, &TypeSig::Void))
        || !native_row_matches(
            vm,
            asm,
            "UnityEngine.Vector3",
            12,
            &[("x", 0), ("y", 4), ("z", 8)],
        )
        || !native_row_matches(
            vm,
            asm,
            "UnityEngine.Color",
            16,
            &[("r", 0), ("g", 4), ("b", 8), ("a", 12)],
        )
    {
        return;
    }
    let key = MethodKey::new(
        SH,
        METHOD,
        &[
            "UnityEngine.Rendering.SphericalHarmonicsL2&",
            "UnityEngine.Bindings.ManagedSpanWrapper&",
            "UnityEngine.Bindings.BlittableArrayWrapper&",
        ],
        true,
    );
    if vm.has_exact_binding(&key) {
        return;
    }
    vm.bind(key, move |vm, args| {
        let [sh, dirs, out] = args else {
            return Err(host("unexpected SH evaluation signature"));
        };
        let sh = read(vm, &typed_referenced_value(vm, sh, &owner)?)?;
        let dirs = typed_referenced_value(vm, dirs, &span)?;
        let out = typed_referenced_value(vm, out, &array)?;
        let n = get_field(vm, &dirs, "length")?.as_i32()?;
        if n != get_field(vm, &out, "size")?.as_i32()?
            || get_field(vm, &out, "updateFlags")?.as_i32()? != 0
        {
            return Err(host(
                "expected a pinned SH results array of matching length",
            ));
        }
        let begin = get_field(vm, &dirs, "begin")?.as_native_int()? as usize;
        let data = get_field(vm, &out, "data")?.as_native_int()? as usize;
        evaluate_rows(vm, &sh, begin, data, n)?;
        Ok(None)
    });
}

fn evaluate_rows(vm: &mut Runtime, sh: &[f32; 27], begin: usize, data: usize, count: i32) -> R<()> {
    let n = usize::try_from(count).map_err(|_| host("negative SH evaluation count"))?;
    if n == 0 {
        return Ok(());
    }
    let bytes = |stride| {
        n.checked_mul(stride)
            .ok_or_else(|| host("SH evaluation range overflow"))
    };
    let (input, output) = (bytes(12)?, bytes(16)?);
    vm.check_owned_guest_range(begin, input)?;
    vm.check_owned_guest_range(data, output)?;
    // The source and destination are distinct, differently typed arrays.
    if begin < data.saturating_add(output) && data < begin.saturating_add(input) {
        return Err(host("overlapping spherical harmonics arrays"));
    }
    let mut colors = [0u8; 4096];
    for first in (0..n).step_by(256) {
        let rows = (n - first).min(256);
        let directions = vm.read_native(begin + first * 12, rows * 12)?;
        for (d, color) in directions.chunks_exact(12).zip(colors.chunks_exact_mut(16)) {
            let v = Vec3::from_array(std::array::from_fn(|i| {
                f32::from_le_bytes(d[i * 4..i * 4 + 4].try_into().unwrap())
            }));
            let [r, g, b] = evaluate(sh, v);
            for (dst, x) in color.chunks_exact_mut(4).zip([r, g, b, 1.]) {
                dst.copy_from_slice(&x.to_le_bytes());
            }
        }
        vm.write_native(data + first * 16, &colors[..rows * 16])?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "requires a CoreModule with the borrowed BlittableArrayWrapper evaluation ABI"]
    fn installed_evaluation_keeps_the_pinned_result_wrapper() -> anyhow::Result<()> {
        use crate::native::{bind::extras::put_fields, session::empty_engine};
        use crysirror_dotnet::clr::value::ManagedByRef;
        let dir = std::path::PathBuf::from(std::env::var("UNITY_FRAMEWORK_DIR")?);
        let mut vm = Runtime::with_game_config(Default::default());
        let asm = vm.load_assembly(&std::fs::read(dir.join("UnityEngine.CoreModule.dll"))?)?;
        let e = empty_engine(&std::env::var("UNITY_FRAMEWORK_VERSION")?, [32, 32]);
        install(&mut vm, &e);
        let method = vm.find_method(asm, SH, METHOD, 3)?;
        let mut roots = Vec::new();
        let mut slot = |vm: &mut Runtime, name: &str| -> R<Value> {
            let ty = vm.find_type(asm, name)?;
            let value = vm.default_value(&ty)?;
            let array = vm.new_array(ty, vec![value])?;
            roots.push(vm.root(array)?);
            Ok(Value::ByRef(ManagedByRef::ArrayElement { array, index: 0 }))
        };
        let sh = slot(&mut vm, SH)?;
        let dirs = slot(&mut vm, SPAN)?;
        let output = slot(&mut vm, OUTPUT)?;
        let base = vm.allocate_domain_storage(28, 8)?;
        vm.write_native(
            base,
            &[0f32, 1., 0.]
                .into_iter()
                .flat_map(f32::to_le_bytes)
                .collect::<Vec<_>>(),
        )?;
        put_fields(
            &mut vm,
            &sh,
            &[("shr1", Value::F32(0.5)), ("shb8", Value::F32(2.))],
        )?;
        put_fields(
            &mut vm,
            &dirs,
            &[
                ("begin", Value::NativeInt(base as isize)),
                ("length", Value::I32(1)),
            ],
        )?;
        put_fields(
            &mut vm,
            &output,
            &[
                ("data", Value::NativeInt((base + 12) as isize)),
                ("size", Value::I32(1)),
            ],
        )?;
        let before = crate::native::math::deref(&vm, &output)?;
        vm.invoke(method, &[sh, dirs, output.clone()])?;
        assert_eq!(crate::native::math::deref(&vm, &output)?, before);
        assert_eq!(
            vm.read_native(base + 12, 16)?,
            [0.5f32, 0., -2., 1.]
                .into_iter()
                .flat_map(f32::to_le_bytes)
                .collect::<Vec<_>>()
        );
        vm.release_domain_storage(base)?;
        Ok(())
    }

    #[test]
    fn borrowed_rows_keep_input_and_check_last_color_before_writing() -> anyhow::Result<()> {
        let mut vm = Runtime::with_game_config(Default::default());
        let count = 257;
        let start = vm.allocate_domain_storage(count * 28, 8)?;
        let out = start + count * 12;
        let mut sh = [0.; 27];
        sh[3] = 2.;
        sh[9 + 8] = -0.5;
        sh[18 + 6] = 0.25;
        let directions = [1f32, 0., 0.]
            .into_iter()
            .flat_map(f32::to_le_bytes)
            .collect::<Vec<_>>()
            .repeat(count);
        vm.write_native(start, &directions)?;
        vm.write_native(out, &vec![0xa5; count * 16])?;
        assert!(evaluate_rows(&mut vm, &sh, start, out + 4, count as i32).is_err());
        assert!(evaluate_rows(&mut vm, &sh, start, out - 4, count as i32).is_err());
        assert!(evaluate_rows(&mut vm, &sh, start, out, -1).is_err());
        assert_eq!(vm.read_native(out, count * 16)?, vec![0xa5; count * 16]);
        evaluate_rows(&mut vm, &sh, start, out, count as i32)?;
        let expected = [2f32, -0.5, -0.25, 1.]
            .into_iter()
            .flat_map(f32::to_le_bytes)
            .collect::<Vec<_>>();
        assert_eq!(vm.read_native(out, count * 16)?, expected.repeat(count));
        assert_eq!(vm.read_native(start, count * 12)?, directions);
        vm.release_domain_storage(start)?;
        Ok(())
    }
}
