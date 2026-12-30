// SPDX-License-Identifier: MPL-2.0
//! NativeArray pointers belong to the calling player. Buffer storage is
//! CLR-owned even when the upload originated in an IL2CPP guest.
use super::*;

fn address(src: &Value, start: usize, len: usize) -> R<usize> {
    let base = src.as_native_int()? as usize;
    if len != 0 && base == 0 {
        return Err(host("null native buffer source"));
    }
    let at = base
        .checked_add(start)
        .ok_or_else(|| host("native buffer offset overflow"))?;
    at.checked_add(len)
        .ok_or_else(|| host("native buffer range overflow"))?;
    Ok(at)
}

fn guest_bytes(_e: &Engine, _at: usize, _len: usize) -> R<Option<Vec<u8>>> {
    #[cfg(feature = "il2cpp-guest")]
    {
        crate::player_il2cpp::guest_memory(_e, |m| m.read(_at as _, _len))
    }
    #[cfg(not(feature = "il2cpp-guest"))]
    {
        Ok(None)
    }
}

pub(super) fn snapshot(
    e: &Engine,
    vm: &mut Runtime,
    src: &Value,
    start: usize,
    len: usize,
) -> R<Vec<u8>> {
    let at = address(src, start, len)?;
    if len == 0 {
        return Ok(Vec::new());
    }
    match guest_bytes(e, at, len)? {
        Some(bytes) => Ok(bytes),
        None => vm.read_native(at, len),
    }
}

pub(super) fn apply(e: &Engine, vm: &mut Runtime, args: &[Value]) -> R<Option<Value>> {
    let [dst, src, from, to, count, width] = args else {
        return Err(host("native buffer upload arguments"));
    };
    let b = lookup(e, vm, dst)?;
    let (count, width) = (index(count)?, index(width)?);
    let (start, len) = transfer_range(index(from)?, count, width)?;
    let (offset, _) = transfer_range(index(to)?, count, width)?;
    let dest = range(b, offset, len)?;
    let at = address(src, start, len)?;
    if len != 0 {
        match guest_bytes(e, at, len)? {
            Some(bytes) => vm.write_native(dest, &bytes)?,
            None => vm.move_guest_memory(dest, at, len)?,
        }
        written(e, vm, b)?;
    }
    Ok(None)
}

#[test]
fn native_upload_checks_source_before_offset() {
    assert_eq!(address(&Value::NativeInt(8), 4, 12).unwrap(), 12);
    assert_eq!(address(&Value::NativeInt(0), 0, 0).unwrap(), 0);
    assert!(address(&Value::NativeInt(0), 16, 4).is_err());
    assert!(address(&Value::NativeInt(-2), 2, 1).is_err());
    assert!(address(&Value::NativeInt(-2), 1, 1).is_err());
}
