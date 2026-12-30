// SPDX-License-Identifier: MPL-2.0
//! A managed string is a sequence of UTF-16 code units. A CLR handoff
//! must not normalize isolated surrogates or truncate at an embedded NUL.
use super::*;
use std::borrow::Cow;

pub(super) fn read(m: &mut Machine, vm: &mut Runtime, ptr: u64) -> Res<Value> {
    let len = m.call(Il2Cpp::export_addr(m, "il2cpp_string_length")?, &[ptr])? as i32;
    let bytes = usize::try_from(len)
        .ok()
        .and_then(|len| len.checked_mul(2))
        .ok_or_else(|| Stop::Error("invalid guest string length".into()))?;
    let chars = m.call(Il2Cpp::export_addr(m, "il2cpp_string_chars")?, &[ptr])?;
    let units = m
        .read(chars, bytes)?
        .chunks_exact(2)
        .map(|u| u16::from_le_bytes([u[0], u[1]]))
        .collect();
    Ok(Value::Object(clr(vm.string_utf16(units))?))
}

/// The result only borrows the caller's scratch space. Release the world
/// before calling the guest, even if the name fits on the stack.
pub(super) fn name_units<'a>(name: &str, scratch: &'a mut [u16]) -> Cow<'a, [u16]> {
    let mut units = name.encode_utf16();
    for i in 0..scratch.len() {
        let Some(unit) = units.next() else { return Cow::Borrowed(&scratch[..i]); };
        scratch[i] = unit;
    }
    let Some(next) = units.next() else { return Cow::Borrowed(scratch); };
    // UTF-8 byte length bounds the number of UTF-16 code units.
    let mut out = Vec::with_capacity(name.len());
    out.extend_from_slice(scratch);
    out.push(next);
    out.extend(units);
    Cow::Owned(out)
}

fn guest_bytes(units: &[u16]) -> Cow<'_, [u8]> {
    #[cfg(target_endian = "little")]
    { Cow::Borrowed(bytemuck::cast_slice(units)) }
    #[cfg(target_endian = "big")]
    { Cow::Owned(units.iter().flat_map(|v| v.to_le_bytes()).collect()) }
}

pub(super) fn new(m: &mut Machine, units: &[u16]) -> Res<u64> {
    let length =
        i32::try_from(units.len()).map_err(|_| Stop::Error("guest string too long".into()))?;
    let entry = Il2Cpp::export_addr(m, "il2cpp_string_new_utf16")?;
    let bytes = guest_bytes(units);
    let ptr = m.alloc(bytes.len().max(2) as u64)?;
    let result = m
        .write(ptr, &bytes)
        .and_then(|()| m.call(entry, &[ptr, length as u64]));
    m.dealloc(ptr);
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn object_name_utf16_handles_rename_and_surrogate_at_stack_boundary() {
        let mut scratch = [0; 64];
        let mut current = String::new();
        for name in [
            "長い名前\0🙂".to_owned(),
            "日".repeat(64),
            format!("{}🙂", "a".repeat(63)),
            "名".repeat(4096),
            "短".to_owned(),
            String::new(),
        ] {
            current.clone_from(&name);
            let units = name_units(&current, &mut scratch);
            current.clear();
            let expected: Vec<_> = name.encode_utf16().collect();
            assert_eq!(units.as_ref(), expected.as_slice());
            assert_eq!(matches!(units, Cow::Borrowed(_)), expected.len() <= 64);
        }
    }

    #[test]
    fn guest_string_bytes_preserve_nul_and_isolated_surrogates() {
        let units = [0xd800, 0, 0xdc01, 0x65e5];
        let bytes = guest_bytes(&units);
        assert_eq!(bytes.as_ref(), &[0, 0xd8, 0, 0, 1, 0xdc, 0xe5, 0x65]);
        #[cfg(target_endian = "little")]
        assert_eq!(bytes.as_ptr(), units.as_ptr().cast::<u8>());
    }
}
