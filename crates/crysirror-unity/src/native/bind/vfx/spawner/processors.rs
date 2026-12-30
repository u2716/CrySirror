// SPDX-License-Identifier: MPL-2.0
//! Execute the graph's own SM5 initialization and update kernels on the
//! shared compute backend. Only CPU-fed systems with a shared append/consume
//! dead list can use this readback. No frame-count or lifetime estimates.
use super::*;
use crate::native::bind::compute::execute::{Kernel, buffer_kernel};
use crysirror_dxbc::compute as cs;

const INIT: i64 = 0x20000000;
const UPDATE: i64 = 0x30000000;

pub(super) struct System {
    capacity: u32,
    init: Stage,
    update: Stage,
    buffers: HashMap<usize, Storage>,
    dead: usize,
    free_count: usize,
    source: usize,
    layout: Vec<(i32, Ty, usize)>,
    indirect: Option<usize>,
}

struct Storage {
    buffer: cs::Buffer,
    counter: Option<u32>,
}

struct Stage {
    kernel: Kernel,
    width: u32,
    slots: HashMap<String, usize>,
    params: HashMap<String, Param>,
}

#[derive(Debug)]
enum Param {
    Property(i64, Ty),
    DeltaTime,
    IntToFloat(i64),
}

fn checked(v: Option<i64>) -> R<usize> {
    v.and_then(|x| usize::try_from(x).ok())
        .ok_or_else(|| host("invalid VFX buffer index or size"))
}
fn desc(a: &[Field], i: usize) -> R<&Fields> {
    match a.get(i) {
        Some(Field::Struct(f)) => Ok(f),
        _ => Err(host("VFX descriptor out of range")),
    }
}

fn value_words(v: &Field, ty: Ty) -> R<Vec<u32>> {
    let words = match v {
        Field::Int(n) => vec![*n as u32],
        Field::Bool(b) => vec![u32::from(*b)],
        Field::Float(f) => vec![(*f as f32).to_bits()],
        _ => props::floats(Some(v), ty.words())
            .ok_or_else(|| host("VFX numeric binding"))?
            .into_iter()
            .map(f32::to_bits)
            .collect(),
    };
    if words.len() != ty.words() {
        return Err(host("VFX numeric width mismatch"));
    }
    Ok(words)
}

// VFXExpressionOperation and VFXValueType as serialized by runtime layout 12.
fn expression(expr: &[Field], i: i64) -> R<Param> {
    let node = desc(expr, checked(Some(i))?)?;
    match node.int("op") {
        Some(1) => {
            let ty = TYPES
                .into_iter()
                .find(|&t| Some(t as i64) == node.int("data[3]"))
                .ok_or_else(|| host("unsupported VFX expression value type"))?;
            Ok(Param::Property(i, ty))
        }
        Some(6) => Ok(Param::DeltaTime),
        Some(77) => {
            let src = checked(node.int("data[0]"))?;
            let value = desc(expr, src)?;
            if value.int("op") != Some(1) || value.int("data[3]") != Some(Ty::Int as i64) {
                return Err(host("VFX int-to-float expression requires a signed value"));
            }
            Ok(Param::IntToFloat(src as i64))
        }
        other => Err(host(format!(
            "VFX compute expression {other:?} not supported"
        ))),
    }
}

struct Step<'a> {
    engine: &'a Engine,
    vm: &'a mut Runtime,
    component: i32,
    asset: i32,
    delta: f32,
}

impl Stage {
    fn prepare(files: &mut Files, file: usize, task: &Fields, expr: &[Field]) -> R<Self> {
        let p = task
            .pptr("processor")
            .ok_or_else(|| host("VFX task without processor"))?;
        let file = files
            .resolve(file, p.file_id)
            .map_err(crate::native::anyhow_err)?
            .ok_or_else(|| host("unresolved VFX processor file"))?;
        let src = Source {
            file,
            path_id: p.path_id,
        };
        if files.info(src).map_err(crate::native::anyhow_err)?.class_id != 72 {
            return Err(host("VFX processor requires ComputeShader"));
        }
        let f = files.decode(src).map_err(crate::native::anyhow_err)?;
        let (kernel, width) = buffer_kernel(&f)?;
        let mut slots = HashMap::new();
        for x in records(task, "buffers") {
            let name = x.string("nameId").ok_or_else(|| host("unnamed VFX slot"))?;
            if slots
                .insert(name.into(), checked(x.int("index"))?)
                .is_some()
            {
                return Err(host("duplicate VFX buffer binding"));
            }
        }
        let mut params = HashMap::new();
        for x in records(task, "values") {
            let name = x
                .string("nameId")
                .ok_or_else(|| host("unnamed VFX parameter"))?;
            let index = x
                .int("index")
                .ok_or_else(|| host("invalid VFX value index"))?;
            params.insert(name.into(), expression(expr, index)?);
        }
        Ok(Self {
            kernel,
            width,
            slots,
            params,
        })
    }

    fn constants(&self, step: &mut Step, layout: &Fields, n: u32, groups: u32) -> R<Vec<u32>> {
        let bytes = checked(layout.int("byteSize"))?;
        if bytes > 65536 || bytes % 4 != 0 {
            return Err(host("invalid VFX uniform size"));
        }
        let mut data = vec![0; bytes / 4];
        for p in records(layout, "params") {
            let key = p
                .string("name")
                .ok_or_else(|| host("VFX unnamed uniform"))?;
            let offset = checked(p.int("offset"))?;
            let word = offset / 4;
            if offset % 4 != 0 || p.int("arraySize").unwrap_or(0) > 0 {
                return Err(host("unsupported VFX uniform layout"));
            }
            let mut evaluate = |index, ty: Ty| {
                expression_at(
                    step.engine,
                    step.vm,
                    step.asset,
                    step.component,
                    index,
                    ty.field(),
                )
                .map(|v| v.0)
            };
            let words = match key {
                "nbSpawned" | "nbMax" => vec![n],
                "dispatchWidth" => vec![groups],
                _ => match self.params.get(key) {
                    Some(Param::Property(i, ty)) => value_words(&evaluate(*i, *ty)?, *ty)?,
                    Some(Param::IntToFloat(i)) => {
                        let Field::Int(v) = evaluate(*i, Ty::Int)? else {
                            return Err(host("VFX signed constant"));
                        };
                        vec![(v as i32 as f32).to_bits()]
                    }
                    Some(Param::DeltaTime) => vec![step.delta.to_bits()],
                    None => return Err(host(format!("unbound VFX uniform {key}"))),
                },
            };
            if p.int("rowCount") != Some(1) || p.int("colCount") != Some(words.len() as i64) {
                return Err(host("VFX uniform shape mismatch"));
            }
            data.get_mut(word..word + words.len())
                .ok_or_else(|| host("VFX uniform offset"))?
                .copy_from_slice(&words);
        }
        Ok(data)
    }

    fn run(&self, step: &mut Step, buffers: &mut HashMap<usize, Storage>, n: u32) -> R<()> {
        if n == 0 {
            return Ok(());
        }
        let groups = n.div_ceil(self.width);
        let mut b = cs::Bindings::default();
        for (slot, layout) in &self.kernel.cb {
            b.constants
                .insert(*slot, self.constants(step, layout, n, groups)?);
        }
        let mut out = Vec::new();
        let mut used = HashSet::new();
        for (write, slot, name) in &self.kernel.views {
            let i = *self
                .slots
                .get(name)
                .ok_or_else(|| host(format!("unbound VFX resource {name}")))?;
            if !used.insert(i) {
                return Err(host("aliased VFX dispatch bindings"));
            }
            let storage = buffers
                .get_mut(&i)
                .ok_or_else(|| host("missing VFX buffer"))?;
            let data = if *write {
                std::mem::take(&mut storage.buffer.data)
            } else {
                storage.buffer.data.clone()
            };
            let buffer = cs::Buffer {
                stride: storage.buffer.stride,
                data,
            };
            if *write {
                if let Some(count) = storage.counter {
                    b.counters.insert(*slot, count);
                }
                b.outputs.insert(*slot, buffer);
                out.push((*slot, i));
            } else {
                b.inputs.insert(*slot, buffer);
            }
        }
        let mut result = cs::dispatch_resources(
            &self.kernel.program,
            [groups, 1, 1],
            b,
            cs::Images::default(),
        )
        .map_err(crate::native::anyhow_err)?;
        for (slot, i) in out {
            let storage = buffers.get_mut(&i).unwrap();
            storage.buffer = result
                .buffers
                .remove(&slot)
                .ok_or_else(|| host("missing VFX output"))?;
            if storage.counter.is_some() {
                let n = *result
                    .counters
                    .get(&slot)
                    .ok_or_else(|| host("missing VFX counter"))?;
                if n as usize > storage.buffer.data.len() {
                    return Err(host("VFX counter out of range"));
                }
                storage.counter = Some(n);
            }
        }
        Ok(())
    }
}

impl System {
    fn prepare(e: &Engine, instance: &Instance, p: &population::Particle) -> R<Self> {
        let (file, sys, info) = props::with_fields(e, instance.asset, |f, file| {
            Some((
                file?,
                desc(f.array("m_Systems")?, p.index).ok()?.clone(),
                f.fields("m_Infos")?.clone(),
            ))
        })?
        .ok_or_else(|| host("missing VFX graph file"))?;
        if info.int("m_RuntimeVersion") != Some(12)
            || p.sources.len() != 1
            || sys.int("flags").unwrap_or_default() & 5 != 1
        {
            return Err(host("unsupported VFX compute graph ABI or event source"));
        }
        let expr = info
            .fields("m_Expressions")
            .and_then(|s| s.array("m_Expressions"))
            .ok_or_else(|| host("VFX expression table"))?;
        let mut setup = None;
        let mut update = None;
        for task in records(&sys, "tasks") {
            match task.int("type") {
                Some(INIT) if setup.is_none() && update.is_none() => setup = Some(task),
                Some(UPDATE) if setup.is_some() && update.is_none() => update = Some(task),
                // Camera sorting and render-output tasks don't change the dead list.
                Some(0x30000001 | 0x40000000..=0x4fffffff) if update.is_some() => {}
                _ => return Err(host("unsupported VFX particle task sequence")),
            }
        }
        let stage = |t: Option<&Fields>| -> R<Stage> {
            let mut files = e.files()?;
            Stage::prepare(
                &mut files,
                file,
                t.ok_or_else(|| host("missing VFX init or update"))?,
                expr,
            )
        };
        let init = stage(setup)?;
        let update = stage(update)?;
        let binding = |name| checked(population::binding(&sys, "buffers", name));
        let dead = binding("deadList")?;
        let free_count = binding("deadListCount")?;
        let source = binding("sourceAttributeBuffer")?;
        let attrs = binding("attributeBuffer")?;
        if init.slots.get("deadListIn") != Some(&dead)
            || update.slots.get("deadListOut") != Some(&dead)
            || init.slots.get("deadListCount") != Some(&free_count)
            || init.slots.get("sourceAttributeBuffer") != Some(&source)
            || init.slots.get("attributeBuffer") != Some(&attrs)
            || update.slots.get("attributeBuffer") != Some(&attrs)
            || [attrs, source, free_count, dead]
                .into_iter()
                .collect::<HashSet<_>>()
                .len()
                != 4
        {
            return Err(host("inconsistent VFX particle buffer bindings"));
        }
        let indirect = update.slots.get("indirectBuffer").copied();
        if indirect.is_some_and(|i| [attrs, source, free_count, dead].contains(&i)) {
            return Err(host("aliased VFX indirect buffer"));
        }
        let table = info
            .array("m_Buffers")
            .ok_or_else(|| host("missing VFX buffer table"))?;
        let mut buffers = HashMap::new();
        let mut budget = 16usize * 1024 * 1024;
        for i in [attrs, source, free_count, dead]
            .into_iter()
            .chain(indirect)
        {
            let d = desc(table, i)?;
            let counted = i == dead || Some(i) == indirect;
            let n = checked(d.int("size"))?;
            if d.int("stride") != Some(4)
                || n == 0
                || d.int("type") != Some(if counted { 4 } else { 1 })
                || (counted && n != p.capacity as usize)
                || (i == free_count && n != 1)
            {
                return Err(host("unsupported VFX storage descriptor"));
            }
            budget = budget
                .checked_sub(n)
                .ok_or_else(|| host("VFX simulation buffer budget exceeded"))?;
            let data = if i == dead {
                (0..p.capacity).rev().collect()
            } else {
                vec![0; n]
            };
            buffers.insert(
                i,
                Storage {
                    buffer: cs::Buffer { stride: 4, data },
                    counter: counted.then_some(if i == dead { p.capacity } else { 0 }),
                },
            );
        }
        let d = desc(table, source)?;
        if d.int("capacity") != Some(1) {
            return Err(host("VFX requires one CPU source record"));
        }
        let mut layout = Vec::new();
        for entry in records(d, "layout") {
            let name = entry
                .string("name")
                .ok_or_else(|| host("unnamed VFX source attribute"))?;
            let ty = TYPES
                .into_iter()
                .find(|t| entry.int("type") == Some(*t as i64))
                .ok_or_else(|| host("untyped VFX attribute"))?;
            let offset = entry
                .fields("offset")
                .ok_or_else(|| host("missing VFX source offset"))?;
            let start = checked(offset.int("bucket"))?
                .checked_add(checked(offset.int("element"))?)
                .ok_or_else(|| host("VFX source overflow"))?;
            if start.saturating_add(ty.words()) > buffers[&source].buffer.data.len() {
                return Err(host("VFX source exceeds storage"));
            }
            layout.push((e.gfx()?.property_id(name), ty, start));
        }
        Ok(Self {
            capacity: p.capacity,
            init,
            update,
            buffers,
            dead,
            free_count,
            source,
            layout,
            indirect,
        })
    }

    fn advance(&mut self, step: &mut Step, lane: Option<&Lane>) -> R<u32> {
        let free = self.buffers[&self.dead].counter.unwrap();
        self.buffers.get_mut(&self.free_count).unwrap().buffer.data[0] = free;
        if let Some(lane) = lane
            && lane.state.spawn >= 1.
            && free != 0
        {
            let n = (lane.state.spawn as u32).min(free);
            let src = &mut self.buffers.get_mut(&self.source).unwrap().buffer.data;
            let spawn = step.engine.gfx()?.property_id("spawnCount");
            for &(key, ty, offset) in &self.layout {
                if key == spawn && ty == Ty::Float {
                    src[offset] = (n as f32).to_bits();
                } else {
                    let (_, value) = lane
                        .event
                        .values
                        .get(&key)
                        .filter(|(t, _)| *t == ty)
                        .ok_or_else(|| host("missing VFX source event attribute"))?;
                    let words = value_words(value, ty)?;
                    src[offset..offset + words.len()].copy_from_slice(&words);
                }
            }
            self.init.run(step, &mut self.buffers, n)?;
        }
        if let Some(i) = self.indirect {
            self.buffers.get_mut(&i).unwrap().counter = Some(0);
        }
        self.update.run(step, &mut self.buffers, self.capacity)?;
        let free = self.buffers[&self.dead].counter.unwrap();
        self.buffers.get_mut(&self.free_count).unwrap().buffer.data[0] = free;
        self.capacity
            .checked_sub(free)
            .ok_or_else(|| host("VFX dead-list overflow"))
    }
}

// A failed dispatch discards its private state and publishes no count.
// Preserve CPU event callbacks even when another processor needs GPU events.
pub(super) fn tick(
    e: &Engine,
    vm: &mut Runtime,
    id: i32,
    p: &population::Particle,
    inst: &mut Instance,
    delta: f32,
) {
    if !inst.compute.contains_key(&p.index) {
        let system = System::prepare(e, inst, p)
            .map_err(|err| {
                e.warn(format!(
                    "VFX asset {} system {}: population unavailable: {err}",
                    inst.asset, p.index
                ));
            })
            .ok();
        inst.compute.insert(p.index, system);
    }
    let Some(Some(sys)) = inst.compute.get_mut(&p.index) else {
        return;
    };
    let mut step = Step {
        engine: e,
        vm,
        component: id,
        asset: inst.asset,
        delta,
    };
    match sys.advance(&mut step, inst.lanes.get(&p.sources[0])) {
        Ok(n) => {
            inst.counts.insert(p.index, n);
        }
        Err(err) => {
            e.warn(format!(
                "VFX asset {} system {}: population dispatch failed: {err}",
                inst.asset, p.index
            ));
            inst.compute.insert(p.index, None);
            inst.counts.remove(&p.index);
        }
    }
}

#[test]
#[ignore = "installed VFXModule, original CPU-spawned SM5 kill graph, isolated QA storage"]
fn installed_vfx_dispatch_tracks_burst_lifetime_and_recycle() -> anyhow::Result<()> {
    use crate::native::{bind, session, world::Kind};
    use anyhow::Context;
    use crysirror_core::{
        path::{Mount, VfsPath},
        state::ClientId,
    };
    use std::path::PathBuf;
    let dir = PathBuf::from(std::env::var("UNITY_FRAMEWORK_DIR")?);
    let mut vm = Runtime::with_game_config(Default::default());
    for m in [
        "UnityEngine.SharedInternalsModule",
        "UnityEngine.CoreModule",
        "UnityEngine.VFXModule",
    ] {
        vm.load_assembly(&std::fs::read(dir.join(format!("{m}.dll")))?)?;
    }
    let data = PathBuf::from(std::env::var("UNITY_DATA")?);
    let qa = PathBuf::from(std::env::var("UNITY_QA_STATE")?);
    let mut vfs = crysirror_runtime::vfs::DiskVfs::new(data.parent().context("asset root")?, &qa)?;
    let client = ClientId(1);
    vfs.register(client, "unity", "vfx-run")?;
    let storage = vfs.storage(client)?;
    let e = session::empty_engine_with_storage(
        &std::env::var("UNITY_FRAMEWORK_VERSION")?,
        [64, 64],
        storage.clone(),
    );
    let path = VfsPath::new(Mount::Asset, &std::env::var("UNITY_VFX_BUNDLE")?)?;
    let bundle = crate::bundle::Bundle::open(storage.open_asset(&path)?)?;
    let src = {
        let mut files = e.files()?;
        let i = files.open_bundle(&path, bundle)?;
        files.bundles[i]
            .files
            .iter()
            .find_map(|&file| {
                files.files[file]
                    .file
                    .objects
                    .iter()
                    .find(|o| o.class_id == 2058629509)
                    .map(|o| Source {
                        file,
                        path_id: o.path_id,
                    })
            })
            .context("particle graph")?
    };
    bind::install(&mut vm, &e);
    let scene = e.world()?.new_scene("Particles", "Particles.unity", 0);
    e.world()?.active_scene = scene;
    let fx = owner!(e, "VisualEffect");
    let ty = e.managed_type(&vm, fx)?;
    let graph = e.managed_type(&vm, owner!(e, "VisualEffectAsset"))?;
    let go = bind::core::create_game_object(&e, &mut vm, None, "Particles", false)?;
    let id = bind::core::add_component(&e, &mut vm, go, &ty)?;
    let obj = e.world()?.wrapper(id)?;
    let handle = vm.new_object(&graph)?;
    let fields = e.files()?.decode(src)?;
    let asset = bind::material::new_asset(&e, &mut vm, handle, 2058629509, "Effect", fields)?;
    if let Kind::Asset(a) = &mut e.world()?.obj_mut(asset)?.kind {
        a.source = Some(src);
    }
    let setter = vm.find_method(ty.assembly, fx, "set_visualEffectAsset", 1)?;
    vm.invoke(setter, &[obj.clone(), Value::Object(handle)])?;
    let getter = vm.find_method(ty.assembly, fx, "get_aliveParticleCount", 0)?;
    let alive = |vm: &mut Runtime| -> anyhow::Result<i32> {
        Ok(vm
            .invoke(getter.clone(), std::slice::from_ref(&obj))?
            .unwrap()
            .as_i32()?)
    };
    assert_eq!(alive(&mut vm)?, 0);
    for cycle in 0..2 {
        if cycle > 0 {
            enqueue(&e, &mut vm, &obj, "OnPlay".into(), &Value::Null)?;
        }
        simulate(&e, &mut vm, id, 1. / 60., 1)?;
        if let Ok(log) = e.log.lock() {
            for l in log.iter().filter(|s| s.contains("VFX")) {
                eprintln!("{l}")
            }
        }
        let initial = alive(&mut vm)?;
        assert!(initial > 0);
        let verify = |n: i32| -> anyhow::Result<()> {
            let m = manager(&e)?;
            let inst = &m.instances[&id];
            let system = inst.compute.values().next().unwrap().as_ref().unwrap();
            let free = system.buffers[&system.dead].counter.unwrap();
            assert_eq!(free + n as u32, system.capacity);
            if let Some(i) = system.indirect {
                assert_eq!(system.buffers[&i].counter, Some(n as u32));
            }
            Ok(())
        };
        verify(initial)?;
        let mut frames = 1;
        while frames < 600 && alive(&mut vm)? > 0 {
            simulate(&e, &mut vm, id, 1. / 60., 1)?;
            frames += 1;
        }
        assert_eq!(alive(&mut vm)?, 0);
        verify(0)?;
        eprintln!("VFX kernel cycle {cycle} survivors {initial} -> 0 in {frames} steps");
    }
    Ok(())
}
