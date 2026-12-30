// SPDX-License-Identifier: MPL-2.0
//! Array and NativeArray forms use the same live particle rows. The CIL
//! passes the native buffer and length separately, followed by size and
//! offset. Offset indexes the particle system, not the caller's buffer.
use super::*;
use crysirror_dotnet::clr::value::ManagedByRef;
use std::collections::HashSet;

// Only the low word of a particle ID survives a trip through managed
// Particle.randomSeed. Match equal seeds in input order within the replaced
// range. Even an explicitly killed row consumes its occurrence.
struct Identities {
    by_seed: HashMap<u32, Vec<u64>>,
    occupied: HashSet<u64>,
    next: u32,
}

impl Identities {
    fn new(ids: impl Iterator<Item = u64>, offset: usize) -> Self {
        let mut by_seed = HashMap::<u32, Vec<u64>>::new();
        let mut occupied = HashSet::new();
        for (i, id) in ids.enumerate() {
            occupied.insert(id);
            if i >= offset {
                by_seed.entry(id as u32).or_default().push(id);
            }
        }
        for group in by_seed.values_mut() {
            group.reverse();
        }
        Self {
            by_seed,
            occupied,
            next: 0,
        }
    }

    fn take(&mut self, seed: u32) -> (u64, bool) {
        if let Some(id) = self.by_seed.get_mut(&seed).and_then(Vec::pop) {
            return (id, true);
        }
        loop {
            let key = (u64::from(self.next) << 32) | u64::from(seed);
            self.next = self.next.wrapping_add(1);
            if self.occupied.insert(key) {
                return (key, false);
            }
        }
    }
}

fn get(
    e: &Engine,
    vm: &mut Runtime,
    id: i32,
    size: usize,
    offset: usize,
    mut write: impl FnMut(&mut Runtime, usize, Value) -> R<()>,
) -> R<usize> {
    collision::advance(e, vm, id)?;
    let particles = live(e, id)?;
    let ty = particle_layout(e, vm)?;
    if size == 0 || offset >= particles.len() {
        return Ok(0);
    }
    let frame = particle_io_frame(e, vm, id)?;
    let attrs = attributes::rows(e, id, &particles)?;
    let mut n = 0;
    for (i, p) in particles.iter().skip(offset).take(size).enumerate() {
        let value = to_unity_in_frame(e, vm, &ty, &frame, p, attrs.get(i + offset).copied())?;
        write(vm, i, value)?;
        n += 1;
    }

    Ok(n)
}

fn set(
    e: &Engine,
    vm: &mut Runtime,
    id: i32,
    size: usize,
    offset: usize,
    mut read: impl FnMut(&mut Runtime, usize) -> R<Value>,
) -> R<()> {
    // SetParticles with an offset replaces from that index on.
    let keep_ids = {
        let s = e.particles()?;
        s.custom.contains_key(&id) || s.trails.contains_key(&id) || s.scripted.contains_key(&id)
    };
    let mut list = if offset > 0 || keep_ids {
        collision::advance(e, vm, id)?;
        live(e, id)?
    } else {
        Vec::new()
    };
    let mut ids = Identities::new(list.iter().map(|p| p.id), offset);
    list.truncate(offset);
    let mut inherited: HashSet<_> = list.iter().map(|p| p.id).collect();
    let mut attrs = HashMap::new();
    if !list.is_empty()
        && let Some(old) = e.particles()?.attributes.get(&id)
    {
        for row in &list {
            if let Some(a) = old.get(&row.id) {
                attrs.insert(row.id, *a);
            }
        }
    }
    if size > 0 {
        let frame = particle_io_frame(e, vm, id)?;
        for i in 0..size {
            let item = &read(vm, i)?;
            let seed = super::super::physics::member(vm, item, "m_RandomSeed")?.as_i32()? as u32;
            let (key, matched) = ids.take(seed);
            if let Some(p) = from_unity_in_frame(e, vm, &frame, item, key)? {
                if matched {
                    inherited.insert(key);
                }
                attrs.insert(key, Attributes::read(e, vm, item)?);
                list.push(p);
            }
        }
    }
    let restarts = playback(e, id)?.restarts;
    let now = elapsed(e, id)?;
    let mut s = e.particles()?;
    trails::changed(&mut s, id);
    if let Some(streams) = s.custom.get_mut(&id) {
        for stream in streams {
            stream.retain(|key, _| inherited.contains(key));
        }
    }
    if let Some(frame) = s.contacts.get_mut(&id) {
        frame.rows.clone_from(&list);
    }
    if !s.explicit.contains_key(&id)
        && let Some(sim) = s.scripted.get_mut(&id)
    {
        sim.replace(list, &attrs);
        s.attributes.insert(id, attrs);
        return Ok(());
    }
    s.attributes.insert(id, attrs);
    s.explicit_time.insert(id, now);
    s.explicit_revision += 1;
    let revision = s.explicit_revision;
    s.explicit.insert(id, (restarts, revision, list));

    Ok(())
}

#[test]
fn offset_edit_matches_seed_occurrences_across_reordering_and_removal() {
    let ids = [7, (13 << 32) | 7, (17 << 32) | 7, 19];
    let mut map = Identities::new(ids.into_iter(), 1);
    assert_eq!(map.take(19), (ids[3], true));
    assert_eq!(map.take(7), (ids[1], true)); // killed by a nonpositive lifetime
    assert_eq!(map.take(7), (ids[2], true));
    let (new, matched) = map.take(7);
    assert!(!matched);
    assert_eq!(new as u32, 7);
    assert!(!ids.contains(&new));
    assert_ne!(map.take(7).0, new);
}

pub(super) fn install(vm: &mut Runtime, e: &Shared) {
    for arity in [1usize, 2, 3] {
        on(
            vm,
            e,
            PS,
            &["GetParticles"],
            arity,
            false,
            move |e, vm, a| {
                let id = e.world()?.id(&a[0])?;
                let Value::Object(array) = a[1] else {
                    return Err(host("GetParticles: null particle array"));
                };
                let crysirror_dotnet::clr::value::ObjectData::Array { elements, .. } =
                    vm.heap.get(array)?
                else {
                    return Err(host("GetParticles: expected particle array"));
                };
                let capacity = elements.len();
                // A negative size (2019 wrappers pass -1) means the whole array.
                let size = match arity {
                    1 => capacity,
                    _ => usize::try_from(a[2].as_i32()?).map_or(capacity, |n| n.min(capacity)),
                };
                let offset = if arity == 3 {
                    a[3].as_i32()?.max(0) as usize
                } else {
                    0
                };
                let n = get(e, vm, id, size, offset, |vm, i, value| {
                    vm.write_byref(&ManagedByRef::ArrayElement { array, index: i }, value)
                })?;
                Ok(Some(Value::I32(n as i32)))
            },
        );
    }
    for arity in [1usize, 2, 3] {
        on(
            vm,
            e,
            PS,
            &["SetParticles"],
            arity,
            false,
            move |e, vm, a| {
                let id = e.world()?.id(&a[0])?;
                let items = vm.array_values(&a[1])?;
                let size = match arity {
                    1 => items.len(),
                    _ => {
                        usize::try_from(a[2].as_i32()?).map_or(items.len(), |n| n.min(items.len()))
                    }
                };
                let offset = if arity == 3 {
                    a[3].as_i32()?.max(0) as usize
                } else {
                    0
                };
                set(e, vm, id, size, offset, |_, i| Ok(items[i].clone()))?;
                Ok(None)
            },
        );
    }

    for (name, write) in [
        ("GetParticlesWithNativeArray", false),
        ("SetParticlesWithNativeArray", true),
    ] {
        on(vm, e, PS, &[name], 4, false, move |e, vm, a| {
            let id = e.world()?.id(&a[0])?;
            let base = a[1].as_native_int()? as usize;
            let length = usize::try_from(a[2].as_i32()?)
                .map_err(|_| host("negative native particle buffer length"))?;
            let size = usize::try_from(a[3].as_i32()?).map_or(length, |size| size.min(length));
            let offset = usize::try_from(a[4].as_i32()?)
                .map_err(|_| host("negative native particle offset"))?;
            let ty = particle_layout(e, vm)?.ty;
            let stride = vm
                .unmanaged_size(&ty)?
                .filter(|n| *n != 0)
                .ok_or_else(|| host("ParticleSystem.Particle is not blittable"))?;
            if size != 0 {
                let bytes = stride
                    .checked_mul(size)
                    .ok_or_else(|| host("native particle buffer size overflow"))?;
                vm.check_guest_range(base, bytes)?;
            }
            if write {
                set(e, vm, id, size, offset, |vm, i| {
                    vm.native_typed_read(base + i * stride, &ty)
                })?;
                Ok(None)
            } else {
                let count = get(e, vm, id, size, offset, |vm, i, value| {
                    vm.native_typed_write(base + i * stride, &ty, &value)
                })?;
                Ok(Some(Value::I32(count as i32)))
            }
        });
    }
}

#[test]
#[ignore = "requires original Mono Particle layout"]
fn offset_edit_keeps_both_streams_on_survivors_and_discards_dead_data() -> anyhow::Result<()> {
    let (e, mut vm, _, id) = super::module_tests::system()?;
    let ty = particle_layout(&e, &mut vm)?.ty;
    let Value::Struct(mut row) = vm.default_value(&ty)? else {
        unreachable!()
    };
    for (name, value) in [
        ("m_Lifetime", Value::F32(1.)),
        ("m_StartLifetime", Value::F32(1.)),
        ("m_RandomSeed", Value::I32(7)),
    ] {
        set_struct_field(&mut vm, &mut row, &ty, name, value)?;
    }
    set(&e, &mut vm, id, 3, 0, |_, _| Ok(Value::Struct(row.clone())))?;
    let keys: Vec<_> = live(&e, id)?.into_iter().map(|p| p.id).collect();
    for (ch, stream) in e
        .particles()?
        .custom
        .entry(id)
        .or_default()
        .iter_mut()
        .enumerate()
    {
        for (i, &key) in keys.iter().enumerate() {
            stream.insert(key, [(ch * 10 + i + 1) as f32; 4]);
        }
    }
    let mut dead = row.clone();
    set_struct_field(&mut vm, &mut dead, &ty, "m_Lifetime", Value::F32(-1.))?;
    set(&e, &mut vm, id, 2, 1, |_, i| {
        Ok(Value::Struct(if i == 0 {
            dead.clone()
        } else {
            row.clone()
        }))
    })?;
    let survivors: Vec<_> = live(&e, id)?.into_iter().map(|p| p.id).collect();
    assert_eq!(survivors, [keys[0], keys[2]]);
    for (ch, stream) in e.particles()?.custom[&id].iter().enumerate() {
        assert_eq!(stream.len(), 2);
        assert_eq!(stream[&keys[0]], [(ch * 10 + 1) as f32; 4]);
        assert_eq!(stream[&keys[2]], [(ch * 10 + 3) as f32; 4]);
    }
    set(&e, &mut vm, id, 0, 0, |_, _| unreachable!())?;
    set(&e, &mut vm, id, 1, 0, |_, _| Ok(Value::Struct(row.clone())))?;
    assert!(e.particles()?.custom[&id].iter().all(HashMap::is_empty));
    Ok(())
}

#[test]
#[ignore = "requires original Mono Particle with rotation3D and totalVelocity"]
fn round_trip_preserves_three_axes_accumulators_and_animated_velocity() -> anyhow::Result<()> {
    use super::super::physics::member;
    use glam::Vec3;
    let (e, mut vm, _, id) = super::module_tests::system()?;
    let ty = particle_layout(&e, &mut vm)?.ty;
    let Value::Struct(mut row) = vm.default_value(&ty)? else {
        unreachable!()
    };
    let vectors = [
        ("m_Velocity", Vec3::new(3., 4., 0.)),
        ("m_AnimatedVelocity", Vec3::new(-3., 0., 0.)),
        ("m_InitialVelocity", Vec3::new(-4., 7., -3.)),
        ("m_Rotation", Vec3::new(0.1, -0.5, 0.75)),
        ("m_AngularVelocity", Vec3::new(1., 3., -2.)),
        ("m_AxisOfRotation", Vec3::Y),
        ("m_StartSize", Vec3::new(4., 5., 6.)),
    ];
    for (name, value) in vectors {
        let v = e.layouts.new_vec3(&mut vm, value)?;
        set_struct_field(&mut vm, &mut row, &ty, name, v)?;
    }
    let floats = [
        ("m_Lifetime", 1.),
        ("m_StartLifetime", 4.),
        ("m_EmitAccumulator0", 0.375),
        ("m_EmitAccumulator1", 0.8125),
    ];
    for (name, value) in floats {
        set_struct_field(&mut vm, &mut row, &ty, name, Value::F32(value))?;
    }
    set(&e, &mut vm, id, 1, 0, |_, _| Ok(Value::Struct(row.clone())))?;
    let mut out = None;
    let n = get(&e, &mut vm, id, 1, 0, |_, i, v| {
        assert_eq!(i, 0);
        out = Some(v);
        Ok(())
    })?;
    assert_eq!(n, 1);
    let row = out.unwrap();
    for (name, v) in vectors {
        let field = member(&vm, &row, name)?;
        assert!(
            e.layouts.vec3(&mut vm, &field)?.abs_diff_eq(v, 1e-5),
            "{name}"
        );
    }
    for (name, v) in floats {
        assert_eq!(member(&vm, &row, name)?, Value::F32(v));
    }
    let sample = current::sample(&e, &mut vm, 19, &row)?;
    assert!((sample.speed - 4.).abs() < 1e-5);
    assert_eq!(sample.age, 0.75);
    Ok(())
}
