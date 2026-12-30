// SPDX-License-Identifier: MPL-2.0
//! A running Mono player: engine construction, the startup sequence
//! (RuntimeInitializeOnLoad callbacks around the first scene) and frames.
use super::{
    Clock, Engine, R, Shared, assets::Files, bind, host, lifecycle,
    world::World,
};
use crate::{
    Reader, SerializedFile, TreeRegistry, class_id,
    player_init::Callback,
};
use anyhow::{Context, Result};
use crysirror_core::service::ClientStorage;
use crysirror_dotnet::clr::{MethodHandle, Runtime, Value};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
};

pub(crate) struct Setup {
    pub script_aliases: HashMap<String,String>,
    pub catalog: Arc<crate::player_paths::prefetch::Pipeline>,
    pub storage: Arc<dyn ClientStorage>,
    pub data_dir: String,
    pub registry: TreeRegistry,
    pub build_scenes: Vec<String>,
    pub unity_version: String,
    pub identity: crate::player_settings::ApplicationInfo,
    pub canvas: [u32; 2],
    pub log: Vec<String>,
    pub host_font: Option<bind::text::HostFont>,
}

/// `TagManager` (class 78): the custom tag names, the layer names and the
/// sorting layers (name, unique id); Unity 6 appends the rendering layer
/// names. Sorting layer entries end with a
/// `locked` flag in the players that serialize one; the layout that
/// consumes the object exactly is used, and none when neither does.
pub(super) fn tag_manager(managers: &SerializedFile) -> (Vec<String>, Vec<String>, Vec<(String, u32)>, Vec<String>) {
    let Some(info) = managers.objects.iter().find(|o| o.class_id == 78) else { return Default::default() };
    let Ok(bytes) = managers.bytes(info) else { return Default::default() };
    let mut r = Reader::new(&bytes);
    let read = |r: &mut Reader| -> Option<Vec<String>> {
        let n = r.count(4).ok()?;
        let mut v = Vec::with_capacity(n);
        for _ in 0..n {
            v.push(r.string().ok()?);
        }
        Some(v)
    };
    let tags = read(&mut r).unwrap_or_default();
    let layers = read(&mut r).unwrap_or_default();
    let tail = &bytes[r.position().min(bytes.len())..];
    let sorting = [true, false].into_iter().find_map(|locked| {
        let mut r = Reader::new(tail);
        let n = r.count(4).ok()?;
        let mut v = Vec::with_capacity(n);
        for _ in 0..n {
            let name = r.string().ok()?;
            let id = r.u32().ok()?;
            if locked {
                r.u8().ok()?;
                r.align().ok()?;
            }
            v.push((name, id));
        }
        if r.remaining() == 0 {
            return Some((v, Vec::new()));
        }
        let rendering = read(&mut r)?;
        r.align().ok()?;
        (r.remaining() == 0).then_some((v, rendering))
    }).unwrap_or_default();
    let (sorting, rendering) = sorting;
    (tags, layers, sorting, rendering)
}

mod layer_batch;
pub(super) mod ui_upload;
mod quit;
mod quit_early_linux;

pub(crate) struct Session {
    quit_profile: Option<quit::Profile>,
    pub engine: Shared,
    started: u64,
    previous: u64,
    /// Serialized `put` last sent for each presented layer id. The host
    /// retains a layer until it is removed, so an identical put is skipped.
    sent: std::collections::HashMap<u32, Vec<u8>>,
    sent_epoch: u64,
    static_world: super::render::static_world::Presentation,
    pub(crate) keyboard: bind::runtime::ime::TextSession,
    pub(crate) sound: bind::audio::output::Output,
}

fn initialize(vm: &mut Runtime, c: &Callback) -> Result<()> {
    let name = c.assembly.strip_suffix(".dll").unwrap_or(&c.assembly);
    // The manifest separates nested classes with a slash.
    let class = c.class.replace('/', "+");
    let ty_name = if c.namespace.is_empty() { class } else { format!("{}.{class}", c.namespace) };
    let id = vm
        .assemblies()
        .find(|(_, a)| a.name == name)
        .map(|(id, _)| id)
        .with_context(|| format!("no such assembly {name}"))?;
    let ty = vm.find_type(id, &ty_name)?;
    let assembly = vm.assembly(id)?;
    let method = assembly
        .type_def(ty.token)?
        .methods
        .iter()
        .map(|&t| assembly.method(t))
        .collect::<Result<Vec<_>, _>>()?
        .into_iter()
        .find(|m| m.name == c.method && !m.signature.has_this && m.signature.params.is_empty())
        .map(|m| m.token)
        .context("initializer must be static void with zero arguments")?;
    vm.invoke(MethodHandle::new(id, method), &[])?;
    Ok(())
}

/// Serialized manager state is separate from engine construction so binding
/// tests can use a completely empty domain with no player files or callbacks.
#[derive(Default)]
struct Managers {
    build_target: Option<i32>,
    tags: Vec<String>,
    layers: Vec<String>,
    sorting_layers: Vec<(String, u32)>,
    rendering_layers: Vec<String>,
    resources: Vec<(String, crate::PPtr)>,
    resource_file: Option<usize>,
    clock: Clock,
    quality: bind::quality::Quality,
    audio: Option<bind::audio::Audio>,
    nav_settings: bind::nav_settings::Settings,
    input: bind::runtime::InputState,
    vfx: bind::vfx::spawner::Manager,
}

impl Managers {
    fn into_engine(self, setup: Setup, files: Files) -> Shared {
        let Self { tags, layers, sorting_layers, rendering_layers, resources, resource_file, build_target,
            clock, audio, quality, nav_settings, input, vfx } = self;
        Arc::new(Engine {
            world: Mutex::new(World::new()),
            files: Mutex::new(files),
            layouts: Default::default(),
            loaded: Mutex::new(HashMap::new()),
            lifecycle: Mutex::new(lifecycle::Schedule::default()),
            clock: Mutex::new(clock),
            types: Mutex::new(HashMap::new()),
            serialized_fields: Mutex::new(Default::default()),
            messages: Mutex::new(Default::default()),
            log: Mutex::new(setup.log),
            tags,
            layers,
            sorting_layers,
            rendering_layers,
            pipeline_settings: Default::default(),
            build_scenes: setup.build_scenes,
            data_dir: setup.data_dir,
            unity_version: setup.unity_version,
            build_target,
            physics_2d: Default::default(),
            graphics_state_collections: Default::default(),
            mipmap_limit_groups: Default::default(),
            audio_containers: Default::default(),
            low_level_physics2d: Default::default(),
            natives: Mutex::new((HashMap::new(), 0)),
            screen: Mutex::new(setup.canvas),
            settings: Mutex::new(bind::runtime::Settings { quality, ..Default::default() }),
            input: Mutex::new(input),
            identity: setup.identity,
            ops: Mutex::new((HashMap::new(), 0)),
            collection_memory: Default::default(),
            transform_arrays: Default::default(),
            scene_requests: Mutex::default(),
            bundles: Mutex::new(bind::assets::Bundles {
                resources,
                resource_file,
                ..Default::default()
            }),
            storage: setup.storage,
            temp: Mutex::new((0, Vec::new())),
            gfx: Mutex::new(Default::default()),
            msgpack: Default::default(),
            catalog: setup.catalog,
            bags: Default::default(),
            gui: Default::default(),
            fonts: Default::default(),
            player_loop: Default::default(),
            auto: Default::default(),
            compute_buffers: Default::default(),
            readbacks: Default::default(),
            tasks: Default::default(),
            wrappers: Default::default(),
            command_buffers: Default::default(),
            animators: Default::default(),
            animation_streams: Default::default(),
            animated: Default::default(),
            bound_properties: Default::default(),
            property_defaults: Default::default(),
            nav_settings: Mutex::new(nav_settings),
            vfx: Mutex::new(vfx),
            captures: Mutex::default(),
            probes: Default::default(),
            culling: Default::default(),
            yoga: Default::default(),
            late_settings: Default::default(),
            marker_blocks: Default::default(),
            font_engine: Default::default(),
            text_faces: Default::default(),
            services: Default::default(),
            device_settings: Default::default(),
            uir: Default::default(),
            cancellation: Default::default(),
            dsp: Default::default(),
            legacy_peer: Default::default(),
            devices: Default::default(),
            dynamics: Default::default(),
            physics_meshes: Default::default(),
            broadcast_cache: Default::default(),
            web: Default::default(),
            particles: Default::default(),
            attachments: Default::default(),
            audio: Mutex::new(audio.unwrap_or_else(bind::audio::Audio::new)),
            video: Default::default(),
        })
    }
}

#[cfg(test)]
pub(crate) fn empty_engine(version: &str, canvas: [u32; 2]) -> Shared {
    empty_engine_for_target(version, canvas, None)
}

#[cfg(test)]
pub(crate) fn empty_engine_with_storage(
    version: &str,
    canvas: [u32; 2],
    storage: Arc<dyn ClientStorage>,
) -> Shared {
    let setup = Setup {
        host_font: None,
        script_aliases: Default::default(),
        catalog: Default::default(),
        storage,
        data_dir: String::new(),
        registry: TreeRegistry::default(),
        build_scenes: vec![],
        unity_version: version.into(),
        canvas,
        log: vec![],
        identity: crate::player_settings::ApplicationInfo {
            product: String::new(),
            company: String::new(),
            version: None,
            cloud_project: None,
            build_guid: None,
            pro_build: None,
        },
    };
    let files = Files::new(setup.storage.clone(), "", TreeRegistry::default());
    Managers::default().into_engine(setup, files)
}

#[cfg(test)]
pub(crate) fn empty_engine_for_target(version: &str, canvas: [u32; 2], build_target: Option<i32>) -> Shared {
    use crysirror_core::path::{Mount, VfsPath};
    struct Empty;
    impl ClientStorage for Empty {
        fn read(&self, _: &VfsPath) -> crysirror_core::Result<Vec<u8>> {
            Err(crysirror_core::Error::NotFound)
        }
        fn write_atomic(&self, _: &VfsPath, _: &[u8]) -> crysirror_core::Result<()> {
            Err(crysirror_core::Error::ReadOnly)
        }
        fn remove(&self, _: &VfsPath) -> crysirror_core::Result<()> {
            Err(crysirror_core::Error::ReadOnly)
        }
        fn list(&self, _: Mount, _: &str) -> crysirror_core::Result<Vec<String>> {
            Ok(vec![])
        }
    }
    let setup = Setup {
        host_font: None,
        script_aliases: Default::default(),
        catalog: Default::default(),
        storage: Arc::new(Empty), data_dir: String::new(), registry: TreeRegistry::default(),
        build_scenes: vec![], unity_version: version.into(), canvas, log: vec![],
        identity: crate::player_settings::ApplicationInfo {
            product: String::new(), company: String::new(), version: None,
            cloud_project: None, build_guid: None, pro_build: None,
        },
    };
    let files = Files::new(setup.storage.clone(), "", TreeRegistry::default());
    Managers { build_target, ..Default::default() }.into_engine(setup, files)
}

/// Attach player assets to an empty engine for component tests without
/// starting a game, loading build scenes or calling application entry points.
#[cfg(test)]
pub(crate) fn mount_test_assets(e: &Engine, modules: &std::path::Path, scope: &str) -> Result<()> {
    let data = modules.parent().context("data directory")?;
    let dir = data.file_name().and_then(|d| d.to_str()).context("data directory name")?;
    let qa = std::env::temp_dir().join(format!("crysirror-unity-{scope}-{}-{}",
        std::process::id(), std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)?.as_nanos()));
    std::fs::create_dir(&qa)?;
    let mut vfs = crysirror_runtime::vfs::DiskVfs::new(data.parent().context("game root")?, &qa)?;
    let client = crysirror_core::state::ClientId(1);
    vfs.register(client, "unity", scope)?;
    let storage = vfs.storage(client)?;
    let registry = super::trees::build(storage.as_ref(), dir, &|| Ok(()), &mut vec![])?;
    *e.files()? = Files::new(storage, dir, registry);
    Ok(())
}

impl Session {
    #[cfg(test)]
    pub fn start(vm: &mut Runtime, setup: Setup, callbacks: &[Callback], now: u64) -> Result<Self> {
        Self::start_with_services(vm, setup, callbacks, now, None)
    }

    pub fn start_with_services(
        vm: &mut Runtime, setup: Setup, callbacks: &[Callback], now: u64,
        services: Option<Arc<dyn crate::player::LegacyServices>>,
    ) -> Result<Self> {
        Self::start_with_hook(vm, setup, callbacks, now, services, |_, _| Ok(()))
    }

    /// Starts a player session, invoking `before_managed` right after
    /// `bind::install` has populated the CLR handlers and before any managed
    /// startup callback or scene script executes.
    pub fn start_with_hook<G>(
        vm: &mut Runtime, mut setup: Setup, callbacks: &[Callback], now: u64,
        services: Option<Arc<dyn crate::player::LegacyServices>>,
        before_managed: impl FnOnce(&Shared, &mut Runtime) -> Result<G>,
    ) -> Result<Self> {
        let mut files = Files::new(setup.storage.clone(), &setup.data_dir, std::mem::take(&mut setup.registry));
        files.select_original_player(vm, &setup.unity_version);
        files.script_aliases = std::mem::take(&mut setup.script_aliases);
        let manager_name = files.manager_filename();
        let managers_index = files.player_file(manager_name)?;
        let managers = &files.files[managers_index].file;
        let quit_profile = if manager_name == "mainData" {
            Some(quit::Profile::Legacy)
        } else {
            quit::Profile::for_player(vm, &setup.unity_version, managers.platform)
        };
        let (tags, layers, sorting_layers, rendering_layers) = tag_manager(managers);
        let resources = if manager_name == "mainData" {
            if crate::player::legacy12::matches(managers, &setup.unity_version) {
                crate::player::legacy12::resources(managers)?
            } else if crate::player::legacy5::matches_main_data(managers, &setup.unity_version) {
                crate::player::legacy5::resources(managers)?
            } else {
                crate::player::legacy3::resources(managers)?
            }
        } else {
            match managers.objects.iter().find(|o| o.class_id == class_id::RESOURCE_MANAGER) {
                Some(info) => crate::classes::resource_container_64(&managers.bytes(info)?)?
                    .into_iter()
                    .map(|(n, p)| (n.to_ascii_lowercase(), p))
                    .collect(),
                None => Vec::new(),
            }
        };
        let clock = Clock::from_player(&files, managers_index)?;
        let quality = bind::quality::Quality::from_player(&files, managers_index)?;
        let nav_settings = bind::nav_settings::Settings::load(&files, managers_index)?;
        let input = bind::runtime::InputState::load(&files, managers_index)?;
        let vfx = bind::vfx::spawner::Manager::load(&files, managers_index)?;
        // Formats 5 and 6 have no BuildTarget in the serialized header.
        let target = if matches!(managers.format, 5 | 6) {
            if setup.data_dir == "Contents/Data" { 2 } else { 5 }
        } else {
            managers.platform
        };
        let host_font = setup.host_font.take();
        let mut audio = bind::audio::Audio::new();
        audio.load_settings(&files, managers_index)?;
        let engine = Managers {
            tags, layers, sorting_layers, rendering_layers, resources, resource_file: Some(managers_index),
            build_target: Some(target), audio: Some(audio), clock, quality, nav_settings, input, vfx,
        }.into_engine(setup, files);
        // Texts are laid out once while the first scene starts.
        engine.fonts()?.set_host(host_font);
        if matches!(engine.unity_version.split('.').next(), Some("1" | "2" | "3" | "4" | "5")) {
            engine.settings()?.publisher = services;
        }
        bind::install(vm, &engine);
        let _hook_guard = before_managed(&engine, vm)?;
        let missing = std::env::var_os("CRYSIRROR_UNITY_ICALL_REPORT");
        let inventory = std::env::var_os("CRYSIRROR_UNITY_ICALL_MATRIX");
        if missing.is_some() || inventory.is_some() {
            if let Err(error) = icall_report(vm, &engine, missing.as_deref().map(std::path::Path::new),
                inventory.as_deref().map(std::path::Path::new)) {
                engine.warn(format!("Unity internal-call diagnostics: {error}"));
            }
        }
        let e = &*engine;
        let first = e.build_scenes.first().cloned().context("empty build scene list")?;
        let name = first.rsplit('/').next().unwrap_or(&first).trim_end_matches(".unity").to_owned();
        let handle = e.world().map_err(anyhow::Error::from)?.new_scene(&name, &first, 0);
        e.world().map_err(anyhow::Error::from)?.active_scene = handle;
        bind::tasks::start(e, vm).context("install the main-thread synchronization context")?;
        bind::physics2d::low_level::settings::load_project(e, vm, managers_index)
            .context("load low-level 2D physics project settings")?;
        for c in callbacks.iter().filter(|c| c.phase != 0) {
            initialize(vm, c).with_context(|| format!("Unity startup phase {} {}!{}.{}::{}", c.phase, c.assembly, c.namespace, c.class, c.method))?;
        }
        bind::scenes::load_into(e, vm, 0, handle).context("load the first build scene")?;
        for c in callbacks.iter().filter(|c| c.phase == 0) {
            initialize(vm, c).with_context(|| format!("Unity startup {}!{}.{}::{}", c.assembly, c.namespace, c.class, c.method))?;
        }
        Ok(Self { quit_profile, engine, started: now, previous: now, sent: Default::default(), sent_epoch: 0, static_world: Default::default(), keyboard: Default::default(), sound: Default::default() })
    }

    pub(crate) fn quit_pending(&self) -> R<bool> {
        Ok(self.quit_profile.is_some() && self.engine.settings()?.quit_requested)
    }

    pub(crate) fn finish_quit(&self, vm: &mut Runtime) -> R<Option<i32>> {
        if let Some(profile) = self.quit_profile {
            quit::finish(&self.engine, vm, profile)
        } else {
            Ok(None)
        }
    }

    pub fn update(&mut self, vm: &mut Runtime, now: u64) -> R<()> {
        let e = &*self.engine;
        {
            let mut c = e.clock.lock().map_err(|_| host("clock"))?;
            let elapsed = now.saturating_sub(self.previous);
            let step = if c.frame == 0 && elapsed == 0 { 16 } else { elapsed };
            let realtime = now.saturating_sub(self.started).max(if c.frame == 0 { step } else { 0 });
            c.player_update(step, realtime, !e.since(7000, 0));
        }
        bind::camera::sorting_2017::frame_boundary(e)?;
        if e.clock()?.frame > 1 {
            bind::collections::expire_temp(e, vm)?;
        }
        e.input()?.update_axes(e.clock()?.unscaled_delta);
        self.previous = now;
        trace_phase(e, vm, "scene_requests", |vm| bind::scenes::process_requests(e, vm))?;
        trace_phase(e, vm, "deferred", |vm| e.complete_deferred(vm))?;
        trace_phase(e, vm, "lifecycle", |vm| lifecycle::frame(e, vm))?;
        if let Some(path) = std::env::var_os("CRYSIRROR_CLR_HEAP_REPORT") {
            if e.clock()?.frame % 100 == 0 {
                heap_report(vm, e, &self.static_world, std::path::Path::new(&path))?;
            }
        }
        bind::substance::poll(e)?;
        bind::jobs::flush(e, vm)?;
        let mut input = e.input()?;
        input.pressed = [false; 3];
        input.released = [false; 3];
        input.keys_down.clear();
        input.keys_up.clear();
        input.scroll = Default::default();
        input.text.clear();
        Ok(())
    }

    /// The frame as ordered engine layer batches, uploading texture revisions that
    /// changed since they were last presented.
    pub fn present(&mut self, vm: &mut Runtime, host: &mut dyn crysirror_core::service::HostServices, client: crysirror_core::state::ClientId) -> Result<Vec<Vec<u8>>> {
        let e = &*self.engine;
        let mut timer = FrameProfile::start(|| e.clock().map_or(-1, |c| c.frame as i32), "present");
        bind::rendertexture::prune(e, vm)?;
        let mut frame = super::render::frame(e, vm)?;
        super::render::alpha_pages::prepare(e, host, client, &mut frame.groups)?;
        let mut layers = layer_batch::Layers::default();
        for (i, (order, rect, color)) in frame.clears.iter().enumerate() {
            let id = 1 + i as u32;
            layers.put(id, serde_json::json!({"op":"put","layer":{"id":id,"order":[-10000,3 * order],"rect":rect,"paint":{"kind":"solid","color":color}}}))?;
        }
        let mut report = String::new();
        if super::render::draw_report().is_some() {
            for sky in &frame.skyboxes {
                report.push_str(&format!(
                    "Skybox input camera={} material={} triangles={} gamma={} sky_textures={:?} cirrus_texture={:?}\n",
                    sky.camera, sky.material, sky.geometry.len(), sky.gamma, sky.sky_textures, sky.cirrus_texture,
                ));
                if let Some(mat) = e.gfx()?.materials.get(&sky.material) {
                    report.push_str(&format!(
                        "Skybox parameters shader={:?} keywords={:?} floats={:?} vectors={:?} textures={:?}\n",
                        mat.shader, mat.keywords, mat.floats, mat.colors,
                        mat.textures.iter().map(|(k, t)| (k, t.texture)).collect::<std::collections::BTreeMap<_, _>>(),
                    ));
                }
            }
        }
        bind::probes::present(e, host, client)?;
        bind::capture::present(e, vm, host, client)?;
        timer.stage("prepare");
        let synced = self.static_world.sync(e, vm, host, client, frame.size, &frame.skyboxes);
        timer.stage("world");
        // Immediate mesh draws last one frame.
        e.gfx()?.draw_queue.clear();
        let synced = synced?;
        if synced.is_none() && super::render::draw_report().is_some() {
            report.push_str(&self.static_world.lighting_report);
        }
        if let Some(view) = synced {
            const WORLD_VIEW: u32 = 0x7100_0000;
            layers.put(WORLD_VIEW, serde_json::json!({"op":"put","layer":{"id":WORLD_VIEW,
                "order":[-10000,3 * view.order + 1],"rect":view.rect,"paint":{"kind":"world_view"}}}))?;
            if super::render::draw_report().is_some() {
                report.push_str(&format!("WorldView camera={} static_mesh_renderers={} skinned_mesh_renderers={} sky_passes={}\n", view.camera, view.renderers-view.skins, view.skins, view.sky_passes));
                report.push_str(&self.static_world.lighting_report);
                // Distinguish a camera orbit or scripted fade from movement of
                // its rig. Never dispatch callbacks while inspecting the world.
                if let Ok(w) = e.world() {
                    for (class, role) in [(195, "agent"), (208, "obstacle")] {
                        let ids = w.component_ids(class);
                        let live = ids.iter().filter(|&&id| {
                            matches!(w.obj(id).map(|o| &o.kind),
                                Ok(crate::native::world::Kind::Component(c))
                                if c.enabled && w.active_in_hierarchy(c.go)
                                    && w.go(c.go).is_ok_and(|go| go.scene != crate::native::loader::ASSET_SCENE))
                        }).count();
                        report.push_str(&format!("WorldNavigation role={role} active={live} total={}\n", ids.len()));
                    }
                    let mut cursor = w.owner(view.camera).and_then(|go| w.transform_of(go)).ok();
                    for _ in 0..32 {
                        let Some(id) = cursor else { break };
                        let Ok(t) = w.tr(id) else { break };
                        if let (Ok(obj), Ok(matrix)) = (w.obj(t.go), w.world_matrix(id)) {
                            report.push_str(&format!(
                                "CameraRig transform={id} name={:?} position={:?}\n",
                                obj.name, matrix.w_axis.truncate().to_array()
                            ));
                        }
                        cursor = t.parent;
                    }
                }
                if let Some(env) = &self.static_world.environment {
                    report.push_str(&format!("WorldLighting sun={} ambient={}\n", env["sun"], env["ambient"]));
                    report.push_str(&format!("WorldCamera camera={} environment={env}\n", view.camera));
                }
            }
        }
        // VideoPlayer camera planes: a far plane draws after the camera's
        // clear (same order, higher id), a near plane after its world view.
        let cameras = bind::camera::cameras(e)?;
        for (i, plane) in bind::video::camera_planes(e, vm)?.into_iter().enumerate() {
            let Some(order) = cameras.iter().position(|&c| c == plane.camera) else { continue };
            let [x, y, width, height] = bind::camera::view(e, plane.camera)?.pixel;
            if !(width > 0. && height > 0.) {
                continue;
            }
            let Some(asset) = texture_path(e, host, client, plane.texture)? else { continue };
            let rect = bind::video::fit([x, frame.size.y - y - height, width, height], plane.size, plane.aspect);
            let id = 0x7200_0000 + i as u32;
            let order = 3 * order as i32 + i32::from(plane.near);
            let alpha = (plane.alpha * 255.).round() as u8;
            layers.put(id, serde_json::json!({"op":"put","layer":{"id":id,"order":[-10000,order],"rect":rect,"paint":{"kind":"image","asset":asset,"tint":[255,255,255,alpha]}}}))?;
        }
        let ui_frame = e.clock()?.frame;
        for group in frame.groups {
            let mut parts = Vec::with_capacity(group.parts.len());
            'draw: for mut dp in group.parts {
                if let Some(l) = &dp.label {
                    report.push_str(&format!("{:?} {l}\n", group.key));
                }
                if let Some(tex) = dp.texture {
                    let path = upload_path(e, host, client, tex, Some(ui_frame))?;
                    if let Some(program) = &mut dp.part.program {
                        if path.is_none() { continue; }
                        program.images.first_mut().context("canvas program missing its main sampler")?.asset = path;
                    } else {
                        dp.part.texture = path;
                    }
                }
                if !dp.auxiliary.is_empty() {
                    let program = dp.part.program.as_mut().context("missing canvas program")?;
                    anyhow::ensure!(program.images.len() == dp.auxiliary.len() + 1, "canvas sampler count");
                    for (image, id) in program.images[1..].iter_mut().zip(dp.auxiliary) {
                        let Some(path) = upload_path(e, host, client, id, Some(ui_frame))? else {
                            continue 'draw;
                        };
                        image.asset = Some(path);
                    }
                }
                parts.push(dp.part);
            }
            let camera_order = group.camera.and_then(|id| cameras.iter().position(|&c| c == id));
            if super::render::draw_report().is_some() && group.camera.is_some() {
                report.push_str(&format!("Canvas camera={:?} order={camera_order:?} cameras={cameras:?}\n", group.camera));
            }
            layers.canvas(frame.size.to_array(), &parts, camera_order)?;
        }
        if let Some(path) = super::render::draw_report() {
            if let Ok(vfx) = e.vfx.lock() {
                vfx.report(&mut report);
            }
            let _ = std::fs::write(path, &report);
        }
        // Send only puts that differ from what the host already holds; a
        // texture upload may reuse a path, so resend everything after one.
        let epoch = self.engine.gfx()?.upload_epoch;
        let batches = layers.encode(&mut self.sent, epoch != self.sent_epoch)?;
        self.sent_epoch = epoch;
        ui_upload::expire(&mut *e.gfx()?, ui_frame);
        release_uploads(e, host, client)?;
        if e.since(7000, 0) {
            e.clock.lock().map_err(|_| super::host("clock"))?.mark_rendered();
        }
        timer.stage("layers");
        Ok(batches)
    }

    pub fn take_log(&self) -> Vec<String> {
        let lines = self.engine.log.lock().map(|mut l| std::mem::take(&mut *l)).unwrap_or_default();
        for l in &lines {
            log::warn!("unity: {l}");
        }
        lines
    }
}

// Only evaluated for an explicit heap report. Count owned capacities, not
// RSS. Field vectors are separate from the CLR heap and decoded textures.
fn serialized_fields_report(world: &World, out: &mut String) {
    use crate::managed::{Fields, Value as Field};
    use super::world::Kind;
    fn dynamic(v: &Field) -> usize {
        match v {
            Field::Bytes(b) => b.capacity(),
            Field::Floats(b) => b.capacity() * size_of::<f32>(),
            Field::String(s) => s.capacity(),
            Field::Array(a) => a.capacity() * size_of::<Field>() + a.iter().map(dynamic).sum::<usize>(),
            Field::Struct(f) => fields(f),
            _ => 0,
        }
    }
    fn fields(f: &Fields) -> usize {
        f.0.capacity() * size_of::<(String, Field)>()
            + f.0.iter().map(|(name, v)| name.capacity() + dynamic(v)).sum::<usize>()
    }
    let mut total = 0;
    let mut groups = std::collections::BTreeMap::new();
    let mut sources = std::collections::HashSet::new();
    let (mut packed, mut expanded) = (0, 0);
    for obj in world.objects.values() {
        if let Some(source) = &obj.particle_source
            && sources.insert(std::sync::Arc::as_ptr(source))
        {
            let (bytes, cache) = source.resident();
            packed += bytes;
            expanded += cache.map_or(0, fields);
        }
        let f = match &obj.kind {
            Kind::Asset(a) => a.fields.as_ref(),
            Kind::Component(c) => Some(&c.fields),
            _ => None,
        };
        if let Some(f) = f {
            total += f.0.capacity() * size_of::<(String, Field)>();
            for (name, value) in &f.0 {
                let bytes = name.capacity() + dynamic(value);
                total += bytes;
                *groups.entry((obj.class, name.as_str())).or_insert(0usize) += bytes;
            }
        }
    }
    let mut rows: Vec<_> = groups.into_iter().collect();
    rows.sort_by_key(|(_, bytes)| std::cmp::Reverse(*bytes));
    total += packed + expanded;
    out.push_str(&format!("particle_sources={} packed_bytes={packed} expanded_bytes={expanded}\n", sources.len()));
    out.push_str(&format!("serialized_field_bytes={total}\n"));
    for ((class, name), bytes) in rows.into_iter().take(16) {
        out.push_str(&format!("{bytes:>14} class={class} field={name}\n"));
    }
}

#[cfg(feature = "il2cpp-guest")]
pub(crate) mod bridge_time;

/// Opt-in per-frame breakdown. Durations within a scope are exclusive of
/// the preceding stages in that scope. Nested scopes subdivide their parent.
pub(crate) struct FrameProfile(Option<(std::time::Instant, String)>);

impl FrameProfile {
    pub(crate) fn start(frame: impl FnOnce() -> i32, scope: &str) -> Self {
        static ENABLED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        let enabled = *ENABLED.get_or_init(|| std::env::var_os("CRYSIRROR_UNITY_FRAME_TIMING")
            .as_deref() == Some(std::ffi::OsStr::new("1")));
        Self(enabled.then(|| {
            let line = format!("Unity frame_us frame={} scope={scope}", frame());
            (std::time::Instant::now(), line)
        }))
    }

    pub(crate) fn stage(&mut self, key: &str) {
        if let Some((start, line)) = self.0.as_mut() {
            use std::fmt::Write;
            let micros = start.elapsed().as_micros();
            let _ = write!(line, " {key}={micros}");
            *start = std::time::Instant::now();
        }
    }
}

impl Drop for FrameProfile {
    fn drop(&mut self) {
        if let Some((_, line)) = &self.0 {
            eprintln!("{line}");
        }
    }
}

pub(crate) fn tracing_transitions() -> bool {
    static ENABLED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ENABLED.get_or_init(|| std::env::var_os("CRYSIRROR_UNITY_TRANSITION_REPORT").as_deref()
        == Some(std::ffi::OsStr::new("1")))
}

// Trace slow phases even when the tick fails before the periodic heap
// report. No guest strings, save paths or extra collections are involved.
pub(super) fn trace_phase<T>(
    e: &Engine,
    vm: &mut Runtime,
    phase: &'static str,
    run: impl FnOnce(&mut Runtime) -> R<T>,
) -> R<T> {
    if !tracing_transitions() {
        return run(vm);
    }
    let samples = || e.audio().map(|a| a.preload_stats.snapshot()).unwrap_or_default();
    let previous = samples();
    #[cfg(feature = "il2cpp-guest")]
    let timing = bridge_time::Report::begin();
    let live = vm.heap.live_object_count();
    let start = std::time::Instant::now();
    let result = run(vm);
    let elapsed = start.elapsed();
    let after = vm.heap.live_object_count();
    if result.is_err() || elapsed.as_millis() >= 50 || after.abs_diff(live) >= 4096 {
        let frame = e.clock.try_lock().ok().map(|c| c.frame);
        #[cfg(feature = "il2cpp-guest")]
        if let Some(timing) = timing { timing.report(frame, phase); }
        let objects = e.world.try_lock().ok().map(|w| w.objects.len());
        let textures = e.gfx.try_lock().ok().map(|g| g.textures.len());
        let current = samples();
        if current[0] > previous[0] {
            let diff: [u64; 5] = std::array::from_fn(|k| current[k].saturating_sub(previous[k]));
            eprintln!("Unity audio frame={frame:?} phase={phase} sync_clips={} wait_us={} worker_us={} multi_asset={} single_asset={}",
                diff[0], diff[1], diff[2], diff[3], diff[4]);
        }
        eprintln!("Unity transition frame={frame:?} phase={phase} elapsed_ms={} live_before={live} live_after={after} young={} minor_gc={} objects={objects:?} textures={textures:?} failed={}",
            elapsed.as_millis(), vm.heap.young_object_count(), vm.heap.minor_collections(), result.is_err());
    }
    result
}

/// Memory diagnostic: live managed objects by representation and type.
fn heap_report(vm: &Runtime, e: &Engine, models: &super::render::static_world::Presentation, path: &std::path::Path) -> R<()> {
    let rows = vm.heap.census();
    let total: usize = rows.iter().map(|r| r.3).sum();
    let mut out = format!("live {} objects, {} payload bytes, Value {} bytes\n", rows.iter().map(|r| r.2).sum::<usize>(), total, std::mem::size_of::<Value>());
    for (kind, ty, n, bytes) in rows.iter().take(60) {
        let name = vm.type_name(ty).unwrap_or_else(|_| format!("{ty:?}"));
        out += &format!("{bytes:>14} {n:>9} {kind} {name}\n");
    }
    let frame = e.clock()?.frame;
    let (serialized_files, serialized_bundles, schema_bytes, reused_nodes) = e.files()?.serialized_schema_report();
    out += &format!("type_tree_bytes={schema_bytes} files={serialized_files} bundles={serialized_bundles} shared_nodes={reused_nodes}\n");
    out.push_str(&e.audio()?.residency_report());
    let world = e.world()?;
    let active = world.scene(world.active_scene).map(|s| s.name.as_str());
    let loaded: Vec<_> = world.scenes.iter().filter(|s| s.loaded).map(|s| s.name.as_str()).collect();
    let gfx = e.gfx()?;
    let mut unique = std::collections::HashSet::new();
    let rgba_bytes: usize = gfx.textures.values().chain(gfx.texture_edits.values())
        .chain(gfx.mip_chains.values().flat_map(|c| c.base.iter().chain(c.published.values()).chain(c.pending.values())))
        .filter(|p| unique.insert(std::sync::Arc::as_ptr(&p.rgba)))
        .map(|p| p.rgba.len()).sum();
    // Count host-held canvas pixels too, once, even when a texture is also
    // used by a native reader or several IDs share the same backing.
    let ui_only_bytes: usize = gfx.ui_uploads.values()
        .filter_map(|lease| lease.rgba.upgrade())
        .filter(|p| unique.insert(Arc::as_ptr(p)))
        .map(|p| p.len()).sum();
    let rgba_bytes = rgba_bytes + ui_only_bytes;
    out += &format!("ui_uploads={} ui_only_bytes={ui_only_bytes}\n", gfx.ui_uploads.len());
    let mut allocations = std::collections::HashMap::new();
    let mut bases = std::collections::HashSet::new();
    let mut large_images = Vec::new();
    for (&id, p) in &gfx.textures {
        if p.rgba.len() >= 1 << 20 {
            let mut imported = false;
            let mut format = None;
            let class = world.objects.get(&id).map(|obj| {
                if let super::world::Kind::Asset(asset) = &obj.kind {
                    imported = asset.source.is_some();
                    format = asset.fields.as_ref().and_then(|f| f.int("m_TextureFormat"));
                }
                obj.class
            });
            let writes = gfx.texture_updates.get(&id).copied().unwrap_or_default();
            let refs = std::sync::Arc::strong_count(&p.rgba);
            large_images.push((id, format!("texture_storage id={id} class={class:?} format={format:?} imported={imported} writes={writes} refs={refs} revision={} bytes={}\n", p.revision, p.rgba.len())));
        }
        if bases.insert(std::sync::Arc::as_ptr(&p.rgba)) {
            let class = world.objects.get(&id).map(|obj| obj.class);
            *allocations.entry((class, p.width, p.height)).or_insert(0usize) += p.rgba.len();
        }
    }
    let mut allocations: Vec<_> = allocations.into_iter().collect();
    allocations.sort_unstable_by_key(|&(_, bytes)| std::cmp::Reverse(bytes));
    for ((class, width, height), bytes) in allocations.into_iter().take(12) {
        out += &format!("texture_base class={class:?} {width}x{height} bytes={bytes}\n");
    }
    large_images.sort_unstable_by_key(|&(id, _)| id);
    for (_, row) in large_images { out.push_str(&row); }
    serialized_fields_report(&world, &mut out);
    let raw_texture_bytes: usize = gfx.mip_chains.values().map(|c| c.raw_capacity()).sum();
    out += &format!("frame={frame} active={active:?} loaded={loaded:?} objects={} textures={} rgba_bytes={rgba_bytes} raw_texture_bytes={raw_texture_bytes} model_png_bytes={}\n",
        world.objects.len(), unique.len(), models.encoded_bytes());
    let _ = std::fs::write(path, out);
    Ok(())
}

/// Preserve the legacy call list and optionally identify each declaration by
/// module and MethodDef token. A matching registration is only a candidate:
/// same-arity overloads, placeholders and partial handlers need behavior tests.
fn icall_report(vm: &Runtime, engine: &Engine, missing: Option<&std::path::Path>, matrix: Option<&std::path::Path>) -> Result<()> {
    use std::fmt::Write as _;
    let mut lines = std::collections::BTreeSet::new();
    let mut rows = String::from("module\tmvid\ttoken\tbinding\n");
    for (_, asm) in vm.assemblies().filter(|(_, a)| a.name.starts_with("UnityEngine")) {
        let mut mvid = String::new();
        if matrix.is_some() {
            let mut bytes = asm.module_version_id;
            bytes[..4].reverse();
            bytes[4..6].reverse();
            bytes[6..8].reverse();
            for (i, byte) in bytes.into_iter().enumerate() {
                if matches!(i, 4 | 6 | 8 | 10) { mvid.push('-'); }
                write!(mvid, "{byte:02x}")?;
            }
        }
        for (index, ty) in asm.types.iter().enumerate() {
            let type_name = asm.type_name(0x0200_0001 + index as u32)?;
            let owner = type_name.replace('/', "+");
            for &token in &ty.methods {
                let method = asm.method(token)?;
                if method.body.is_some() || method.flags & 0x0400 != 0 ||
                    method.impl_flags & 3 == 3 || method.impl_flags & 0x1000 == 0 {
                    continue;
                }
                let arity = method.signature.params.len();
                let found = vm.has_any_binding(&owner, &method.name, arity, !method.signature.has_this)
                    || bind::generated_wrappers::covered(engine, vm, asm, &ty.methods, &owner, method);
                let unavailable = bind::player_stubs::known_native_unavailable(
                    engine, &asm.module_name, asm.module_version_id, token,
                );
                if !found && !unavailable && missing.is_some() {
                    lines.insert(format!("{type_name}::{}/{arity}", method.name));
                }
                if matrix.is_some() {
                    let status = if unavailable {
                        "native-unavailable"
                    } else if found {
                        "candidate"
                    } else {
                        "unbound"
                    };
                    writeln!(rows, "{}\t{mvid}\t{token:08X}\t{status}", asm.module_name)?;
                }
            }
        }
    }
    if let Some(path) = missing {
        std::fs::write(path, lines.into_iter().collect::<Vec<_>>().join("\n"))?;
    }
    if let Some(path) = matrix {
        std::fs::write(path, rows)?;
    }
    Ok(())
}

fn release_uploads(
    e: &Engine,
    host: &mut dyn crysirror_core::service::HostServices,
    client: crysirror_core::state::ClientId,
) -> Result<()> {
    let mut retire = std::mem::take(&mut e.gfx()?.retired_uploads).into_iter();
    while let Some(path) = retire.next() {
        if let Err(error) = host.release_image_resource(client, &path) {
            e.gfx()?.retired_uploads.extend(std::iter::once(path).chain(retire));
            return Err(error.into());
        }
    }
    Ok(())
}

/// The uploaded image path of texture `id`, uploading its current pixels
/// when they changed (retired paths are released with the next layers).
pub(crate) fn texture_path(e: &Engine, host: &mut dyn crysirror_core::service::HostServices, client: crysirror_core::state::ClientId, id: i32) -> Result<Option<String>> {
    upload_path(e, host, client, id, None)
}

fn upload_path(
    e: &Engine,
    host: &mut dyn crysirror_core::service::HostServices,
    client: crysirror_core::state::ClientId,
    id: i32,
    ui_frame: Option<i32>,
) -> Result<Option<String>> {
    {
        let gfx = e.gfx()?;
        if let (Some(pixels), Some((rev, path))) = (gfx.textures.get(&id), gfx.uploads.get(&id))
            && pixels.revision == *rev && !gfx.ui_uploads.contains_key(&id)
        {
            return Ok(Some(path.clone()));
        }
    }
    let copy = std::env::var_os("CRYSIRROR_UNITY_COPY_UPLOAD_RGBA").is_some();
    let temporary = match ui_frame.filter(|_| !copy) {
        Some(frame) => match ui_upload::lookup(e, id, frame)? {
            ui_upload::Lookup::Hit(path) => return Ok(Some(path)),
            ui_upload::Lookup::Decode(rev) => Some((frame, rev)),
            ui_upload::Lookup::Ordinary => None,
        },
        None => None,
    };
    // A zero-size texture has no image to draw.
    let pixels = if temporary.is_some() {
        bind::material::model_pixels(e, id)?
    } else {
        bind::material::pixels(e, id)?
    };
    let Some(mut pixels) = pixels.filter(|p| p.width > 0 && p.height > 0) else { return Ok(None) };
    if temporary.is_some() {
        e.gfx()?.share_image(&mut pixels);
    }
    let slot = 0x5500_0000u32 ^ (id as u32 & 0x00ff_ffff);
    let path = if copy {
        host.upload_rgba(client, slot, pixels.width, pixels.height, &pixels.rgba)
    } else {
        host.upload_rgba_lease(client, slot, pixels.width, pixels.height, pixels.rgba.clone())
    }?.relative().to_owned();
    let resource = if temporary.is_some() {
        // This query is optional. If the host does not expose its lease,
        // use the regular persistent upload instead of losing the path.
        host.published_image_resource(client, &path).ok().flatten()
            .map(|r| Arc::downgrade(&r.rgba()))
    } else { None };
    let mut g = e.gfx()?;
    g.ui_uploads.remove(&id);
    if let Some((frame, object_revision)) = temporary {
        if let Some(rgba) = resource {
            g.ui_uploads.insert(id, ui_upload::Lease { frame, object_revision, rgba });
        } else {
            // Hosts providing only the copying API retain the ordinary cache.
            pixels.revision = g.revision();
            g.textures.insert(id, pixels.clone());
        }
    }
    g.upload_epoch += 1;
    if let Some((_, old)) = g.uploads.insert(id, (pixels.revision, path.clone()))
        && old != path
    {
        g.retired_uploads.insert(old);
    }
    g.retired_uploads.remove(&path);
    Ok(Some(path))
}

#[cfg(test)]
mod mono_inventory;

/// Inspect framework declarations without loading a scene, application DLL,
/// streaming asset, startup hook, storage root or desktop player.
#[cfg(test)]
#[test]
#[ignore = "Requires UNITY_MODULES_2017/2018/2019 and an empty UNITY_MATRIX_DIR"]
fn framework_icall_inventory() -> Result<()> {
    use std::{env, fs, path::PathBuf};
    let output = PathBuf::from(env::var_os("UNITY_MATRIX_DIR").context("UNITY_MATRIX_DIR")?);
    fs::create_dir_all(&output)?;
    for (version, total) in [("2017.4.24f1", 6118), ("2018.2.21f1", 6449), ("2019.4.9f1", 7679)] {
        let key = format!("UNITY_MODULES_{}", &version[..4]);
        let dir = PathBuf::from(env::var_os(&key).context(key)?);
        let mut files = vec![];
        for entry in fs::read_dir(dir)? {
            let entry = entry?;
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if name.starts_with("UnityEngine.") && name.ends_with("Module.dll")
                && entry.file_type()?.is_file() {
                files.push(entry.path());
            }
        }
        files.sort();
        let mut vm = Runtime::with_game_config(Default::default());
        for file in files {
            vm.load_assembly(&fs::read(&file)?).with_context(|| file.display().to_string())?;
        }
        let e = empty_engine(version, [640, 480]);
        // These four services are installed before Session::start in the
        // player. Use the empty world's storage and scene table here too.
        crate::player_prefs::install(&mut vm, e.storage.clone(), "Harness", "Inventory")?;
        crate::player_paths::install(&mut vm, "Harness_Data", e.storage.clone());
        crate::burst::install(&mut vm);
        crate::scene_utility::install(&mut vm, e.build_scenes.clone());
        bind::install(&mut vm, &e);
        let matrix = output.join(format!("{version}.tsv"));
        let missing = output.join(format!("{version}.missing"));
        anyhow::ensure!(!matrix.exists() && !missing.exists(), "use a fresh matrix directory");
        icall_report(&vm, &e, Some(&missing), Some(&matrix))?;
        let data = fs::read_to_string(matrix)?;
        let count = data.lines().skip(1).count();
        let unresolved = data.lines().filter(|l| l.ends_with("\tunbound")).count();
        eprintln!("{version} declarations {count}, unbound {unresolved}");
        assert_eq!(count, total, "different framework inventory");
        let remaining = fs::read_to_string(missing)?;
        for owner in ["UnityEngine.GUIElement", "UnityEngine.GUILayer", "UnityEngine.GUIText",
                      "UnityEngine.GUITexture", "UnityEngine.VFX.VFXEventAttribute",
                      "UnityEngine.VFX.VisualEffectAsset"] {
            assert!(!remaining.contains(&format!("{owner}::")), "{version} missing {owner}");
        }
    }
    Ok(())
}
