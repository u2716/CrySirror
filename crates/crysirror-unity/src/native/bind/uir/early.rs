// SPDX-License-Identifier: MPL-2.0
//! Experimental UIElements (2018.3/4) device ABI. Validate the raw guest
//! records as well as the signatures: all three arrays cross as IntPtr.
use super::*;
use crysirror_dotnet::clr::metadata::TypeSig;

pub(super) const UTILITY: &str = "UnityEngine.UIR.Utility";
const VERTEX: &str = "UnityEngine.Internal.Experimental.UIElements.UIRPainter+Vertex";

fn layout(
    vm: &mut Runtime,
    asm: usize,
    owner: &str,
    size: usize,
    fields: &[(&str, &str, usize)],
) -> R<bool> {
    let ty = vm.find_type(asm, owner)?;
    let actual = vm.instance_fields(&ty)?;
    if actual.len() != fields.len() || vm.unmanaged_size(&ty)? != Some(size) {
        return Ok(false);
    }
    for (field, &(name, kind, offset)) in actual.iter().zip(fields) {
        let field_ty = vm.field_type(field)?;
        if vm.assembly(asm)?.field(field.token)?.name != name
            || vm.type_name(&field_ty)? != kind
            || vm.field_native_offset(field)? != Some(offset)
        {
            return Ok(false);
        }
    }
    Ok(true)
}

pub(super) fn compatible(vm: &mut Runtime, e: &Shared) -> R<bool> {
    use TypeSig::{Bool, I, I4, U4, Void};
    let Some(ty) = e.managed_type_if_loaded(vm, UTILITY)? else {
        return Ok(false);
    };
    let asm = ty.assembly;
    if vm.assembly(asm)?.name != "UnityEngine.UIElementsModule" {
        return Ok(false);
    }
    let rect = vm.find_method(asm, UTILITY, "SetScissorRect_Injected", 1)?;
    let row = vm.assembly(asm)?.method(rect.token)?;
    let [TypeSig::ByRef(inner)] = row.signature.params.as_slice() else {
        return Ok(false);
    };
    if !super::super::matches_static_icall(row, &row.signature.params, &Void) {
        return Ok(false);
    }
    let inner = inner.clone();
    let rect = vm.signature_type(asm, &inner, &[], &[])?;
    if vm.type_name(&rect)? != "UnityEngine.RectInt" {
        return Ok(false);
    }
    for (name, args, result) in [
        ("AllocateBuffer", vec![I4, I4, Bool], I),
        ("FreeBuffer", vec![I], Void),
        ("UpdateBufferRanges", vec![I, I, I4, I4, I4], Void),
        ("DrawRanges", vec![I, I, I4, I, I4], Void),
        ("DisableScissor", vec![], Void),
        ("InsertCPUFence", vec![], U4),
        ("CPUFencePassed", vec![U4], Bool),
        ("SyncRenderThread", vec![], Void),
    ] {
        let m = vm.find_method(asm, UTILITY, name, args.len())?;
        if m.assembly != asm
            || !super::super::matches_static_icall(
                vm.assembly(asm)?.method(m.token)?,
                &args,
                &result,
            )
        {
            return Ok(false);
        }
    }
    Ok(layout(
        vm,
        asm,
        VERTEX,
        32,
        &[
            ("Position", "UnityEngine.Vector3", 0),
            ("Tint", "UnityEngine.Color32", 12),
            ("UV", "UnityEngine.Vector2", 16),
            ("TransformID", "System.Single", 24),
            ("Flags", "System.Single", 28),
        ],
    )? && layout(
        vm,
        asm,
        "UnityEngine.UIR.DrawBufferRange",
        16,
        &[
            ("firstIndex", "System.Int32", 0),
            ("indexCount", "System.Int32", 4),
            ("minIndexVal", "System.Int32", 8),
            ("vertsReferenced", "System.Int32", 12),
        ],
    )? && layout(
        vm,
        asm,
        "UnityEngine.UIR.GfxUpdateBufferRange",
        16,
        &[
            ("offsetFromWriteStart", "System.UInt32", 0),
            ("size", "System.UInt32", 4),
            ("source", "System.UIntPtr", 8),
        ],
    )?)
}

#[test]
#[ignore = "2018.3/4 original Win64 CoreModule and UIElementsModule"]
fn original_uir_painter_draw_scissor_and_fences() -> anyhow::Result<()> {
    use crate::native::{bind, session};
    use std::{env, fs, path::PathBuf};
    let dir = PathBuf::from(env::var("UNITY_FRAMEWORK_DIR")?);
    let version = env::var("UNITY_FRAMEWORK_VERSION")?;
    let mut vm = Runtime::with_game_config(Default::default());
    for name in [
        "UnityEngine.SharedInternalsModule",
        "UnityEngine.CoreModule",
        "UnityEngine.UIElementsModule",
    ] {
        vm.load_assembly(&fs::read(dir.join(format!("{name}.dll")))?)?;
    }
    let e = session::empty_engine_for_target(&version, [64, 64], Some(19));
    assert!(compatible(&mut vm, &e)?);
    bind::install(&mut vm, &e);
    let asm = e.managed_type(&vm, UTILITY)?.assembly;
    let call = |vm: &mut Runtime, name: &str, a: &[Value]| vm.invoke_static(asm, UTILITY, name, a);
    let upload = |vm: &mut Runtime, bytes: &[u8], stride: i32, vertex: bool| -> R<Value> {
        let buffer = call(
            vm,
            "AllocateBuffer",
            &[
                Value::I32(bytes.len() as i32 / stride),
                Value::I32(stride),
                Value::I32(i32::from(vertex)),
            ],
        )?
        .unwrap();
        let data = vm.allocate_domain_storage(bytes.len(), 8)?;
        vm.write_native(data, bytes)?;
        let range = vm.allocate_domain_storage(16, 8)?;
        vm.write_native(
            range,
            &[
                0u32.to_le_bytes().as_slice(),
                &(bytes.len() as u32).to_le_bytes(),
                &(data as u64).to_le_bytes(),
            ]
            .concat(),
        )?;
        call(
            vm,
            "UpdateBufferRanges",
            &[
                buffer.clone(),
                Value::NativeInt(range as isize),
                Value::I32(1),
                Value::I32(0),
                Value::I32(bytes.len() as i32),
            ],
        )?;
        // The queue must own its upload even when the guest frees both.
        vm.release_domain_storage(range)?;
        vm.release_domain_storage(data)?;
        Ok(buffer)
    };
    let mut vertices = Vec::new();
    for (x, y) in [(-1f32, -1f32), (1., -1.), (1., 1.), (-1., 1.)] {
        vertices.extend(x.to_le_bytes());
        vertices.extend(y.to_le_bytes());
        vertices.extend(0f32.to_le_bytes());
        vertices.extend([255u8, 128, 0, 255]);
        vertices.extend([0; 16]); // UV, TransformID and Flags
    }
    let vb = upload(&mut vm, &vertices, 32, true)?;
    let indices: Vec<_> = [0u16, 1, 2, 0, 2, 3]
        .into_iter()
        .flat_map(u16::to_le_bytes)
        .collect();
    let ib = upload(&mut vm, &indices, 2, false)?;
    let fence = call(&mut vm, "InsertCPUFence", &[])?.unwrap();
    let f = std::slice::from_ref(&fence);
    assert_eq!(call(&mut vm, "CPUFencePassed", f)?, Some(Value::I32(0)));
    let range = vm.allocate_domain_storage(16, 8)?;
    let draw: Vec<_> = [0i32, 6, 0, 4]
        .into_iter()
        .flat_map(i32::to_le_bytes)
        .collect();
    vm.write_native(range, &draw)?;
    let mut args = [
        ib.clone(),
        vb.clone(),
        Value::I32(32),
        Value::NativeInt(range as isize),
        Value::I32(1),
    ];
    let rect = e
        .layouts
        .make(&mut vm, "UnityEngine.RectInt", &[9., 12., 29., 34.])?;
    call(&mut vm, "SetScissorRect", &[rect])?;
    {
        let gl = &mut e.gfx()?.gl;
        gl.viewport = [0., 0., 64., 64.];
        gl.projection = glam::Mat4::IDENTITY;
        gl.model_view = glam::Mat4::IDENTITY;
    }
    for expected in [[9., 18., 38., 52.], [0., 0., 64., 64.]] {
        call(&mut vm, "DrawRanges", &args)?;
        assert_eq!(call(&mut vm, "CPUFencePassed", f)?, Some(Value::I32(1)));
        let output = parts(&e, glam::Vec2::splat(64.))?;
        assert_eq!(output.len(), 1);
        let mut bounds = [f32::MAX, f32::MAX, f32::MIN, f32::MIN];
        for v in &output[0].part.vertices {
            let [x, y, ..] = v.position;
            bounds = [
                bounds[0].min(x),
                bounds[1].min(y),
                bounds[2].max(x),
                bounds[3].max(y),
            ];
            assert!((v.color[1] - 128. / 255.).abs() < 1e-6);
        }
        for (value, wanted) in bounds.into_iter().zip(expected) {
            assert!((value - wanted).abs() < 1e-4);
        }
        call(&mut vm, "DisableScissor", &[])?;
    }
    args[2] = Value::I32(36);
    assert!(call(&mut vm, "DrawRanges", &args).is_err());
    vm.release_domain_storage(range)?;
    call(&mut vm, "SyncRenderThread", &[])?;
    for buffer in [ib, vb] {
        call(&mut vm, "FreeBuffer", &[buffer])?;
    }
    assert!(uir(&e)?.buffers.is_empty());
    Ok(())
}
