// SPDX-License-Identifier: MPL-2.0
//! ComputeShader and CommandBuffer pass constant offsets and sizes in bytes.
//! Validate the original view before narrowing it to the kernel declaration.
//! The CPU SM5 interpreter consumes words. This does not impose any particular
//! graphics device's additional dynamic-offset alignment.
use super::*;

pub(super) fn checked_size(e: &Engine, r: BufferRange) -> R<usize> {
    let b = buffers(e)?
        .get(&r.buffer)
        .copied()
        .ok_or_else(|| host("released compute constant buffer"))?;
    let available = (b.count * b.stride)
        .checked_sub(r.offset)
        .ok_or_else(|| host("invalid constant buffer offset"))?;
    // BufferRange::whole and a binding with size zero both expose the tail.
    let len = if r.size == 0 { available } else { r.size };
    if len == 0 || len > available || len % 4 != 0 || r.offset % 4 != 0 {
        return Err(host(
            "compute constant buffer must contain a bounded range of whole words",
        ));
    }
    Ok(len)
}

pub(in crate::native::bind) fn binding(
    e: &Engine,
    vm: &mut Runtime,
    buffer: &Value,
    offset: &Value,
    size: &Value,
) -> R<BufferRange> {
    let r = constant_range(e, vm, buffer, offset, size)?;
    // Only an explicit null unbinds. A disposed wrapper must leave the
    // previous property intact, including when recording a deferred command.
    if !buffer.is_null() {
        checked_size(e, r)?;
    }
    Ok(r)
}

pub(super) fn read(e: &Engine, vm: &mut Runtime, mut r: BufferRange, layout: usize) -> R<Vec<u32>> {
    let len = checked_size(e, r)?;
    if layout == 0 {
        return Ok(vec![]);
    }
    // DXBC handles out-of-view constant reads. Do not expose the adjacent
    // words of a larger backing buffer or fabricate a longer source range.
    r.size = len.min(layout);
    words(e, vm, r)?.ok_or_else(|| host("released compute constant buffer"))
}
