// SPDX-License-Identifier: MPL-2.0
//! Particle system jobs: a system hands managed jobs its live
//! particles as structure-of-arrays guest buffers (NativeParticleData).
//!
//! `GetManagedJobData` names a per-system NativeListData {system, length,
//! capacity}; the producer passes it to `CopyManagedJobData`, which takes a
//! snapshot of the live particles into fresh buffers. Jobs run when
//! scheduled (one logical worker), and every managed `Schedule` variant then
//! calls `SetManagedJobHandle`, where the buffers are written back as the
//! system's particles, as `SetParticles` does. Buffers use the units of
//! `ParticleSystem.Particle`: rotations in radians, `aliveTimePercent` in
//! 0..100 of the start lifetime. Both custom streams follow the particle.
//! The experimental SetJob API instead keeps a per-system job struct.
//! Its producer receives a pointer to the same array descriptor directly.
use super::{PS, from_unity_in_frame, live, on, particle_layout, playback, to_unity_in_frame};
use crate::native::{Engine, R, Shared, host, math::put};
use crysirror_dotnet::clr::{Runtime, Value};
use std::collections::{HashMap, HashSet};

mod attached;
const CUSTOM: usize = VEC_LANES + 4;
const LANES: usize = CUSTOM + 8;

/// Float lanes per particle in the snapshot, in NativeParticleData order:
/// position, velocity, rotation, rotational speed, size (3 each).
const VEC_LANES: usize = 15;

#[derive(Default)]
pub(super) struct Jobs {
    /// NativeListData storage by system.
    lists: HashMap<i32, usize>,
    /// Outstanding snapshot by system: base address, particle count
    /// and original bytes. A read-only job must not freeze a live simulation.
    snapshots: HashMap<i32, (usize, usize, Vec<u8>)>,
    handles: HashMap<i32, Value>,
    attached: HashMap<i32, attached::Job>,
}

impl Jobs {
    pub(super) fn forget(&mut self, vm: &mut Runtime, id: i32) -> R<()> {
        self.clear_attached(vm, id)?;
        self.handles.remove(&id);
        if let Some(ptr) = self.lists.remove(&id) {
            vm.release_domain_storage(ptr)?;
        }
        self.discard_snapshot(vm, id)
    }

    fn discard_snapshot(&mut self, vm: &mut Runtime, id: i32) -> R<()> {
        if let Some((base, _, _)) = self.snapshots.remove(&id) {
            vm.release_domain_storage(base)?;
        }
        Ok(())
    }
}

pub(super) fn frame(e: &Engine, vm: &mut Runtime, id: i32) -> R<()> {
    attached::frame(e, vm, id)
}

fn system(e: &Engine, ptr: isize) -> R<i32> {
    let id = i32::try_from(ptr).map_err(|_| host("unknown particle system job data"))?;
    let w = e.world()?;
    if w.objects.get(&id).is_none_or(|o| o.class != 198) {
        return Err(host("unknown particle system job data"));
    }
    Ok(id)
}

fn read_f32(bytes: &[u8], i: usize) -> f32 {
    f32::from_le_bytes(bytes[i * 4..i * 4 + 4].try_into().unwrap())
}

fn job_identity(occupied: &mut HashSet<u64>, serial: &mut u32, old: u64, seed: u32) -> u64 {
    if old as u32 == seed {
        return old;
    }
    let mut key = (old & !u64::from(u32::MAX)) | u64::from(seed);
    while !occupied.insert(key) {
        key = (u64::from(*serial) << 32) | u64::from(seed);
        *serial = serial.wrapping_add(1);
    }
    key
}

#[test]
fn jobs_assigning_duplicate_seeds_do_not_merge_side_streams() {
    let mut ids = HashSet::from([4, 5, 6]);
    let mut serial = 1;
    let first = job_identity(&mut ids, &mut serial, 4, 6);
    let second = job_identity(&mut ids, &mut serial, 5, 6);
    assert_ne!(first, second);
    assert_eq!([first as u32, second as u32], [6, 6]);
    assert_eq!(job_identity(&mut ids, &mut serial, 6, 6), 6);
    assert_eq!(ids.len(), 5);
}

/// Write the outstanding snapshot of `id` back as its particles.
fn commit(e: &Engine, vm: &mut Runtime, id: i32) -> R<()> {
    let Some((base, n, original)) = e.particles()?.jobs.snapshots.remove(&id) else {
        return Ok(());
    };
    let lanes = vm.read_native(base, original.len());
    vm.release_domain_storage(base)?;
    let lanes = lanes?;
    if n == 0 || lanes == original {
        return Ok(());
    }
    let mut custom = super::custom::Channels::default();
    let template = live(e, id)?;
    if template.len() != n {
        return Err(host("particle count changed during job"));
    }
    let read_custom = |streams: &mut super::custom::Channels, i: usize, key: u64| {
        for (ch, stream) in streams.iter_mut().enumerate() {
            stream.insert(
                key,
                std::array::from_fn(|k| read_f32(&lanes, (CUSTOM + ch * 4 + k) * n + i)),
            );
        }
    };
    let extended = original.len() > LANES * n * 4;
    let previous = super::attributes::rows(e, id, &template)?;
    let mut attributes = HashMap::new();
    for (i, row) in template.iter().enumerate() {
        let mut attr = previous.get(i).copied().unwrap_or_default();
        let vector = |start: usize| {
            glam::Vec3::from_array(std::array::from_fn(|axis| {
                read_f32(&lanes, (start + axis) * n + i)
            }))
        };
        attr.rotation_xy = Some(vector(6).truncate());
        attr.spin = Some(vector(9));
        attr.size_z = Some(vector(12).z);
        if extended {
            attr.axis = Some(vector(LANES));
            let at = ((LANES + 3) * n + i) * 4;
            if original[at..at + 4] != lanes[at..at + 4] {
                // Particle.SetMeshIndex sets bit 2 alongside the value.
                attr.mesh = Some(i32::from_le_bytes(lanes[at..at + 4].try_into().unwrap()));
                attr.flags = Some(attr.flags.unwrap_or_default() | 4);
            }
        }
        attributes.insert(row.id, attr);
    }
    if lanes[..CUSTOM * n * 4] == original[..CUSTOM * n * 4] {
        for (i, p) in template.iter().enumerate() {
            read_custom(&mut custom, i, p.id);
        }
        let mut state = e.particles()?;
        state.custom.insert(id, custom);
        state.attributes.insert(id, attributes);
        return Ok(());
    }
    let layout = particle_layout(e, vm)?;
    let frame = super::particle_io_frame(e, vm, id)?;
    let mut spins = Vec::with_capacity(n);
    let mut updated = HashMap::new();
    let mut list = Vec::with_capacity(n);
    let mut occupied = template.iter().map(|p| p.id).collect::<HashSet<_>>();
    let mut serial = 1;
    for i in 0..n {
        let v3 = |k: usize| {
            glam::Vec3::new(
                read_f32(&lanes, (k * 3) * n + i),
                read_f32(&lanes, (k * 3 + 1) * n + i),
                read_f32(&lanes, (k * 3 + 2) * n + i),
            )
        };
        let colors = n * VEC_LANES * 4;
        let color = &lanes[colors + i * 4..colors + i * 4 + 4];
        let alive = read_f32(&lanes[colors + n * 4..], i);
        let inverse = read_f32(&lanes[colors + n * 8..], i);
        let start = if inverse > 0. { 1. / inverse } else { 0. };
        let Value::Struct(mut s) = to_unity_in_frame(
            e,
            vm,
            &layout,
            &frame,
            &template[i],
            previous.get(i).copied(),
        )?
        else {
            return Err(host("particle layout"));
        };
        for field in &layout.fields {
            let name = vm
                .assembly(field.assembly)?
                .field(field.token)?
                .name
                .clone();
            let value = match name.as_str() {
                "m_Position" => e.layouts.new_vec3(vm, v3(0))?,
                "m_Velocity" => e.layouts.new_vec3(vm, v3(1))?,
                "m_Rotation" => e.layouts.new_vec3(vm, v3(2))?,
                "m_AngularVelocity" => e.layouts.new_vec3(vm, v3(3))?,
                "m_StartSize" => e.layouts.new_vec3(vm, v3(4))?,
                "m_StartColor" => e.layouts.make(
                    vm,
                    "UnityEngine.Color32",
                    &color.iter().map(|&c| f32::from(c)).collect::<Vec<_>>(),
                )?,
                "m_StartLifetime" => Value::F32(start),
                "m_Lifetime" => Value::F32(start * (1. - alive / 100.)),
                _ => continue,
            };
            s.fields.insert(field.clone(), value);
        }
        let seed = u32::from_le_bytes(lanes[colors + (3 * n + i) * 4..][..4].try_into().unwrap());
        let key = job_identity(&mut occupied, &mut serial, template[i].id, seed);
        if let Some(mut p) = from_unity_in_frame(e, vm, &frame, &Value::Struct(s), key)? {
            p.previous_position = template[i].previous_position;
            p.ribbon_id = template[i].ribbon_id;
            read_custom(&mut custom, i, key);
            updated.insert(key, attributes[&template[i].id]);
            spins.push(v3(3).z);
            list.push(p);
        }
    }
    let restarts = playback(e, id)?.restarts;
    let now = super::elapsed(e, id)?;
    let mut s = e.particles()?;
    super::trails::changed(&mut s, id);
    s.custom.insert(id, custom);
    s.attributes.insert(id, updated);
    if let Some(contact) = s.contacts.get_mut(&id) {
        contact.rows.clone_from(&list);
    }
    if !s.explicit.contains_key(&id)
        && let Some(sim) = s.scripted.get_mut(&id)
    {
        sim.apply_job(list, spins);
        return Ok(());
    }
    s.explicit_time.insert(id, now);
    s.explicit_revision += 1;
    let revision = s.explicit_revision;
    s.explicit.insert(id, (restarts, revision, list));
    Ok(())
}

pub(super) fn install(vm: &mut Runtime, e: &Shared) {
    attached::install(vm, e);
    let Ok(ps) = e.managed_type(vm, PS) else {
        return;
    };
    if vm
        .find_method(ps.assembly, PS, "CopyManagedJobData", 2)
        .is_err()
    {
        return;
    }
    on(vm, e, PS, &["GetManagedJobData"], 0, false, |e, vm, a| {
        let id = e.world()?.id(&a[0])?;
        let count = live(e, id)?.len() as i32;
        let existing = e.particles()?.jobs.lists.get(&id).copied();
        let list = match existing {
            Some(p) => p,
            None => {
                let p = vm.allocate_domain_storage(16, 8)?;
                e.particles()?.jobs.lists.insert(id, p);
                p
            }
        };
        let mut bytes = (id as i64).to_le_bytes().to_vec();
        bytes.extend(count.to_le_bytes());
        bytes.extend(count.to_le_bytes());
        vm.write_native(list, &bytes)?;
        Ok(Some(Value::NativeInt(list as isize)))
    });
    on(
        vm,
        e,
        PS,
        &["GetManagedJobHandle_Injected"],
        1,
        false,
        |e, vm, a| {
            let id = e.world()?.id(&a[0])?;
            let handle = match e.particles()?.jobs.handles.get(&id).cloned() {
                Some(h) => h,
                None => {
                    let ty = e.managed_type(vm, "Unity.Jobs.JobHandle")?;
                    vm.default_value(&ty)?
                }
            };
            put(vm, &a[1], handle)?;
            Ok(None)
        },
    );
    on(
        vm,
        e,
        PS,
        &["SetManagedJobHandle_Injected"],
        1,
        false,
        |e, vm, a| {
            let id = e.world()?.id(&a[0])?;
            crate::native::bind::jobs::complete_all(e, vm)?;
            commit(e, vm, id)?;
            let handle = crate::native::math::deref(vm, &a[1])?;
            e.particles()?.jobs.handles.insert(id, handle);
            Ok(None)
        },
    );
    // The single-job producer reads the list through CopyManagedJobData.
    on(
        vm,
        e,
        PS,
        &["ScheduleManagedJob_Injected"],
        3,
        true,
        |e, vm, a| {
            let params = crate::native::math::deref(vm, &a[0])?;
            let data = super::super::physics::member(vm, &params, "JobDataPtr")?.as_native_int()?;
            let reflection =
                super::super::physics::member(vm, &params, "ReflectionData")?.as_native_int()?;
            crate::native::bind::jobs::complete_all(e, vm)?;
            crate::native::bind::jobs::run_producer(
                e,
                vm,
                reflection,
                data as usize,
                a[1].as_native_int()?,
                0,
            )?;
            let ty = e.managed_type(vm, "Unity.Jobs.JobHandle")?;
            let done = vm.default_value(&ty)?;
            put(vm, &a[2], done)?;
            Ok(None)
        },
    );
    on(vm, e, PS, &["CopyManagedJobData"], 2, true, |e, vm, a| {
        let id = system(e, a[0].as_native_int()?)?;
        commit(e, vm, id)?;
        let ty = e.managed_type(vm, "UnityEngine.ParticleSystemJobs.NativeParticleData")?;
        let extended = validate_descriptor(
            vm,
            ty.assembly,
            "UnityEngine.ParticleSystemJobs.NativeParticleData",
        )?;
        let out = snapshot(e, vm, id, extended)?;
        let result = vm
            .native_value_from_image(&ty, &out)
            .and_then(|value| put(vm, &a[1], value));
        if let Err(error) = result {
            e.particles()?.jobs.discard_snapshot(vm, id)?;
            return Err(error);
        }
        Ok(None)
    });
}

fn validate_descriptor(vm: &mut Runtime, assembly: usize, name: &str) -> R<bool> {
    use crate::native::bind::native_row_matches;
    let mut fields = vec![
        ("count", 0),
        ("positions", 8),
        ("velocities", 32),
        ("rotations", 56),
        ("rotationalSpeeds", 80),
        ("sizes", 104),
        ("startColors", 128),
        ("aliveTimePercent", 136),
        ("inverseStartLifetimes", 144),
        ("randomSeeds", 152),
        ("customData1", 160),
        ("customData2", 192),
    ];
    let axes = [("x", 0), ("y", 8), ("z", 16), ("w", 24)];
    let ty = vm.find_type(assembly, name)?;
    let extended = vm.unmanaged_size(&ty)? == Some((LANES + 5) * 8);
    if extended {
        // axisOfRotations is inserted between velocities and rotations.
        for (_, offset) in &mut fields[3..] {
            *offset += 24;
        }
        fields.extend([("axisOfRotations", 56), ("meshIndices", 248)]);
    }
    let words = if extended { LANES + 5 } else { LANES + 1 };
    if !native_row_matches(vm, assembly, name, words * 8, &fields)
        || !native_row_matches(vm, assembly, &format!("{name}+Array3"), 24, &axes[..3])
        || !native_row_matches(vm, assembly, &format!("{name}+Array4"), 32, &axes)
    {
        return Err(host(format!("unsupported particle job descriptor {name}")));
    }
    Ok(extended)
}

fn snapshot(e: &Engine, vm: &mut Runtime, id: i32, extended: bool) -> R<Vec<u8>> {
    let layout = particle_layout(e, vm)?;
    let particles = live(e, id)?;
    let n = particles.len();
    let attrs = super::attributes::rows(e, id, &particles)?;
    let frame = super::particle_io_frame(e, vm, id)?;
    let width = if extended { LANES + 4 } else { LANES };
    let size = (n * width * 4).max(4);
    let mut extra = if extended {
        vec![0u8; n * 16]
    } else {
        Vec::new()
    };
    let mut floats = vec![0f32; n * VEC_LANES];
    let mut colors = vec![0u8; n * 4];
    let (mut alive, mut inverse, mut seeds) = (vec![0f32; n], vec![0f32; n], vec![0u32; n]);
    for (i, p) in particles.iter().enumerate() {
        let v = super::to_unity_in_frame(e, vm, &layout, &frame, p, attrs.get(i).copied())?;
        let m = |vm: &Runtime, name: &str| super::super::physics::member(vm, &v, name);
        for (k, name) in [
            "m_Position",
            "m_Velocity",
            "m_Rotation",
            "m_AngularVelocity",
            "m_StartSize",
        ]
        .into_iter()
        .enumerate()
        {
            let value = m(vm, name)?;
            let lane = e.layouts.vec3(vm, &value)?;
            for (c, x) in lane.to_array().into_iter().enumerate() {
                floats[(k * 3 + c) * n + i] = x;
            }
        }
        if extended {
            let axis = m(vm, "m_AxisOfRotation")?;
            let v = e.layouts.vec3(vm, &axis)?;
            for (k, value) in v.to_array().into_iter().enumerate() {
                let at = (k * n + i) * 4;
                extra[at..at + 4].copy_from_slice(&value.to_le_bytes());
            }
            let at = (3 * n + i) * 4;
            extra[at..at + 4].copy_from_slice(&m(vm, "m_MeshIndex")?.as_i32()?.to_le_bytes());
        }
        let color = m(vm, "m_StartColor")?;
        for (c, x) in e
            .layouts
            .read(vm, "UnityEngine.Color32", &color)?
            .into_iter()
            .enumerate()
            .take(4)
        {
            colors[i * 4 + c] = x as u8;
        }
        let (start, remaining) = (
            crate::native::math::f32_arg(&m(vm, "m_StartLifetime")?)?,
            crate::native::math::f32_arg(&m(vm, "m_Lifetime")?)?,
        );
        alive[i] = if start > 0. {
            (1. - remaining / start) * 100.
        } else {
            0.
        };
        inverse[i] = if start > 0. { 1. / start } else { 0. };
        seeds[i] = m(vm, "m_RandomSeed")?.as_i32()? as u32;
    }
    let mut bytes = floats
        .iter()
        .flat_map(|f| f.to_le_bytes())
        .collect::<Vec<_>>();
    bytes.extend(&colors);
    bytes.extend(alive.iter().flat_map(|f| f.to_le_bytes()));
    bytes.extend(inverse.iter().flat_map(|f| f.to_le_bytes()));
    bytes.extend(seeds.iter().flat_map(|s| s.to_le_bytes()));

    {
        let state = e.particles()?;
        let streams = state.custom.get(&id);
        for ch in 0..2 {
            for axis in 0..4 {
                for p in &particles {
                    let component = streams
                        .and_then(|s| s[ch].get(&p.id))
                        .map_or(0., |v| v[axis]);
                    bytes.extend(component.to_le_bytes());
                }
            }
        }
    }
    bytes.extend(extra);
    bytes.resize(size, 0);
    let base = vm.allocate_domain_storage(size, 16)?;
    if let Err(error) = vm.write_native(base, &bytes) {
        vm.release_domain_storage(base)?;
        return Err(error);
    }
    e.particles()?.jobs.snapshots.insert(id, (base, n, bytes));
    Ok(descriptor(base, n, extended))
}

fn descriptor(base: usize, n: usize, extended: bool) -> Vec<u8> {
    // count, padding to pointer alignment, five Array3 triples, four
    // scalar arrays, and two Array4 custom streams.
    let mut out = Vec::with_capacity((LANES + 1) * 8);
    out.extend(i64::from(n as i32).to_le_bytes());
    let pointer = |lane: usize| ((base + lane * n * 4) as u64).to_le_bytes();
    out.extend((0..6).flat_map(pointer));
    if extended {
        out.extend((LANES..LANES + 3).flat_map(pointer));
    }
    out.extend((6..LANES).flat_map(pointer));
    if extended {
        out.extend(pointer(LANES + 3));
    }
    out
}

#[cfg(test)]
#[test]
#[ignore = "requires original Mono modules with NativeParticleData.axisOfRotations"]
fn original_extended_job_data_roundtrips_axis_and_mesh_index() -> anyhow::Result<()> {
    use crate::native::bind::{particles::module_tests, physics::member};
    let (e, mut vm, ps, id) = module_tests::system()?;
    let name = "UnityEngine.ParticleSystemJobs.NativeParticleData";
    let data = e.managed_type(&vm, name)?;
    assert!(validate_descriptor(&mut vm, data.assembly, name)?);
    let object = e.world()?.wrapper(id)?;
    let emit = vm.find_method(ps.assembly, PS, "Emit", 5)?;
    let position = e.layouts.new_vec3(&mut vm, glam::Vec3::X)?;
    let velocity = e.layouts.new_vec3(&mut vm, glam::Vec3::Y)?;
    let color = e
        .layouts
        .make(&mut vm, "UnityEngine.Color32", &[128., 255., 64., 255.])?;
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
    let image = snapshot(&e, &mut vm, id, true)?;
    let ptr = |at: usize| u64::from_le_bytes(image[at..at + 8].try_into().unwrap()) as usize;
    for (offset, value) in [(56, 1f32), (64, 0.), (72, 0.)] {
        vm.write_native(ptr(offset), &value.to_le_bytes())?;
    }
    vm.write_native(ptr(248), &3i32.to_le_bytes())?;
    commit(&e, &mut vm, id)?;
    let ty = particle_layout(&e, &mut vm)?.ty;
    let array_ty = vm.sz_array_type(&ty)?;
    let get = vm.find_method_by_signature(&ps, "GetParticles", &[array_ty])?;
    let empty = vm.default_value(&ty)?;
    let array = vm.new_array(ty, vec![empty])?;
    let _root = vm.root(array)?;
    assert_eq!(
        vm.invoke(get, &[object, Value::Object(array)])?,
        Some(Value::I32(1))
    );
    let row = vm.array_values(&Value::Object(array))?[0].clone();
    assert_eq!(member(&vm, &row, "m_MeshIndex")?, Value::I32(3));
    assert_eq!(member(&vm, &row, "m_Flags")?.as_i32()? & 4, 4);
    let axis = member(&vm, &row, "m_AxisOfRotation")?;
    assert_eq!(e.layouts.vec3(&mut vm, &axis)?, glam::Vec3::X);
    Ok(())
}
