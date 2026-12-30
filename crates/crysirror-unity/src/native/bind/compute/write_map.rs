// SPDX-License-Identifier: MPL-2.0
//! ComputeBuffer.BeginWrite/EndWrite and GraphicsBuffer.LockBufferForWrite/
//! UnlockBufferAfterWrite multiply each operand by UnsafeUtility.SizeOf<T>
//! before invoking the icall. No argument here is in buffer-stride units.
//! The player writes directly into an allocation bounded by the requested
//! byte range. Only End publishes the prefix, even on a partial write.
#[cfg(feature = "il2cpp-guest")]
use super::super::player_buffer::Buffer as PlayerBuffer;
use super::*;
use crysirror_dotnet::clr::runtime::NativeBufferBorrow;

// Only the live table entry may retire a mapping. Dispatch snapshots of
// Buffer have no authority to publish or release their copied descriptors.
#[derive(Clone, Copy)]
pub(super) struct Mapping {
    offset: usize,
    len: usize,
    storage: Storage,
}

#[derive(Clone, Copy)]
enum Storage {
    Empty,
    Clr(usize, NativeBufferBorrow),
    #[cfg(feature = "il2cpp-guest")]
    Guest(u64),
}

impl Mapping {
    fn create(_e: &Engine, vm: &mut Runtime, source: usize, offset: usize, len: usize) -> R<Self> {
        if len == 0 {
            return Ok(Self {
                offset,
                len,
                storage: Storage::Empty,
            });
        }
        #[cfg(feature = "il2cpp-guest")]
        if crate::player_il2cpp::guest_memory(_e, |_| Ok(()))?.is_some() {
            let bytes = vm.read_native(source, len)?;
            let at = match PlayerBuffer::copy(_e, vm, &bytes)? {
                PlayerBuffer::Guest(at) => at,
                other => {
                    other.release(_e, vm)?;
                    return Err(host("inactive buffer write player"));
                }
            };
            return Ok(Self {
                offset,
                len,
                storage: Storage::Guest(at),
            });
        }
        // Preserve bytes the caller does not change in the published prefix.
        // CLR copies in bounded chunks and accounts for the mapped storage.
        let at = vm.allocate_domain_storage(len, 16)?;
        let lease = vm
            .move_guest_memory(at, source, len)
            .and_then(|()| vm.borrow_native_buffer(at, len));
        let lease = match lease {
            Ok(lease) => lease,
            Err(err) => {
                vm.release_domain_storage(at)?;
                return Err(err);
            }
        };
        Ok(Self {
            offset,
            len,
            storage: Storage::Clr(at, lease),
        })
    }

    fn address(self) -> usize {
        match self.storage {
            Storage::Empty => 0,
            Storage::Clr(at, _) => at,
            #[cfg(feature = "il2cpp-guest")]
            Storage::Guest(at) => at as usize,
        }
    }

    fn retire(self, _e: &Engine, vm: &mut Runtime, dest: usize, count: usize) -> R<()> {
        match self.storage {
            Storage::Empty => Ok(()),
            Storage::Clr(at, lease) => {
                if vm.borrow_native_buffer(at, self.len)? != lease {
                    return Err(host("expired buffer write mapping"));
                }
                let copy = if count == 0 {
                    Ok(())
                } else {
                    vm.move_guest_memory(dest, at, count)
                };
                let release = vm.release_domain_storage(at);
                copy.and(release)
            }
            #[cfg(feature = "il2cpp-guest")]
            Storage::Guest(at) => {
                let copy = if count == 0 {
                    Ok(())
                } else {
                    crate::player_il2cpp::guest_memory(_e, |m| m.read(at, count))
                        .and_then(|image| image.ok_or_else(|| host("inactive buffer write player")))
                        .and_then(|bytes| vm.write_native(dest, &bytes))
                };
                let release = PlayerBuffer::Guest(at).release(_e, vm);
                copy.and(release)
            }
        }
    }
}

pub(super) fn begin(
    e: &Engine,
    vm: &mut Runtime,
    p: isize,
    owner: &str,
    offset: usize,
    len: usize,
) -> R<usize> {
    let mut table = buffers(e)?;
    let b = table
        .get_mut(&p)
        .ok_or_else(|| host("released write buffer"))?;
    // The original wrappers check SubUpdates and LockBufferForWrite
    // respectively before converting this pointer into a NativeArray<T>.
    let allowed = match owner {
        CB => b.usage == 4,
        GB => b.usage & 1 != 0,
        _ => false,
    };
    if !allowed || !matches!(b.owner, Owner::Standalone) {
        return Err(host("buffer was not created for mapped writes"));
    }
    if b.mapping.is_some() {
        return Err(host("buffer already mapped for writing"));
    }
    let source = range(*b, offset, len)?;
    let map = Mapping::create(e, vm, source, offset, len)?;
    b.mapping = Some(map);
    Ok(map.address())
}

pub(super) fn end(e: &Engine, vm: &mut Runtime, p: isize, count: usize) -> R<()> {
    // The copy does not call managed code. Keep the slot locked until the
    // prefix has been published and the old write pointer retired.
    let mut table = buffers(e)?;
    let b = table
        .get_mut(&p)
        .ok_or_else(|| host("released write buffer"))?;
    let map = b
        .mapping
        .ok_or_else(|| host("buffer has no active write mapping"))?;
    if count > map.len {
        return Err(host("bytesWritten exceeds mapped buffer range"));
    }
    let dest = range(*b, map.offset, count)?;
    b.mapping = None;
    map.retire(e, vm, dest, count)
}

pub(super) fn release(e: &Engine, vm: &mut Runtime, p: isize) -> R<()> {
    let Some(b) = buffers(e)?.remove(&p) else {
        return Ok(());
    };
    // ComputeBuffer and GraphicsBuffer share the material and global tables.
    // Remove only references to this identity, preserving newer bindings.
    let detach = e.gfx().map(|mut g| {
        g.material_buffers.retain(|_, handle| *handle != p);
        g.material_constants.retain(|_, view| view.buffer != p);
        g.global_buffers.retain(|_, handle| *handle != p);
        g.global_constants.retain(|_, view| view.buffer != p);
    });
    if !matches!(b.owner, Owner::Standalone) {
        return detach;
    }
    let cancel = b.mapping.map_or(Ok(()), |m| m.retire(e, vm, b.base, 0));
    let release = vm.release_domain_storage(b.base);
    cancel.and(release).and(detach)
}

#[test]
fn mapped_writes_publish_byte_prefixes_and_revoke_player_access() -> anyhow::Result<()> {
    let mut vm = Runtime::with_game_config(Default::default());
    let e = crate::native::session::empty_engine("", [32, 32]);
    for (owner, p) in [
        (CB, allocate_compute(&e, &mut vm, 2, 8, 0, 4)?),
        (GB, allocate_graphics(&e, &mut vm, 8, 2, 2, 1)?),
    ] {
        let base = buffers(&e)?[&p].base;
        vm.fill_guest_memory(base, 0xcc, 16)?;
        assert!(end(&e, &mut vm, p, 1).is_err());
        assert!(begin(&e, &mut vm, p, owner, 12, 5).is_err());
        assert!(begin(&e, &mut vm, p, owner, usize::MAX, 1).is_err());
        let at = begin(&e, &mut vm, p, owner, 3, 8)?;
        assert!(begin(&e, &mut vm, p, owner, 0, 1).is_err());
        assert_eq!(vm.domain_storage_length(at), Some(8));
        vm.write_native(at, &[1, 2, 3, 4, 5, 6, 7, 8])?;
        assert!(vm.write_native(at + 7, &[0, 0]).is_err());
        assert!(end(&e, &mut vm, p, 9).is_err());
        assert_eq!(vm.read_native(base, 16)?, [0xcc; 16]);
        end(&e, &mut vm, p, 5)?;
        assert!(vm.read_native(at, 1).is_err());
        assert!(end(&e, &mut vm, p, 0).is_err());
        let mut expected = [0xcc; 16];
        expected[3..8].copy_from_slice(&[1, 2, 3, 4, 5]);
        assert_eq!(vm.read_native(base, 16)?, expected);
        let at = begin(&e, &mut vm, p, owner, 2, 4)?;
        vm.fill_guest_memory(at, 0x99, 4)?;
        end(&e, &mut vm, p, 0)?;
        assert_eq!(vm.read_native(base, 16)?, expected);
        begin(&e, &mut vm, p, owner, 16, 0)?;
        assert!(end(&e, &mut vm, p, 1).is_err());
        end(&e, &mut vm, p, 0)?;
        let pending = begin(&e, &mut vm, p, owner, 4, 12)?;
        release(&e, &mut vm, p)?;
        assert!(vm.read_native(base, 1).is_err());
        assert!(vm.read_native(pending, 1).is_err());
        assert!(end(&e, &mut vm, p, 4).is_err());
    }
    Ok(())
}

#[test]
fn mapped_writes_require_usage_and_a_live_storage_generation() -> anyhow::Result<()> {
    let mut vm = Runtime::with_game_config(Default::default());
    let e = crate::native::session::empty_engine("", [32, 32]);
    for (owner, p) in [
        (CB, new_buffer(&e, &mut vm, 2, 4, 0)?),
        (GB, new_graphics_buffer(&e, &mut vm, 2, 4, 1)?),
    ] {
        assert!(begin(&e, &mut vm, p, owner, 0, 4).is_err());
        release(&e, &mut vm, p)?;
    }
    let p = allocate_compute(&e, &mut vm, 2, 4, 0, 4)?;
    let base = buffers(&e)?[&p].base;
    vm.fill_guest_memory(base, 0x31, 8)?;
    let mapping = begin(&e, &mut vm, p, CB, 0, 4)?;
    vm.release_domain_storage(mapping)?;
    let replacement = vm.allocate_domain_storage(4, 16)?;
    vm.fill_guest_memory(replacement, 0x87, 4)?;
    assert!(end(&e, &mut vm, p, 4).is_err());
    assert_eq!(vm.read_native(base, 8)?, [0x31; 8]);
    assert_eq!(vm.read_native(replacement, 4)?, [0x87; 4]);
    vm.release_domain_storage(replacement)?;
    release(&e, &mut vm, p)?;
    Ok(())
}
