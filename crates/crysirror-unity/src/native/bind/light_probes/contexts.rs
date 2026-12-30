// SPDX-License-Identifier: MPL-2.0
//! CoreModule LightProbesQuery stores an opaque IntPtr, also copied into
//! the deferred disposal job. Only Destroy retires it. A copied struct must
//! never alias a new query, even when another engine has live contexts.
use super::{Engine, R, Runtime, Value, Vec3, current_probes, host, query};
use crysirror_dotnet::clr::Error;
use std::sync::atomic::{AtomicIsize, Ordering};

fn disposed() -> Error {
    Error::Managed {
        type_name: "System.ObjectDisposedException".into(),
        message: "The LightProbesQuery is already disposed.".into(),
        stack_trace: vec![],
    }
}

pub(super) fn create(e: &Engine, _: &mut Runtime, _: &[Value]) -> R<Option<Value>> {
    static NEXT: AtomicIsize = AtomicIsize::new(1);
    let id = NEXT
        .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_add(1))
        .map_err(|_| host("LightProbesQuery handle space exhausted"))?;
    e.probes
        .lock()
        .map_err(|_| host("probe lock"))?
        .queries
        .insert(id);
    Ok(Some(Value::NativeInt(id)))
}

pub(super) fn destroy(e: &Engine, _: &mut Runtime, a: &[Value]) -> R<Option<Value>> {
    let [context] = a else {
        return Err(host("unexpected LightProbesQuery.Destroy ABI"));
    };
    let id = context.as_native_int()?;
    if !e
        .probes
        .lock()
        .map_err(|_| host("probe lock"))?
        .queries
        .remove(&id)
    {
        return Err(disposed());
    }
    Ok(None)
}

pub(super) fn require(e: &Engine, context: &Value) -> R<()> {
    let id = context.as_native_int()?;
    if !e
        .probes
        .lock()
        .map_err(|_| host("probe lock"))?
        .queries
        .contains(&id)
    {
        return Err(disposed());
    }
    Ok(())
}

pub(super) fn batch(e: &Engine, vm: &mut Runtime, a: &[Value]) -> R<Option<Value>> {
    let [context, positions, indices, light, mask, count] = a else {
        return Err(host("unexpected LightProbesQuery batch ABI"));
    };
    require(e, context)?;
    let n = usize::try_from(count.as_i32()?).map_err(|_| host("negative light probe count"))?;
    if n == 0 {
        return Ok(None);
    }
    // The NativeArray wrapper requires all four arrays to cover count.
    // Validate every span before overwriting even the first in/out index.
    let checked = |v: &Value, stride: usize| -> R<(usize, usize)> {
        let address = v.as_native_int()? as usize;
        let len = n
            .checked_mul(stride)
            .ok_or_else(|| host("light probe byte count overflow"))?;
        vm.check_guest_range(address, len)?;
        Ok((address, len))
    };
    let (positions, pos_bytes) = checked(positions, 12)?;
    let (indices, index_bytes) = checked(indices, 4)?;
    let (light, sh_bytes) = checked(light, 27 * 4)?;
    let (mask, mask_bytes) = checked(mask, 16)?;
    let points = vm.read_native(positions, pos_bytes)?;
    let cells = vm.read_native(indices, index_bytes)?;
    let pr = current_probes(e, vm)?;
    let mut found = Vec::with_capacity(index_bytes);
    let mut sh_rows = Vec::with_capacity(sh_bytes);
    let mut masks = Vec::with_capacity(mask_bytes);
    for (point, cell) in points.chunks_exact(12).zip(cells.chunks_exact(4)) {
        let p = Vec3::from_array(std::array::from_fn(|i| {
            f32::from_le_bytes(point[i * 4..i * 4 + 4].try_into().unwrap())
        }));
        let start = i32::from_le_bytes(cell.try_into().unwrap());
        let (cell, (sh, occlusion)) = query(e, &pr, p, start)?;
        found.extend(cell.to_le_bytes());
        sh_rows.extend(sh.iter().flat_map(|v| v.to_le_bytes()));
        masks.extend(occlusion.iter().flat_map(|v| v.to_le_bytes()));
    }
    vm.write_native(indices, &found)?;
    vm.write_native(light, &sh_rows)?;
    vm.write_native(mask, &masks)?;
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::native::session::empty_engine;

    #[test]
    fn copied_handles_expire_only_on_destroy_and_do_not_cross_engines() -> anyhow::Result<()> {
        let e = empty_engine("2022.2.23f1", [64, 64]);
        let other = empty_engine("2022.2.23f1", [64, 64]);
        let mut vm = Runtime::with_game_config(Default::default());
        let a = create(&e, &mut vm, &[])?.unwrap();
        let b = create(&e, &mut vm, &[])?.unwrap();
        let foreign = create(&other, &mut vm, &[])?.unwrap();
        assert_ne!(a, b);
        assert!(require(&e, &foreign).is_err());
        assert!(require(&other, &a).is_err());
        let zero = Value::NativeInt(0);
        let mut args = [
            a.clone(),
            zero.clone(),
            zero.clone(),
            zero.clone(),
            zero,
            Value::I32(0),
        ];
        batch(&e, &mut vm, &args)?;
        destroy(&e, &mut vm, std::slice::from_ref(&a))?;
        assert!(destroy(&e, &mut vm, &[a]).is_err());
        assert!(
            matches!(batch(&e, &mut vm, &args), Err(Error::Managed { type_name, .. }) if type_name == "System.ObjectDisposedException")
        );
        assert!(
            matches!(super::super::query_single(&e, &mut vm, &args[..5]), Err(Error::Managed { type_name, .. }) if type_name == "System.ObjectDisposedException")
        );
        args[0] = b;
        batch(&e, &mut vm, &args)?;
        Ok(())
    }

    #[test]
    fn undersized_occlusion_buffer_leaves_all_results_untouched() -> anyhow::Result<()> {
        let e = empty_engine("2022.2.23f1", [64, 64]);
        let mut vm = Runtime::with_game_config(Default::default());
        let id = create(&e, &mut vm, &[])?.unwrap();
        let base = vm.allocate_domain_storage(139, 8)?;
        let ptr = |offset: usize| Value::NativeInt((base + offset) as isize);
        let args = [id, ptr(0), ptr(12), ptr(16), ptr(124), Value::I32(1)];
        vm.write_native(base, &[0xa5; 139])?;
        assert!(batch(&e, &mut vm, &args).is_err());
        assert_eq!(vm.read_native(base, 139)?, [0xa5; 139]);
        vm.release_domain_storage(base)?;
        Ok(())
    }
}
