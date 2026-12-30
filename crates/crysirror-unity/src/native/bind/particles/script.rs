// SPDX-License-Identifier: MPL-2.0
//! Script-driven particles with no active 3D renderer. Canvas graphics call
//! Emit, Simulate and GetParticles independently of camera visibility.
use super::*;
use crysirror_vfx::{CompiledEmitter, Particle, SimulationSpace, spawn_particle, update_particle};
use glam::{Mat4, Quat, Vec3};

struct Entry {
    particle: Particle,
    color: [f32; 4],
    size: [f32; 2],
    spin: f32,
}

// SetParticles and jobs can introduce an ID that the emitter would have
// issued next. Skip only occupied keys, without deriving the emitter's
// future random sequence from an arbitrary caller-supplied seed.
fn next_id(next: &mut u64, seed: Option<u32>, occupied: impl Fn(u64) -> bool) -> u64 {
    loop {
        let serial = *next;
        *next = serial.wrapping_add(1);
        let key = seed.map_or(serial, |s| (serial << 32) | u64::from(s));
        if !occupied(key) {
            return key;
        }
    }
}

pub(super) struct Simulation {
    emitter: CompiledEmitter,
    transform: [[f32; 4]; 4],
    time: f64,
    next: u64,
    particles: Vec<Entry>,
    pub(super) manual: bool,
}

impl Simulation {
    pub(super) fn set_frame(&mut self, frame: Mat4) {
        self.transform = frame.to_cols_array_2d();
    }

    pub(super) fn set_local(&mut self, local: bool) {
        self.emitter.spec.space = if local { SimulationSpace::Local } else { SimulationSpace::World };
    }

    pub(super) fn step(&mut self, now: f64, limit: f32) -> R<()> {
        self.step_contacts(now, limit, None)
    }

    pub(super) fn step_contacts(&mut self, now: f64, limit: f32, mut contacts: Option<&mut collision::Step>) -> R<()> {
        if !now.is_finite() || now <= self.time {
            return Ok(());
        }
        // GetTimeStep (Linux 2023.2 12702ee) divides a long step into
        // equal pieces. A shorter last step would change trail positions.
        let dt = now - self.time;
        let steps = ((dt as f32 / limit).ceil() as usize).max(1);
        let seconds = dt / steps as f64;
        self.time = now;
        self.particles.retain(|entry| {
            let p = &entry.particle;
            f64::from(p.lifetime - p.age) > dt
        });
        if self.particles.is_empty() {
            return Ok(());
        }
        // The library's direct step uses the emitter's birth attributes.
        // Substitute each explicitly supplied birth for lifetime modules,
        // then restore the authored distributions before the next Emit.
        let init = &self.emitter.spec.initialize;
        let original = (init.color, init.color_max, init.size, init.size_max);
        let result = (|| {
            for index in 0..steps {
                for entry in &mut self.particles {
                    let init = &mut self.emitter.spec.initialize;
                    init.color = entry.color;
                    init.size = entry.size;
                    init.color_max = None;
                    init.size_max = None;
                    let p = &mut entry.particle;
                    // Only the low word is Unity's randomSeed. The high
                    // word disambiguates repeated seeds in side streams.
                    let identity = p.id;
                    p.id = u64::from(identity as u32);
                    let result = update_particle(
                        p,
                        &self.emitter,
                        self.transform,
                        seconds as f32,
                        (now - dt + index as f64 * seconds) as f32,
                    );
                    p.id = identity;
                    let (alive, _) = result.map_err(|err| host(format!("script particle update: {err:#}")))?;
                    if let Some(step) = contacts.as_deref_mut() {
                        step.resolve(p).map_err(crate::native::anyhow_err)?;
                    }
                    if !alive {
                        p.age = p.lifetime;
                    }
                    p.rotation += entry.spin * seconds as f32;
                }
                self.particles
                    .retain(|p| p.particle.age < p.particle.lifetime);
                if self.particles.is_empty() {
                    break;
                }
            }
            Ok(())
        })();
        let init = &mut self.emitter.spec.initialize;
        (init.color, init.color_max, init.size, init.size_max) = original;
        result
    }

    pub(super) fn replace(&mut self, rows: Vec<Particle>, attrs: &HashMap<u64, Attributes>) {
        let spins = rows.iter().map(|p| {
            attrs.get(&p.id).and_then(|a| a.spin).map_or(0., |v| v.z)
        }).collect();
        self.apply_job(rows, spins);
    }

    /// Keep the simulation clock and emitter when changing live rows.
    pub(super) fn apply_job(&mut self, rows: Vec<Particle>, spins: Vec<f32>) {
        self.particles = rows.into_iter().zip(spins).map(|(particle, spin)| Entry {
            size: particle.size,
            color: particle.color,
            particle,
            spin: -spin,
        }).collect();
    }

    pub(super) fn snapshot(&mut self, now: f64, limit: f32) -> R<Vec<Particle>> {
        self.step(now, limit)?;
        Ok(self
            .particles
            .iter()
            .map(|entry| {
                // Particle.startColor and startSize remain the original values.
                let mut p = entry.particle.clone();
                p.color = entry.color;
                p.size = entry.size;
                p
            })
            .collect())
    }
}

fn field<'a>(vm: &Runtime, v: &'a Value, name: &str) -> R<&'a Value> {
    let Value::Struct(s) = v else {
        return Err(host("expected particle struct"));
    };
    for (f, value) in s.fields.iter() {
        if vm.assembly(f.assembly)?.field(f.token)?.name == name {
            return Ok(value);
        }
    }
    Err(host(format!("particle field {name} missing")))
}

fn size_vector(e: &Engine, vm: &mut Runtime, size: &Value) -> R<Vec3> {
    match size {
        Value::F32(size) => Ok(Vec3::splat(*size)),
        _ => e.layouts.vec3(vm, size),
    }
}

fn prepare(e: &Engine, vm: &mut Runtime, id: i32) -> R<bool> {
    prepare_system(e, vm, id, None)
}

pub(super) fn prepare_system(e: &Engine, vm: &mut Runtime, id: i32, trigger_time: Option<f32>) -> R<bool> {
    let manual = trigger_time.is_some();
    {
        let state = e.particles()?;
        if !manual && state.scripted.contains_key(&id) {
            return Ok(true);
        }
        if !manual && state.published.contains_key(&id) {
            return Ok(false);
        }
    }
    let (world, renderer) = {
        let w = e.world()?;
        let go = w.owner(id)?;
        let r = w
            .go(go)?
            .components
            .iter()
            .copied()
            .find(|i| w.obj(*i).is_ok_and(|o| o.class == 199));
        (w.world_matrix(w.transform_of(go)?)?, r)
    };
    if !manual && let Some(r) = renderer
        && props::get_num(e, r, "m_Enabled", 1.)? != 0.
    {
        return Ok(false);
    }
    let fields = effective_fields(e, vm, id)?;
    if fields.fields("InitialModule").is_none() {
        return Ok(false);
    }
    let seed = (id as u32).wrapping_mul(0x9e37_79b9) | 1;
    let import = crate::particles::script_system(&fields, world, seed, trigger_time.unwrap_or(presented(e, id)?.time))
        .map_err(|err| host(format!("script particle simulation: {err:#}")))?;
    let system = import.system;
    let emitter = system.emitters[0]
        .compile(&system.parameters)
        .map_err(|err| host(format!("script particle emitter: {err:#}")))?;
    let local = emitter.spec.space == SimulationSpace::Local;
    let engine = Mat4::from_rotation_translation(
        Quat::from_array(crate::gltf::mirror_quat(import.rotation)).normalize(),
        Vec3::from_array(crate::gltf::mirror_point(import.position)),
    );
    let mut frame = Published { system, engine, unity:world, local };
    space::configure(e,vm,id,&fields,&mut frame)?;
    let mut sim = Simulation {
        manual,
        emitter,
        transform: frame.engine.to_cols_array_2d(),
        next: 1,
        time: elapsed(e, id)?,
        particles: Vec::new(),
    };
    let prior_rows = explicit(e, id)?;
    let mut state = e.particles()?;
    if let Some((_, rows)) = prior_rows {
        // A prior SetParticles must not shadow the new burst or be discarded.
        sim.replace(rows, state.attributes.entry(id).or_default());
        state.explicit.remove(&id);
        state.explicit_time.remove(&id);
    } else if let Some(previous) = state.scripted.get_mut(&id) {
        previous.set_frame(frame.engine);
        previous.step(sim.time, e.clock()?.particle_delta())?;
        sim.next = previous.next;
        sim.particles = std::mem::take(&mut previous.particles);
    }
    // Publication retains the emitter frame. The simulation anchor is
    // applied on each read, so its movement cannot accumulate here.
    frame.engine = engine;
    frame.unity = world;
    state.published.insert(id, frame);
    state.scripted.insert(id, sim);
    Ok(true)
}

pub(super) fn emit_single(e: &Engine, vm: &mut Runtime, id: i32, item: &Value) -> R<()> {
    let scripted = explicit(e, id)?.is_none() && prepare(e, vm, id)?;
    collision::advance(e, vm, id)?;
    let frame = particle_io_frame(e, vm, id)?;
    let v = crate::native::math::deref(vm, item)?;
    let attrs = Attributes::read(e, vm, &v)?;
    let spin = attrs.spin.ok_or_else(|| host("particle angular velocity missing"))?.z;
    // The low word is the managed randomSeed. Repeated seeds must not
    // alias entries in the per-particle custom data and trail maps.
    let seed = u64::from(field(vm, &v, "m_RandomSeed")?.as_i32()? as u32);
    let Some(mut p) = from_unity_in_frame(e, vm, &frame, &v, 0)? else {return Ok(())};
    if scripted {
        let now = elapsed(e, id)?;
        let mut state = e.particles()?;
        let Particles { scripted, attributes, .. } = &mut *state;
        let sim = scripted.get_mut(&id).ok_or_else(||host("particle system removed"))?;
        sim.step(now, e.clock()?.particle_delta())?;
        let attributes = attributes.entry(id).or_default();
        if attributes.len() > sim.particles.len() {
            let active: std::collections::HashSet<_> = sim.particles.iter().map(|entry| entry.particle.id).collect();
            attributes.retain(|key,_| active.contains(key));
        }
        if sim.particles.len() < sim.emitter.spec.capacity as usize {
            p.id = next_id(&mut sim.next, Some(seed as u32), |id| {
                sim.particles.iter().any(|p| p.particle.id == id)
            });
            let key = p.id;
            sim.particles.push(Entry {size:p.size, color:p.color, particle:p, spin:-spin});
            attributes.insert(key, attrs);
            trails::changed(&mut state, id);
        }
    } else {
        let mut list = live(e, id)?;
        let max = props::get_num(e, id, "InitialModule.maxNumParticles", 1000.)? as usize;
        if list.len() < max {
            let sequence = list.iter().map(|p| p.id >> 32).max().map_or(0, |n| n.wrapping_add(1));
            p.id = (sequence << 32) | seed;
            let key = p.id;
            list.push(p);
            let restarts = playback(e, id)?.restarts;
            let now = elapsed(e, id)?;
            let mut s = e.particles()?;
            trails::changed(&mut s, id);
            s.attributes.entry(id).or_default().insert(key, attrs);
            s.explicit_time.insert(id, now);
            s.explicit_revision += 1;
            let rev = s.explicit_revision;
            s.explicit.insert(id, (restarts, rev, list));
        }
    }
    Ok(())
}

pub(super) fn emit(e: &Engine, vm: &mut Runtime, id: i32, params: &Value, count: i32) -> R<bool> {
    if count <= 0 {
        return Ok(true);
    }
    if !prepare(e, vm, id)? {
        return Ok(false);
    }
    collision::advance(e, vm, id)?;
    let args = crate::native::math::deref(vm, params)?;
    let data = field(vm, &args, "m_Particle")?;
    let flag = |vm: &Runtime, name| -> R<bool> { bool_arg(field(vm, &args, name)?) };
    let vector = |vm: &mut Runtime, name, set| -> R<Option<Vec3>> {
        if !flag(vm, set)? {
            return Ok(None);
        }
        let v = field(vm, data, name)?;
        Ok(Some(e.layouts.vec3(vm, v)?))
    };
    let frame = particle_io_frame(e,vm,id)?;
    let birth = space::birth(e,vm,id,&frame)?;
    let position =
        vector(vm, "m_Position", "m_PositionSet")?.map(|v| engine_point(&frame, v, true));
    let velocity =
        vector(vm, "m_Velocity", "m_VelocitySet")?.map(|v| engine_point(&frame, v, false));
    let rotation = vector(vm, "m_Rotation", "m_RotationSet")?.map(|v| -v.z);
    let mut attrs = Attributes::read(e, vm, data)?;
    if rotation.is_none() { attrs.rotation_xy = None; }
    if !flag(vm, "m_AxisOfRotationSet")? { attrs.axis = None; }
    if attrs.mesh.is_some() && !flag(vm, "m_MeshIndexSet")? {
        attrs.mesh = None;
        if let Some(flags) = &mut attrs.flags { *flags &= !4; }
    }
    if !flag(vm, "m_AngularVelocitySet")? { attrs.spin = None; }
    let spin = attrs.spin.map_or(0., |v| -v.z);
    let start_size = field(vm, data, "m_StartSize")?;
    let size = if flag(vm, "m_StartSizeSet")? {
        let size = size_vector(e, vm, start_size)?;
        Some([size.x, size.y])
    } else {
        attrs.size_z=None;
        None
    };
    // The scalar-size EmitParams layout predates applyShapeToPosition.
    let shape = !matches!(start_size, Value::F32(_)) && flag(vm, "m_ApplyShapeToPosition")?;
    let lifetime = flag(vm, "m_StartLifetimeSet")?
        .then(|| f32_arg(field(vm, data, "m_StartLifetime")?))
        .transpose()?;
    let seed = flag(vm, "m_RandomSeedSet")?
        .then(|| field(vm, data, "m_RandomSeed")?.as_i32())
        .transpose()?;
    let color = if flag(vm, "m_StartColorSet")? {
        let color = field(vm, data, "m_StartColor")?;
        let c = e.layouts.read(vm, "UnityEngine.Color32", color)?;
        let linear = srgb(e)?;
        Some(std::array::from_fn(|i| {
            let x = c[i] / 255.;
            if !linear || i == 3 {
                x
            } else if x <= 0.04045 {
                x / 12.92
            } else {
                ((x + 0.055) / 1.055).powf(2.4)
            }
        }))
    } else {
        None
    };
    let now = elapsed(e, id)?;
    let mut state = e.particles()?;
    let sim = state
        .scripted
        .get_mut(&id)
        .ok_or_else(|| host("script particle system removed"))?;
    sim.step(now, e.clock()?.particle_delta())?;
    let active = sim.identities();
    let mut keys = Vec::new();
    let room = (sim.emitter.spec.capacity as usize).saturating_sub(sim.particles.len());
    for _ in 0..room.min(count as usize) {
        let serial = next_id(&mut sim.next, seed.map(|n| n as u32), |id| active.contains(&id));
        let mut p = spawn_particle(&sim.emitter, u64::from(serial as u32), sim.transform)
            .map_err(|err| host(format!("script particle spawn: {err:#}")))?;
        p.id = serial;
        if let Some(basis) = birth {
            space::map_birth(&mut p, basis, position.is_some());
        }
        if let Some(pos) = position {
            let offset = if !shape {
                Vec3::ZERO
            } else if frame.local {
                Vec3::from_array(p.position)
            } else {
                Vec3::from_array(p.position) - frame.engine.w_axis.truncate()
            };
            p.position = (pos + offset).to_array();
            p.previous_position = p.position;
        }
        if let Some(v) = velocity {
            p.velocity = v.to_array();
        }
        if let Some(v) = rotation {
            p.rotation = v;
        }
        if let Some(v) = size {
            p.size = v;
        }
        if let Some(v) = color {
            p.color = v;
        }
        if let Some(v) = lifetime {
            p.lifetime = v;
        }
        if p.lifetime > 0. && p.lifetime.is_finite() {
            keys.push(p.id);
            sim.particles.push(Entry {
                size: p.size,
                color: p.color,
                particle: p,
                spin,
            });
        }
    }
    if !keys.is_empty() {
        trails::changed(&mut state, id);
    }
    let attributes = state.attributes.entry(id).or_default();
    attributes.retain(|id,_| active.contains(id));
    attributes.extend(keys.into_iter().map(|key| (key,attrs)));
    Ok(true)
}

pub(super) fn install(vm: &mut Runtime, e: &Shared) {
    on(vm, e, PS, &["GetParticleMeshIndex"], 1, false, |e, vm, a| {
        e.world()?.id(&a[0])?;
        let particle = crate::native::math::deref(vm, &a[1])?;
        Ok(Some(field(vm, &particle, "m_MeshIndex")?.clone()))
    });

}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repeated_seeds_share_random_curves_but_keep_distinct_ids() {
        use crysirror_vfx::{Module, MotionRange, MotionTrack};
        let mut spec = crysirror_vfx::EmitterSpec::default();
        spec.update.push(Module::ScaleBirthSizeOverLife {
            x: MotionRange {
                first: MotionTrack::Constant(1.),
                second: Some(MotionTrack::Constant(3.)),
            }.into(),
            y: None,
        });
        let emitter = spec.compile(&Default::default()).unwrap();
        let transform = Mat4::IDENTITY.to_cols_array_2d();
        let mut p = spawn_particle(&emitter, 77, transform).unwrap();
        p.size = [2., 3.];
        p.lifetime = 4.;
        p.id |= 1 << 32;
        let mut other = p.clone();
        other.id += 1 << 32;
        let scale = 1. + 2. * crysirror_vfx::random_f32(emitter.spec.seed, 77, 43);
        let mut sim = Simulation {
            emitter, transform, manual: false, next: 1, time: 0., particles: vec![],
        };
        sim.replace(vec![p, other], &HashMap::new());
        sim.step(0.1, 0.1).unwrap();
        let rows = sim.draw();
        assert_ne!(rows[0].id, rows[1].id);
        assert_eq!(rows[0].size, [2. * scale, 3. * scale]);
        assert_eq!(rows[0].size, rows[1].size);
        let ids = sim.identities();
        assert_eq!(next_id(&mut sim.next, Some(77), |k| ids.contains(&k)), (3 << 32) | 77);
    }

    #[test]
    fn manual_bursts_convert_the_parent_frame_and_respect_capacity() {
        for space in [SimulationSpace::Local, SimulationSpace::World] {
            let mut spec = crysirror_vfx::EmitterSpec::default();
            spec.space = space;
            spec.capacity = 3;
            spec.initialize.shape = crysirror_vfx::SpawnShape::Point;
            spec.initialize.lifetime = [2.; 2];
            spec.spawn.bursts = vec![crysirror_vfx::Burst { time: 0., count: 2 }];
            let emitter = spec.compile(&Default::default()).unwrap();
            let transform = Mat4::from_translation(Vec3::X * 5.).to_cols_array_2d();
            let mut parent = spawn_particle(&emitter, 42, transform).unwrap();
            parent.position = [2., 4., 0.];
            parent.age = 1.;
            let mut sim = Simulation {
                manual: true, emitter, transform, next: 1, time: 0., particles: Vec::new()
            };
            let source = Mat4::from_translation(Vec3::X * 11.);
            let parents = [parent.clone(), parent];
            assert!(sim.trigger(&parents, source, 8, 0., 1, None).unwrap().is_empty());
            assert!(sim.empty());
            let lineage = sim.trigger(&parents, source, 8, 1., 2, None).unwrap();
            assert_eq!(lineage, [(1,42), (2,42), (3,42)]);
            let drawn = sim.draw();
            assert_eq!(drawn.len(), 3);
            let x = if space == SimulationSpace::Local { 8. } else { 13. };
            for p in drawn {
                assert_eq!(p.position, [x, 4., 0.]);
                assert_eq!(p.previous_position, p.position);
                assert_eq!(p.lifetime, 1.);
            }
            sim.step(1.1, 0.03).unwrap();
            assert!(sim.empty());
        }
    }

    #[test]
    fn job_edits_preserve_the_simulation_clock_and_angular_velocity() {
        let emitter = crysirror_vfx::EmitterSpec::default().compile(&Default::default()).unwrap();
        let transform = Mat4::IDENTITY.to_cols_array_2d();
        let mut particle = spawn_particle(&emitter, 19, transform).unwrap();
        particle.position = [10., 0., 0.];
        particle.velocity = [4., 0., 0.];
        particle.rotation = 0.;
        particle.lifetime = 3.;
        let mut sim = Simulation {
            manual: false, emitter, transform, next: 27, time: 5., particles: vec![],
        };
        sim.apply_job(vec![particle], vec![2.]);
        let rows = sim.snapshot(5.25, 0.25).unwrap();
        assert_eq!(rows[0].id, 19);
        assert_eq!(rows[0].position[0], 11.);
        assert_eq!(rows[0].rotation, -0.5);
        assert_eq!(sim.next, 27);
        sim.apply_job(vec![], vec![]);
        assert!(sim.empty());
    }

    #[test]
    fn canvas_particle_preserves_birth_attributes_moves_once_and_expires() {
        let emitter = crysirror_vfx::EmitterSpec::default()
            .compile(&Default::default())
            .unwrap();
        let transform = Mat4::IDENTITY.to_cols_array_2d();
        let mut particle = spawn_particle(&emitter, 7, transform).unwrap();
        particle.position = [10., -9., 0.];
        particle.velocity = [30., 0., 0.];
        particle.rotation = 0.;
        particle.lifetime = 0.5;
        let size = [24., 27.];
        let color = [0.2, 0.5, 0.3, 0.8];
        let entry = Entry {
            particle,
            size,
            color,
            spin: 2.,
        };
        let mut sim = Simulation {
            manual: false,
            emitter,
            transform,
            next: 8,
            time: 1.,
            particles: vec![entry],
        };
        let before = sim.emitter.spec.initialize.clone();
        let p = sim.snapshot(1.1, 0.03).unwrap().remove(0);
        // Four equal 25ms steps move at 30 units/s.
        assert!((p.previous_position[0] - 12.25).abs() < 1e-4);
        assert_eq!((p.id, p.size, p.color), (7, size, color));
        assert!((p.position[0] - 13.).abs() < 1e-4);
        assert!((p.rotation - 0.2).abs() < 1e-5);
        assert_eq!(sim.snapshot(1.1, 0.02).unwrap()[0].position, p.position);
        assert!(sim.snapshot(1.6, 0.03).unwrap().is_empty());
        assert_eq!(sim.emitter.spec.initialize, before);
    }

    #[test]
    fn destroying_one_system_releases_only_its_particles_and_properties() {
        let mut state = Particles::default();
        for id in [7, 12] {
            state.scripted.insert(
                id,
                Simulation {
                    manual: false,
                    emitter: crysirror_vfx::EmitterSpec::default()
                        .compile(&Default::default())
                        .unwrap(),
                    transform: Mat4::IDENTITY.to_cols_array_2d(),
                    time: 0.,
                    next: 1,
                    particles: Vec::new(),
                },
            );
            state.values.insert(
                (id, "MainModule.enabled".into()),
                (Value::I32(1), Vec::new(), None),
            );
            state.state.insert(id, Playback::default());
            state.emitted.insert(id, (0, 2));
        }
        state.forget_system(7);
        state.forget_system(7);
        assert_eq!(state.values_revision, 1);
        assert_eq!(state.values.len(), 1);
        assert_eq!(state.scripted.len(), 1);
        for id in [7, 12] {
            assert_eq!(state.state.contains_key(&id), id == 12);
            assert_eq!(state.scripted.contains_key(&id), id == 12);
            assert_eq!(state.emitted.contains_key(&id), id == 12);
            assert_eq!(
                state
                    .values
                    .contains_key(&(id, "MainModule.enabled".into())),
                id == 12
            );
        }
    }
}

impl Simulation {
    pub(super) fn identities(&self) -> std::collections::HashSet<u64> {
        self.particles.iter().map(|entry| entry.particle.id).collect()
    }

    pub(super) fn draw(&self) -> Vec<Particle> {
        self.particles
            .iter()
            .map(|entry| entry.particle.clone())
            .collect()
    }

    pub(super) fn trigger(
        &mut self,
        parents: &[Particle],
        parent_world: Mat4,
        flags: i64,
        probability: f32,
        event: u64,
        birth: Option<Mat4>,
    ) -> R<Vec<(u64, i32)>> {
        let mut spawned = Vec::new();
        let spec = &self.emitter.spec;
        let child_local = spec.space == SimulationSpace::Local;
        let world = Mat4::from_cols_array_2d(&self.transform);
        let into_child = if child_local {
            world.inverse() * parent_world
        } else {
            parent_world
        };
        // A manual event is a burst at the parent, never an independent
        // time-rate emitter. Delayed cycles need a separate event clock.
        let count = spec
            .spawn
            .bursts
            .iter()
            .filter(|b| b.time == 0.)
            .fold(0u32, |sum, b| sum.saturating_add(b.count));
        if count == 0 || probability <= 0. {
            return Ok(spawned);
        }
        let active = self.identities();
        for (index, parent) in parents.iter().enumerate() {
            if self.particles.len() >= spec.capacity as usize {
                break;
            }
            if probability < 1.
                && crysirror_vfx::random_f32(spec.seed, event, index as u32) >= probability
            {
                continue;
            }
            let center = into_child.transform_point3(Vec3::from_array(parent.position));
            for _ in 0..count.min(spec.capacity - self.particles.len() as u32) {
                let serial = next_id(&mut self.next, None, |id| active.contains(&id));
                let mut p = spawn_particle(&self.emitter, serial, self.transform)
                    .map_err(|err| host(format!("manual particle spawn: {err:#}")))?;
                if let Some(basis) = birth {
                    space::map_birth(&mut p, basis, true);
                }
                let origin = if child_local {
                    Vec3::ZERO
                } else {
                    world.w_axis.truncate()
                };
                p.position = (center + (Vec3::from_array(p.position) - origin)).to_array();
                p.previous_position = p.position;
                if flags & 1 != 0 {
                    for (c, inherited) in p.color.iter_mut().zip(parent.color) {
                        *c *= inherited;
                    }
                }
                if flags & 2 != 0 {
                    for (n, inherited) in p.size.iter_mut().zip(parent.size) {
                        *n *= inherited;
                    }
                }
                if flags & 4 != 0 {
                    p.rotation += parent.rotation;
                }
                if flags & 8 != 0 && parent.lifetime > 0. {
                    p.lifetime *= (1. - parent.age / parent.lifetime).clamp(0., 1.);
                    if p.lifetime <= 0. {
                        continue;
                    }
                }
                spawned.push((p.id, parent.id as u32 as i32));
                self.particles.push(Entry {
                    size: p.size,
                    color: p.color,
                    particle: p,
                    spin: 0.,
                });
            }
        }
        Ok(spawned)
    }
}

impl Simulation {
    pub(super) fn empty(&self) -> bool {
        self.particles.is_empty()
    }
}
