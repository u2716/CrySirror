// SPDX-License-Identifier: MPL-2.0
//! Experimental IParticleSystemJob. SetJob<T> calls GetJobSystemPtr with
//! reflection data for T, then UnsafeUtility.CopyStructureToPtr<T>. The
//! producer copies JobDataInternal out of its first IntPtr argument.
use super::*;
use crate::native::bind::{jobs, native_entries};
use crysirror_dotnet::clr::metadata::TypeSig;

const DATA: &str = "UnityEngine.Experimental.ParticleSystemJobs.JobDataInternal";

#[derive(Clone, Copy)]
pub(super) struct Job {
    reflection: isize,
    data: usize,
    frame: Option<i32>,
}

impl Jobs {
    fn attach(&mut self, vm: &mut Runtime, id: i32, reflection: isize, size: usize) -> R<usize> {
        let data = vm.allocate_domain_storage(size, 16)?;
        if let Err(err) = self.clear_attached(vm, id) {
            vm.release_domain_storage(data)?;
            return Err(err);
        }
        self.attached.insert(
            id,
            Job {
                reflection,
                data,
                frame: None,
            },
        );
        Ok(data)
    }

    pub(super) fn clear_attached(&mut self, vm: &mut Runtime, id: i32) -> R<()> {
        if let Some(job) = self.attached.remove(&id) {
            vm.release_domain_storage(job.data)?;
        }
        Ok(())
    }
}

fn receiver(e: &Engine, object: &Value) -> R<i32> {
    let world = e.world()?;
    let id = world.id(object)?;
    if world.obj(id)?.class != 198 {
        return Err(host("expected a live ParticleSystem job owner"));
    }
    Ok(id)
}

pub(super) fn install(vm: &mut Runtime, e: &Shared) {
    let Ok(ps) = e.managed_type(vm, PS) else {
        return;
    };
    let has = |name: &str, args: &[TypeSig], result: TypeSig| {
        native_entries(vm, ps.assembly, PS, name, args.len())
            .iter()
            .any(|sig| sig.has_this && sig.params == args && sig.return_type == result)
    };
    if !has("GetJobSystemPtr", &[TypeSig::I], TypeSig::I) || !has("ClearJob", &[], TypeSig::Void) {
        return;
    }
    on(vm, e, PS, &["GetJobSystemPtr"], 1, false, |e, vm, a| {
        let id = receiver(e, &a[0])?;
        let reflection = a[1].as_native_int()?;
        if reflection <= 0 {
            return Err(host("invalid particle job reflection handle"));
        }
        let ty = jobs::reflection_type(e, reflection)?;
        let size = vm
            .unmanaged_size(&ty)?
            .ok_or_else(|| host("particle job requires unmanaged data"))?;
        let data = e.managed_type(vm, DATA)?;
        if validate_descriptor(vm, data.assembly, DATA)? {
            return Err(host("unexpected experimental job descriptor"));
        }
        let address = e.particles()?.jobs.attach(vm, id, reflection, size)?;
        Ok(Some(Value::NativeInt(address as isize)))
    });
    on(vm, e, PS, &["ClearJob"], 0, false, |e, vm, a| {
        let id = receiver(e, &a[0])?;
        e.particles()?.jobs.clear_attached(vm, id)?;
        Ok(None)
    });
}

pub(super) fn frame(e: &Engine, vm: &mut Runtime, id: i32) -> R<()> {
    let Some(job) = e.particles()?.jobs.attached.get(&id).copied() else {
        return Ok(());
    };
    let number = e.clock()?.frame;
    let state = playback(e, id)?;
    if job.frame == Some(number) || state.paused || !state.playing {
        return Ok(());
    }
    jobs::complete_all(e, vm)?;
    // The dependency may have replaced the job, so fetch it after completion.
    let job = {
        let mut state = e.particles()?;
        let Some(job) = state.jobs.attached.get_mut(&id) else {
            return Ok(());
        };
        if job.frame == Some(number) {
            return Ok(());
        }
        job.frame = Some(number);
        *job
    };
    let ptr = vm.allocate_domain_storage((LANES + 1) * 8, 8)?;
    let result = (|| {
        let image = snapshot(e, vm, id, false)?;
        vm.write_native(ptr, &image)?;
        jobs::run_producer(e, vm, job.reflection, job.data, ptr as isize, 0)
    })();
    vm.release_domain_storage(ptr)?;
    if let Err(err) = result {
        e.particles()?.jobs.discard_snapshot(vm, id)?;
        return Err(err);
    }
    commit(e, vm, id)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn replacing_clearing_and_destroying_job_storage_are_per_system() -> R<()> {
        let mut vm = Runtime::with_game_config(Default::default());
        let mut jobs = Jobs::default();
        let a = jobs.attach(&mut vm, 10, 1, 4)?;
        vm.write_native(a, &21i32.to_le_bytes())?;
        let b = jobs.attach(&mut vm, 12, 2, 8)?;
        vm.write_native(b, &42i64.to_le_bytes())?;
        let new = jobs.attach(&mut vm, 10, 3, 16)?;
        assert_eq!(vm.domain_storage_length(a), None);
        assert_eq!(vm.domain_storage_length(new), Some(16));
        assert_eq!(jobs.attached[&10].reflection, 3);
        jobs.clear_attached(&mut vm, 10)?;
        jobs.clear_attached(&mut vm, 10)?;
        assert_eq!(vm.domain_storage_length(new), None);
        assert_eq!(vm.read_native(b, 8)?, 42i64.to_le_bytes());
        let list = vm.allocate_domain_storage(16, 8)?;
        jobs.lists.insert(12, list);
        let base = vm.allocate_domain_storage(4, 16)?;
        jobs.snapshots.insert(12, (base, 0, vec![]));
        jobs.forget(&mut vm, 12)?;
        for ptr in [list, base, b] {
            assert_eq!(vm.domain_storage_length(ptr), None);
        }
        Ok(())
    }

    #[test]
    #[ignore = "requires original Mono modules with experimental ParticleSystem.SetJob"]
    fn original_job_descriptor_writes_live_rows_and_clear_releases_only_the_job()
    -> anyhow::Result<()> {
        use crate::native::bind::particles::module_tests;
        let (e, mut vm, ps, id) = module_tests::system()?;
        let data = e.managed_type(&vm, DATA)?;
        assert!(!validate_descriptor(&mut vm, data.assembly, DATA)?);
        let object = e.world()?.wrapper(id)?;
        let emit = vm.find_method(ps.assembly, PS, "Emit", 5)?;
        let position = e.layouts.new_vec3(&mut vm, glam::Vec3::new(1., 2., 3.))?;
        let velocity = e.layouts.new_vec3(&mut vm, glam::Vec3::Y)?;
        let color = e
            .layouts
            .make(&mut vm, "UnityEngine.Color32", &[64., 128., 32., 255.])?;
        vm.invoke(
            emit,
            &[
                object.clone(),
                position,
                velocity,
                Value::F32(2.),
                Value::F32(4.),
                color,
            ],
        )?;
        let row = live(&e, id)?.remove(0);
        e.particles()?.custom.entry(id).or_default()[0].insert(row.id, [9., 8., 7., 6.]);
        let image = snapshot(&e, &mut vm, id, false)?;
        let lane =
            |i: usize| u64::from_le_bytes(image[(i + 1) * 8..][..8].try_into().unwrap()) as usize;
        assert_eq!(vm.read_native(lane(CUSTOM + 2), 4)?, 7f32.to_le_bytes());
        vm.write_native(lane(CUSTOM + 7), &17f32.to_le_bytes())?;
        commit(&e, &mut vm, id)?;
        assert_eq!(vm.domain_storage_length(lane(0)), None);
        assert_eq!(e.particles()?.custom[&id][1][&row.id][3], 17.);
        assert!(!e.particles()?.explicit.contains_key(&id));

        let image = snapshot(&e, &mut vm, id, false)?;
        let y = u64::from_le_bytes(image[16..24].try_into().unwrap()) as usize;
        vm.write_native(y, &24f32.to_le_bytes())?;
        commit(&e, &mut vm, id)?;
        let ptr = e.particles()?.jobs.attach(&mut vm, id, 1, 4)?;
        let clear = vm.find_method(ps.assembly, PS, "ClearJob", 0)?;
        vm.invoke(clear, &[object])?;
        assert_eq!(vm.domain_storage_length(ptr), None);
        assert_eq!(live(&e, id)?[0].position[1], 24.);
        assert_eq!(e.particles()?.custom[&id][1][&row.id][3], 17.);
        Ok(())
    }

    #[test]
    fn descriptor_points_at_disjoint_particle_lanes() {
        let bytes = descriptor(0x2000, 3, false);
        let words: Vec<_> = bytes
            .chunks_exact(8)
            .map(|w| u64::from_le_bytes(w.try_into().unwrap()))
            .collect();
        assert_eq!(words.len(), 28);
        assert_eq!(words[0], 3);
        assert_eq!(words[1], 0x2000);
        assert_eq!(words[16], 0x2000 + 15 * 12);
        assert_eq!(words[20], 0x2000 + 19 * 12);
        assert_eq!(words[27], 0x2000 + 26 * 12);
        let ext = descriptor(0x2000, 3, true);
        let word = |i: usize| u64::from_le_bytes(ext[i * 8..][..8].try_into().unwrap());
        assert_eq!(ext.len(), 256);
        assert_eq!(word(7), 0x2000 + 27 * 12);
        assert_eq!(word(10), words[7]);
        assert_eq!(word(30), words[27]);
        assert_eq!(word(31), 0x2000 + 30 * 12);
    }
}
