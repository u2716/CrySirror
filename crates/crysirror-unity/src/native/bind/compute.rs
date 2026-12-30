// SPDX-License-Identifier: MPL-2.0
//! ComputeBuffer and ComputeShader. Buffers keep their elements on the CPU
//! so SetData/GetData/CopyCount round-trip. SM5 buffer kernels can execute
//! on the CPU with typed texture loads/stores, explicit-LOD sampling and
//! group barriers. This subset cannot advertise general compute support.
use super::{on, props};
use crate::managed;
use crate::native::{Engine, R, Shared, gfx::BufferRange, host, math::{f32_arg, put}};
use crysirror_dotnet::clr::{Runtime, Value, value::{ManagedByRef, ObjectData}};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Mutex, MutexGuard};

/// CPU kernels cover a subset of SM5, insufficient for general render pipelines.
pub(super) const GENERAL_COMPUTE: bool = false;

const CB: &str = "UnityEngine.ComputeBuffer";
const GB: &str = "UnityEngine.GraphicsBuffer";
const CS: &str = "UnityEngine.ComputeShader";

pub(super) mod modern;
pub(super) mod recorded;
pub(super) mod constant;
mod native_upload;
mod write_map;
#[cfg(test)]
mod buffer_tests;

/// Storage belongs to the CLR domain and participates in its native
/// allocation limit. Handles in managed fields are never storage addresses.
#[derive(Clone, Copy)]
pub(crate) struct Buffer {
    count: usize,
    stride: usize,
    kind: i32,
    base: usize,
    counter: u32,
    uav: BufferUav,
    /// `GraphicsBuffer.UsageFlags` or `ComputeBufferMode`.
    usage: i32,
    mapping: Option<write_map::Mapping>,
    owner: Owner,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum BufferUav {
    Ordinary,
    Counted,
    Indirect,
}

impl BufferUav {
    // CoreModule 2023.1.22f1 fields 1271..1279 and 1214..1223. The two
    // IndirectArguments literals agree, but Raw/Append/Counter do not.
    // Only the plain indirect view is established for typed DX11 writes.
    fn compute(kind: i32) -> Self {
        match kind {
            0x100 => Self::Indirect,
            k if k & (2 | 4) != 0 => Self::Counted,
            _ => Self::Ordinary,
        }
    }

    fn graphics(target: i32) -> Self {
        // CopySource and CopyDestination are orthogonal to the shader view.
        match target & !(4 | 8) {
            0x100 => Self::Indirect,
            t if t & (64 | 128) != 0 => Self::Counted,
            _ => Self::Ordinary,
        }
    }
}

#[derive(Clone, Copy)]
enum Owner {
    Standalone,
    Mesh(i32, Option<i32>, u64),
    Skin,
}

fn buffers(e: &Engine) -> R<MutexGuard<'_, BTreeMap<isize, Buffer>>> {
    e.compute_buffers.lock().map_err(|_| host("ComputeBuffer lock"))
}

static NEXT: std::sync::atomic::AtomicIsize = std::sync::atomic::AtomicIsize::new(0x4342_0000);

pub(super) fn mesh_view(e: &Engine, base: usize, count: usize, stride: usize, kind: i32,
    mesh: (i32, Option<i32>, u64)) -> R<isize> {
    let p = NEXT.fetch_add(16, std::sync::atomic::Ordering::Relaxed);
    buffers(e)?.insert(p, Buffer { count, stride, kind, base, counter: 0, uav: BufferUav::Ordinary, usage: 0, mapping: None, owner: Owner::Mesh(mesh.0, mesh.1, mesh.2) });
    Ok(p)
}

pub(crate) fn skin_view(e: &Engine, base: usize, count: usize, stride: usize, kind: i32) -> R<isize> {
    let p = NEXT.fetch_add(16, std::sync::atomic::Ordering::Relaxed);
    buffers(e)?.insert(p, Buffer { count, stride, kind, base, counter: 0, uav: BufferUav::Ordinary, usage: 0, mapping: None, owner: Owner::Skin });
    Ok(p)
}

pub(crate) fn forget_view(e: &Engine, base: usize) -> R<()> {
    buffers(e)?.retain(|_, b| matches!(b.owner, Owner::Standalone) || b.base != base);
    Ok(())
}

fn written(e: &Engine, vm: &mut Runtime, b: Buffer) -> R<()> {
    if let Owner::Mesh(id, stream, revision) = b.owner {
        super::mesh::write_view(e, vm, id, stream, revision, b.base, b.count * b.stride)?;
    }
    Ok(())
}

pub(super) fn new_buffer(e: &Engine, vm: &mut Runtime, count: i32, stride: i32, kind: i32) -> R<isize> {
    allocate_compute(e, vm, count, stride, kind, 0)
}

fn new_graphics_buffer(e: &Engine, vm: &mut Runtime, count: i32, stride: i32, target: i32) -> R<isize> {
    allocate_graphics(e, vm, count, stride, target, 0)
}

fn allocate_compute(e: &Engine, vm: &mut Runtime, count: i32, stride: i32, kind: i32, usage: i32) -> R<isize> {
    if stride % 4 != 0 {
        return Err(host("ComputeBuffer stride must be a multiple of four"));
    }
    allocate_buffer(e, vm, count, stride, kind, BufferUav::compute(kind), usage)
}

fn allocate_graphics(e: &Engine, vm: &mut Runtime, count: i32, stride: i32, target: i32, usage: i32) -> R<isize> {
    // GraphicsBuffer.InternalInitialization and IsVertexIndexOrCopyOnly:
    // Vertex | Index | CopySource | CopyDestination can store packed data.
    if target & 2 != 0 && !matches!(stride, 2 | 4) {
        return Err(host("GraphicsBuffer indices must be 16 or 32 bits"));
    }
    if target & !15 != 0 && stride % 4 != 0 {
        return Err(host("GraphicsBuffer shader stride must be a multiple of four"));
    }
    if usage & 1 != 0 && target & 8 != 0 {
        return Err(host("LockBufferForWrite is incompatible with CopyDestination"));
    }
    allocate_buffer(e, vm, count, stride, target, BufferUav::graphics(target), usage)
}

fn allocate_buffer(e: &Engine, vm: &mut Runtime, count: i32, stride: i32, kind: i32, uav: BufferUav, usage: i32) -> R<isize> {
    if count <= 0 || stride <= 0 {
        return Err(host(format!("buffer count {count} stride {stride} is invalid")));
    }
    let bytes = (count as usize).checked_mul(stride as usize)
        .filter(|n| *n <= i32::MAX as usize).ok_or_else(|| host("ComputeBuffer size overflow"))?;
    let mut table = buffers(e)?;
    let p = NEXT.fetch_add(16, std::sync::atomic::Ordering::Relaxed);
    let base = vm.allocate_domain_storage(bytes, 16)?;
    table.insert(p, Buffer { count: count as usize, stride: stride as usize, kind, base, counter: 0, uav, usage, mapping: None, owner: Owner::Standalone });
    Ok(p)
}

// The CoreModule constructor either passes the object to a void icall or
// stores the returned native int in m_Ptr. Only the latter can carry a mode,
// which managed BeginWrite checks through get_usage before mapping storage.
fn init_compute(e: &Engine, vm: &mut Runtime, a: &[Value]) -> R<Option<Value>> {
    match a {
        [Value::Object(obj), count, stride, kind] => {
            let p = new_buffer(e, vm, count.as_i32()?, stride.as_i32()?, kind.as_i32()?)?;
            if let Err(err) = vm.set_field(*obj, "m_Ptr", Value::NativeInt(p)) {
                write_map::release(e, vm, p)?;
                return Err(err);
            }
            Ok(None)
        }
        [count, stride, kind] => {
            let p = new_buffer(e, vm, count.as_i32()?, stride.as_i32()?, kind.as_i32()?)?;
            Ok(Some(Value::NativeInt(p)))
        }
        [count, stride, kind, usage] => {
            let p = allocate_compute(e, vm, count.as_i32()?, stride.as_i32()?, kind.as_i32()?, usage.as_i32()?)?;
            Ok(Some(Value::NativeInt(p)))
        }
        _ => Err(host("unsupported ComputeBuffer.InitBuffer arguments")),
    }
}

fn index(a: &Value) -> R<usize> {
    usize::try_from(a.as_i32()?).map_err(|_| host("negative buffer range"))
}

fn range(b: Buffer, offset: usize, size: usize) -> R<usize> {
    if offset.checked_add(size).is_none_or(|n| n > b.count * b.stride) {
        return Err(host("buffer byte range exceeds allocation"));
    }
    Ok(b.base + offset)
}

/// Guest-visible byte range for direct BRG loads. BufferHandle is opaque.
pub(super) fn batch_range(e: &Engine, id: u32, offset: u32, size: u32) -> R<(usize,usize)> {
    let b = buffers(e)?.get(&(id as isize)).copied().ok_or_else(||host("released batch GraphicsBuffer"))?;
    let offset = offset as usize;
    let available = (b.count*b.stride).checked_sub(offset).ok_or_else(||host("invalid batch offset"))?;
    let size = if size==0 { available } else { size as usize };
    Ok((range(b,offset,size)?,size))
}

fn lookup(e: &Engine, vm: &mut Runtime, value: &Value) -> R<Buffer> {
    let p = ptr(vm, value)?;
    buffers(e)?.get(&p).copied().ok_or_else(|| host("released buffer handle"))
}

pub(crate) fn readback_range(e: &Engine, vm: &mut Runtime, value: &Value, slice: Option<(i32,i32)>) -> R<Option<(usize, usize)>> {
    let b = lookup(e, vm, value)?;
    let (size, offset) = slice.unwrap_or(((b.count * b.stride) as i32, 0));
    if size <= 0 || offset < 0 { return Ok(None); }
    Ok(range(b, offset as usize, size as usize).ok().map(|addr| (addr, size as usize)))
}

fn transfer(e: &Engine, vm: &mut Runtime, a: &[Value], upload: bool) -> R<Option<Value>> {
    let b = lookup(e, vm, &a[0])?;
    // 6000.5+ passes a byte span over the full array. Offsets and
    // counts are still in elements, including for nonzero partial reads.
    if let Value::Struct(span) = &a[1] {
        let width = index(&a[5])?;
        if width == 0 || span.ty.generic_args.as_slice() != [vm.builtin("System.Byte")] {
            return Err(host("expected a byte span with a positive element size"));
        }
        let (begin, size) = transfer_range(index(&a[2])?, index(&a[4])?, width)?;
        let (offset, _) = transfer_range(index(&a[3])?, index(&a[4])?, width)?;
        let address = range(b, offset, size)?;
        let mut image = vm.span_image(&a[1])?;
        let end = begin.checked_add(size).ok_or_else(|| host("buffer transfer overflow"))?;
        let section = image.get_mut(begin..end).ok_or_else(|| host("buffer exceeds array span"))?;
        if size != 0 {
            if upload {
                vm.write_native(address, section)?;
                written(e, vm, b)?;
            } else {
                section.copy_from_slice(&vm.read_native(address, size)?);
                vm.span_assign_image(&a[1], &image)?;
            }
        }
        return Ok(None);
    }
    let array = a[1].as_object()?;
    let (len, ty) = match vm.heap.get(array)? {
        ObjectData::Array { elements, element_type, .. } => (elements.len(), element_type.clone()),
        _ => return Err(host("buffer transfer requires an array")),
    };
    let (managed, device, count, width) = (index(&a[2])?, index(&a[3])?, index(&a[4])?, index(&a[5])?);
    if managed.checked_add(count).is_none_or(|n| n > len) {
        return Err(host("buffer transfer exceeds managed array"));
    }
    let blank = vm.default_value(&ty)?;
    if width == 0 || vm.native_value_image(&ty, &blank)?.len() != width {
        return Err(host("buffer transfer element layout mismatch"));
    }
    let (offset, size) = transfer_range(device, count, width)?;
    let start = range(b, offset, size)?;
    for i in 0..count {
        let r = ManagedByRef::ArrayElement { array, index: managed + i };
        let at = start + i * width;
        if upload {
            let value = vm.read_byref(&r)?;
            vm.native_typed_write(at, &ty, &value)?;
        } else {
            let value = vm.native_typed_read(at, &ty)?;
            vm.write_byref(&r, value)?;
        }
    }
    if upload && size != 0 { written(e, vm, b)?; }
    Ok(None)
}

fn transfer_range(index: usize, count: usize, width: usize) -> R<(usize, usize)> {
    if width == 0 { return Err(host("zero buffer transfer element width")); }
    let bytes = |n: usize| n.checked_mul(width).ok_or_else(|| host("buffer transfer overflow"));
    Ok((bytes(index)?, bytes(count)?))
}

pub(super) fn binding_id(e: &Engine, vm: &mut Runtime, this: &Value) -> R<isize> {
    if this.is_null() {return Ok(0)}
    let id = vm.get_field(this.as_object()?, "m_Ptr")?.as_native_int()?;
    Ok(if buffers(e)?.contains_key(&id) { id } else { 0 })
}

/// (buffer, offset, size) operands of a constant buffer binding.
pub(super) fn constant_range(e: &Engine, vm: &mut Runtime, buffer: &Value, offset: &Value, size: &Value) -> R<BufferRange> {
    Ok(BufferRange { buffer: binding_id(e, vm, buffer)?, offset: index(offset)?, size: index(size)? })
}

/// The words of a bound range, or none once its buffer is released.
pub(crate) fn words(e: &Engine, vm: &mut Runtime, r: BufferRange) -> R<Option<Vec<u32>>> {
    let Some(b) = buffers(e)?.get(&r.buffer).copied() else { return Ok(None) };
    let rest = (b.count * b.stride).saturating_sub(r.offset);
    let size = if r.size == 0 { rest } else { rest.min(r.size) } & !3;
    if size == 0 {
        return Ok(None);
    }
    let bytes = vm.read_native(range(b, r.offset, size)?, size)?;
    Ok(Some(bytes.as_chunks::<4>().0.iter().map(|w| u32::from_le_bytes(*w)).collect()))
}

fn ptr(vm: &mut Runtime, this: &Value) -> R<isize> {
    match vm.get_field(this.as_object()?, "m_Ptr")? {
        Value::NativeInt(p) if p != 0 => Ok(p),
        _ => Err(host("ComputeBuffer has been released")),
    }
}

fn require_counter(b: &Buffer) -> R<()> {
    if b.uav != BufferUav::Counted {
        return Err(host("buffer has no append or counter storage"));
    }
    Ok(())
}

// CommandBuffer resolves these operations at submission time, so a prior
// dispatch or counter write on the same list is visible to the copy.
pub(super) fn set_counter(e: &Engine, vm: &mut Runtime, a: &[Value]) -> R<Option<Value>> {
    let p = ptr(vm, &a[0])?;
    let value = a[1].as_i32()? as u32;
    let mut table = buffers(e)?;
    let b = table.get_mut(&p).ok_or_else(|| host("released counter buffer"))?;
    require_counter(b)?;
    b.counter = value;
    Ok(None)
}

fn counter_copy(e: &Engine, vm: &mut Runtime, a: &[Value]) -> R<(Buffer, Buffer, usize)> {
    let [src, dst, offset] = a else { return Err(host("counter copy arguments")); };
    let from = lookup(e, vm, src)?;
    let to = lookup(e, vm, dst)?;
    require_counter(&from)?;
    let dst = range(to, index(offset)?, 4)?;
    Ok((from, to, dst))
}

pub(super) fn copy_counter(e: &Engine, vm: &mut Runtime, a: &[Value]) -> R<Option<Value>> {
    let (from, to, dst) = counter_copy(e, vm, a)?;
    vm.write_native(dst, &from.counter.to_le_bytes())?;
    written(e, vm, to)?;
    Ok(None)
}

pub(crate) mod kernel;
pub(super) mod execute;
pub(crate) mod textures;

/// Keep mutable parameters separate from the shared compiled asset.
pub(super) fn param(e: &Engine, this: &Value, key: String, v: managed::Value) -> R<()> {
    let id = e.world()?.id(this)?;
    e.gfx()?.compute_params.entry(id).or_default().insert(key, v);
    Ok(())
}

// The monolithic engine passes System.String directly on older property
// calls. Resolve through the same table as Shader.PropertyToID, including
// kernel-local resources and both names of SetTextureFromGlobal.
pub(super) fn property_id(e: &Engine, vm: &Runtime, value: &Value) -> R<i32> {
    match value {
        Value::I32(id) => Ok(*id),
        _ => {
            let name = crate::native::text(vm, value)?;
            Ok(e.gfx()?.property_id(&name))
        }
    }
}

fn texture_args<'a>(e: &Engine, vm: &Runtime, a: &'a [Value], global: bool) -> R<std::borrow::Cow<'a, [Value]>> {
    let mut args = std::borrow::Cow::Borrowed(a);
    for i in 2..=if global { 3 } else { 2 } {
        if !matches!(a[i], Value::I32(_)) {
            args.to_mut()[i] = Value::I32(property_id(e, vm, &a[i])?);
        }
    }
    Ok(args)
}

pub(super) fn bind_buffer(e:&Engine,vm:&mut Runtime,a:&[Value])->R<Option<Value>> {
    let id=binding_id(e,vm,&a[3])?;
    if id == 0 && !a[3].is_null() {
        return Err(host("released compute buffer binding"));
    }
    param(e,&a[0],format!("{}.{}",index(&a[1])?,property_id(e, vm, &a[2])?),managed::Value::Int(id as i64))?;
    Ok(None)
}

pub(super) fn bind_constant(e:&Engine,vm:&mut Runtime,a:&[Value])->R<Option<Value>> {
    let shader=e.world()?.id(&a[0])?;
    let key=(shader,a[1].as_i32()?);
    let range = if e.world()?.obj(shader)?.class == 72 {
        constant::binding(e,vm,&a[2],&a[3],&a[4])?
    } else {
        constant_range(e,vm,&a[2],&a[3],&a[4])?
    };
    if range.buffer==0 { e.gfx()?.compute_constants.remove(&key); }
    else { e.gfx()?.compute_constants.insert(key,range); }
    Ok(None)
}

pub(super) fn dispatch(e: &Engine, vm: &mut Runtime, a: &[Value]) -> R<Option<Value>> {
    let id = e.world()?.id(&a[0])?;
    let kernel = a[1].as_i32()?;
    let groups = execute::groups(e, vm, a)?;
    if groups.contains(&0) { return Ok(None); }
    let Err(reason) = execute::run(e, vm, id, kernel, groups) else { return Ok(None) };
    static REPORTED: std::sync::OnceLock<Mutex<BTreeSet<(i32,i32)>>> = std::sync::OnceLock::new();
    if REPORTED.get_or_init(Default::default).lock().map_err(|_| host("compute report lock"))?.insert((id,kernel)) {
        let name = kernel::label(e, id, kernel)?.unwrap_or_default();
        let shader = e.world()?.obj(id)?.name.clone();
        e.warn(format!("ComputeShader {shader} kernel {name}: dispatch failed: {reason}"));
    }
    Ok(None)
}

pub(crate) fn install(vm: &mut Runtime, e: &Shared) {
    on(vm, e, "UnityEngine.Material", &["SetBuffer"], 2, false, |e, vm, a| {
        let id = e.world()?.id(&a[0])?;
        let name = crate::native::text(vm, &a[1])?;
        if a[2].is_null() {
            e.gfx()?.material_buffers.remove(&(id, name));
        } else {
            let p = ptr(vm, &a[2])?;
            if !buffers(e)?.contains_key(&p) {return Err(host("invalid ComputeBuffer"));}
            e.gfx()?.material_buffers.insert((id, name), p);
        }
        Ok(None)
    });
    // ---- ComputeBuffer ----
    for arity in [3, 4] {
        on(vm, e, CB, &["InitBuffer"], arity, true, init_compute);
    }
    on(vm, e, CB, &["DestroyBuffer"], 1, true, |e, vm, a| {
        if let Value::NativeInt(p) = vm.get_field(a[0].as_object()?, "m_Ptr")? {
            write_map::release(e, vm, p)?;
        }
        vm.set_field(a[0].as_object()?, "m_Ptr", Value::NativeInt(0))?;
        Ok(None)
    });
    on(vm, e, CB, &["get_count"], 0, false, |e, vm, a| Ok(Some(Value::I32(lookup(e, vm, &a[0])?.count as i32))));
    on(vm, e, CB, &["get_stride"], 0, false, |e, vm, a| Ok(Some(Value::I32(lookup(e, vm, &a[0])?.stride as i32))));
    on(vm, e, CB, &["IsValid"], 0, false, |e, vm, a| {
        let valid = matches!(vm.get_field(a[0].as_object()?, "m_Ptr")?, Value::NativeInt(p) if p != 0 && buffers(e).is_ok_and(|b| b.contains_key(&p)));
        Ok(Some(Value::I32(i32::from(valid))))
    });
    for owner in [CB, GB] {
        on(vm, e, owner, &["InternalSetData"], 5, false, |e, vm, a| transfer(e, vm, a, true));
    }
    on(vm, e, CB, &["InternalGetData"], 5, false, |e, vm, a| transfer(e, vm, a, false));
    on(vm, e, CB, &["SetCounterValue"], 1, false, set_counter);
    on(vm, e, CB, &["CopyCount"], 3, true, copy_counter);
    for owner in [CB, GB] {
        on(vm, e, owner, &["InternalSetNativeData"], 5, false, native_upload::apply);
        // No native graphics buffer object is exposed.
        on(vm, e, owner, &["GetNativeBufferPtr"], 0, false, |_, _, _| Ok(Some(Value::NativeInt(0))));
    }
    // Buffer names are a graphics-debugger label.
    on(vm, e, CB, &["SetName"], 1, false, |_, _, _| Ok(None));
    // GraphicsBuffer (2019.4) shares the CPU buffers.
    on(vm, e, GB, &["InitBuffer"], 3, true, |e, vm, a| Ok(Some(Value::NativeInt(new_graphics_buffer(e, vm, a[1].as_i32()?, a[2].as_i32()?, a[0].as_i32()?)?))));
    on(vm, e, GB, &["DestroyBuffer"], 1, true, |e, vm, a| {
        if let Value::NativeInt(p) = vm.get_field(a[0].as_object()?, "m_Ptr")? {
            write_map::release(e, vm, p)?;
        }
        vm.set_field(a[0].as_object()?, "m_Ptr", Value::NativeInt(0))?;
        Ok(None)
    });
    on(vm, e, GB, &["get_count"], 0, false, |e, vm, a| Ok(Some(Value::I32(lookup(e, vm, &a[0])?.count as i32))));
    on(vm, e, GB, &["get_stride"], 0, false, |e, vm, a| Ok(Some(Value::I32(lookup(e, vm, &a[0])?.stride as i32))));
    on(vm, e, CB, &["INTERNAL_CALL_GetNativeBufferPtr"], 2, true, |e, vm, a| {
        let p = binding_id(e, vm, &a[0])?;
        if p == 0 {
            return Err(host("released ComputeBuffer handle"));
        }
        put(vm, &a[1], Value::NativeInt(p))?;
        Ok(None)
    });

    modern::install(vm, e);

    // ---- ComputeShader ----
    on(vm, e, CS, &["IsSupported"], 1, false, |e, _, a| {
        let id = e.world()?.id(&a[0])?;
        let supported = execute::supported(e, id, a[1].as_i32()?)?;
        Ok(Some(Value::I32(i32::from(supported))))
    });
    on(vm, e, CS, &["FindKernel"], 1, false, |e, vm, a| {
        let id = e.world()?.id(&a[0])?;
        let name = crate::native::text(vm, &a[1])?;
        let found = kernel::find(e, id, &name)?;
        match found {
            Some(i) => Ok(Some(Value::I32(i as i32))),
            None => Err(host(format!("ComputeShader kernel {name} not found"))),
        }
    });
    on(vm, e, CS, &["HasKernel"], 1, false, |e, vm, a| {
        let id = e.world()?.id(&a[0])?;
        let name = crate::native::text(vm, &a[1])?;
        Ok(Some(Value::I32(i32::from(kernel::find(e, id, &name)?.is_some()))))
    });
    on(vm, e, CS, &["GetKernelThreadGroupSizes"], 4, false, |e, vm, a| {
        let id = e.world()?.id(&a[0])?;
        let dims = kernel::group_size(e, id, a[1].as_i32()?)?;
        for (out, lanes) in a[2..5].iter().zip(dims) {
            put(vm, out, Value::I32(lanes as i32))?;
        }
        Ok(None)
    });
    install_parameters(vm, e, CS);
    on(vm, e, CS, &["SetBuffer"], 3, false, bind_buffer);
    for (name, arity) in [("SetTexture",3), ("SetTexture",4), ("SetRenderTexture",5)] {
        on(vm, e, CS, &[name], arity, false, |e, vm, a| {
            let texture=e.world()?.try_id(&a[3]);
            textures::set(e, &texture_args(e, vm, a, false)?, texture)?;
            Ok(None)
        });
    }
    on(vm, e, CS, &["SetTextureFromGlobal"], 3, false, |e, vm, a| {
        textures::set_global(e, &texture_args(e, vm, a, true)?)?;
        Ok(None)
    });
    on(vm, e, CS, &["Dispatch"], 4, false, dispatch);
    on(vm, e, CS, &["Internal_DispatchIndirect"], 3, false, dispatch);
}

/// Store light indices as raw 32-bit words, as with SetData(NativeArray).
pub(super) fn fill_indices(e: &Engine, vm:&mut Runtime,buffer:&Value,indices:&[i32])->R<()>{
    let p=ptr(vm,buffer)?;
    let b=buffers(e)?.get(&p).copied().ok_or_else(||host("released light-index buffer"))?;
    if b.stride!=4 || b.count<indices.len(){return Err(host("light-index buffer capacity or stride mismatch"))}
    for (i,v) in indices.iter().enumerate(){vm.write_native(b.base + i * 4, &v.to_le_bytes())?;}
    written(e, vm, b)
}


// Unity 2017 RVA 471D80 reads the first word of each cull row and
// uploads a contiguous Int32 stream. The current CPU ComputeBuffer adapter
// consumes real raw words with stride 4; other byte-stride overlays are not
// exposed as supported here.
pub(super) fn fill_indices_2017(
    e: &Engine,
    vm: &mut Runtime,
    buffer: &Value,
    indices: &[i32],
) -> R<()> {
    const CAPACITY: &str =
        "FillLightIndices Compute buffer size must be big enough to hold the full light index count.";
    if buffer.is_null() {
        e.warn(CAPACITY);
        return Ok(());
    }
    let p = vm.get_field(buffer.as_object()?, "m_Ptr")?.as_native_int()?;
    let mut all = buffers(e)?;
    let Some(b) = all.get_mut(&p) else {
        e.warn(CAPACITY);
        return Ok(());
    };
    if b.count.saturating_mul(b.stride) < indices.len().saturating_mul(4) {
        e.warn(CAPACITY);
        return Ok(());
    }
    if indices.is_empty() {
        return Ok(());
    }
    if b.stride != 4 {
        return Err(host("Unity 2017 light-index upload requires a CPU stride-4 buffer"));
    }
    for (i, v) in indices.iter().enumerate() {
        vm.write_native(b.base + i * 4, &v.to_le_bytes())?;
    }
    Ok(())
}

/// Both programmable stages own a per-asset constant sheet.
pub(super) fn install_parameters(vm: &mut Runtime, e: &Shared, ty: &str) {
    on(vm, e, ty, &["SetFloat"], 2, false, |e, vm, a| param(e, &a[0], property_id(e, vm, &a[1])?.to_string(), managed::Value::Float(f64::from(f32_arg(&a[2])?))).map(|_| None));
    on(vm, e, ty, &["SetInt"], 2, false, |e, vm, a| param(e, &a[0], property_id(e, vm, &a[1])?.to_string(), managed::Value::Int(i64::from(a[2].as_i32()?))).map(|_| None));
    for (names, arity, vector, is_static) in [
        (&["SetVector_Injected"][..], 2usize, true, false), (&["INTERNAL_CALL_SetVector"], 3, true, true),
        (&["SetMatrix_Injected"], 2, false, false), (&["INTERNAL_CALL_SetMatrix"], 3, false, true),
    ] {
        if ty != CS && is_static { continue; }
        on(vm, e, ty, names, arity, is_static, move |e, vm, a| {
            let v = if vector { e.layouts.vec4(vm, &a[2])?.to_array().to_vec() } else { e.layouts.mat4(vm, &a[2])?.to_cols_array().to_vec() };
            param(e, &a[0], property_id(e, vm, &a[1])?.to_string(), managed::Value::Floats(v))?;
            Ok(None)
        });
    }
    for name in ["Internal_SetFloats", "SetFloatArray", "Internal_SetInts", "SetIntArray", "SetVectorArray", "SetMatrixArray"] {
        let kind = match name {
            "Internal_SetInts" | "SetIntArray" => ArrayKind::Ints,
            "SetVectorArray" if ty == CS => ArrayKind::Vectors,
            "SetMatrixArray" if ty == CS => ArrayKind::Matrices,
            _ => ArrayKind::Floats,
        };
        on(vm, e, ty, &[name], 2, false, move |e, vm, a| {
            let value = parameter_array(e, vm, &a[2], kind)?;
            param(e, &a[0], property_id(e, vm, &a[1])?.to_string(), value)?;
            Ok(None)
        });
    }
}

#[derive(Clone, Copy)]
enum ArrayKind {
    Floats,
    Ints,
    Vectors,
    Matrices,
}

// Direct setters and deferred commands must preserve the same 32-bit
// integer payloads. Floating-point conversion would round large integers.
fn parameter_array(e: &Engine, vm: &mut Runtime, array: &Value, kind: ArrayKind) -> R<managed::Value> {
    let values = match array {
        Value::Null => Vec::new(),
        Value::Struct(_) => super::renamed6000::elements(vm, array)?,
        _ => vm.array_values(array)?,
    };
    // Struct arrays retain element boundaries. A float2[] still receives
    // one Vector4 per element; flattening here would read .zw as the next .xy.
    if matches!(kind, ArrayKind::Vectors | ArrayKind::Matrices) {
        let mut elements = Vec::with_capacity(values.len());
        for v in values {
            let lanes = match kind {
                ArrayKind::Vectors => e.layouts.vec4(vm, &v)?.to_array().to_vec(),
                _ => e.layouts.mat4(vm, &v)?.to_cols_array().to_vec(),
            };
            elements.push(managed::Value::Floats(lanes));
        }
        return Ok(managed::Value::Array(elements));
    }
    if matches!(kind, ArrayKind::Ints) {
        let mut raw = Vec::with_capacity(values.len() * 4);
        for v in values {
            raw.extend_from_slice(&v.as_i32()?.to_le_bytes());
        }
        return Ok(managed::Value::Bytes(raw));
    }
    let mut flat = Vec::new();
    for value in values {
        match value {
            Value::Struct(ref sv) => {
                let name = vm.type_name(&sv.ty)?;
                flat.extend(e.layouts.read(vm, &name, &value)?);
            }
            Value::I32(i) => flat.push(i as f32),
            other => flat.push(f32_arg(&other)?),
        }
    }
    Ok(managed::Value::Floats(flat))
}

pub(super) fn live_handle(e:&Engine, handle:u32)->R<isize> {
    let p=handle as isize;
    Ok(if buffers(e)?.contains_key(&p) { p } else { 0 })
}
