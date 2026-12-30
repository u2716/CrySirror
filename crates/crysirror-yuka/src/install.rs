// SPDX-License-Identifier: MPL-2.0
//! Optional read-only corpus test. Never materializes a full YKC or writes game assets.
use anyhow::{Context, Result, ensure};
use crysirror_core::{service::AssetReader, state::ClientId};
use crysirror_resource::{DecodeContext, io::read_all};
use std::{
    fs::File,
    io::{Read, Seek, SeekFrom},
    sync::{Arc, Mutex},
};
struct Volume(Mutex<File>, u64);
impl AssetReader for Volume {
    fn len(&self) -> crysirror_core::Result<u64> {
        Ok(self.1)
    }
    fn read_at(&self, offset: u64, out: &mut [u8]) -> crysirror_core::Result<usize> {
        let mut f = self.0.lock().unwrap();
        f.seek(SeekFrom::Start(offset))
            .and_then(|_| f.read(out))
            .map_err(|e| crysirror_core::Error::Io(e.to_string()))
    }
}
#[test]
#[ignore = "requires YUKA_GAME directory"]
fn read_yuka_install() -> Result<()> {
    let root = std::env::var_os("YUKA_GAME").context("set YUKA_GAME")?;
    let mut registry = crysirror_image::DecoderRegistry::default();
    crysirror_formats_arc::register_images(&mut registry)?;
    let format = crysirror_formats_arc::legacy_archive("yuka-script/ykc").unwrap();
    let cx = DecodeContext::new(ClientId(1));
    let mut counts = std::collections::BTreeMap::new();
    let mut signatures = std::collections::BTreeSet::new();
    for f in std::fs::read_dir(root)? {
        let path = f?.path();
        if !path
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("ykc"))
        {
            continue;
        }
        let file = File::open(&path)?;
        let size = file.metadata()?.len();
        let archive = format.open(Arc::new(Volume(Mutex::new(file), size)), &cx)?;
        for item in archive.entries() {
            let asset = archive.open(item.id, &cx)?;
            let ext = item.path.rsplit('.').next().unwrap().to_ascii_lowercase();
            let check = || -> Result<()> {
                match ext.as_str() {
                    "png" | "bmp" | "ykg" => {
                        let bytes = read_all(asset.as_ref(), 64 << 20)?;
                        registry
                            .decode_with(&item.path, &bytes, None, None, None)?
                            .validate()?;
                    }
                    "ogg" | "wav" => {
                        let mut stream = crysirror_audio::decoder::open_asset(asset, Some(&ext))?;
                        let mut samples = [[0.; 2]; 256];
                        let n = stream.read(&mut samples)?;
                        ensure!(
                            n > 0 && samples[..n].iter().flatten().all(|x| x.is_finite()),
                            "empty or invalid audio"
                        );
                    }
                    "yks" => {
                        let s = crate::script::Script::parse(&read_all(asset.as_ref(), 32 << 20)?)?;
                        let mut pc = 0;
                        while pc < s.code.len() {
                            if let crate::script::Token::Function(name) = s.token(pc)? {
                                let count = s.code[pc + 1] as usize;
                                signatures.insert((name.clone(), count));
                                pc += count + 2;
                            } else {
                                pc += 1;
                            }
                        }
                    }
                    _ => {
                        let _ = read_all(asset.as_ref(), 64 << 20)?;
                    }
                }
                Ok(())
            };
            check().with_context(|| format!("{}: {}", path.display(), item.path))?;
            *counts.entry(ext).or_insert(0usize) += 1;
        }
        eprintln!("{}: {} entries", path.display(), archive.entries().len());
    }
    ensure!(counts.contains_key("yks"), "no Yuka scripts");
    eprintln!(
        "Yuka assets {counts:?}, {} distinct call shapes",
        signatures.len()
    );
    Ok(())
}

// Deterministic controller exercise with a private memory save mount. The
// desktop test is responsible for checking actual host publication.
use crate::{vm::Player, wait::Wait};
use crysirror_core::{
    Error, Result as Outcome,
    image_processing::{ImageJob, ImageProcess, ImageProcessState, ImageResource},
    path::{Mount, VfsPath},
    service::{
        AudioPreparation, AudioPreparePhase, AudioRequest, CivilTime, CivilTimeQuery,
        CivilTimeState, ClientStorage, EngineQuery, FileSystem, HostServices, InputFrame, MediaInfo,
        MediaPhase, MediaRequest, MediaSourceOptions, buttons,
    },
    state::Command,
};
#[derive(Default)]
pub(crate) struct Files {
    assets: std::collections::BTreeMap<String, Arc<dyn AssetReader>>,
    saves: Mutex<std::collections::BTreeMap<VfsPath, Vec<u8>>>,
}
impl ClientStorage for Files {
    fn open_asset(&self, p: &VfsPath) -> Outcome<Arc<dyn AssetReader>> {
        self.assets
            .get(&p.relative().to_ascii_lowercase())
            .cloned()
            .ok_or(Error::NotFound)
    }
    fn read(&self, p: &VfsPath) -> Outcome<Vec<u8>> {
        self.saves
            .lock()
            .unwrap()
            .get(p)
            .cloned()
            .ok_or(Error::NotFound)
    }
    fn write_atomic(&self, p: &VfsPath, data: &[u8]) -> Outcome<()> {
        assert_eq!(p.mount(), Mount::Save);
        self.saves.lock().unwrap().insert(p.clone(), data.to_vec());
        Ok(())
    }
    fn remove(&self, p: &VfsPath) -> Outcome<()> {
        assert_eq!(p.mount(), Mount::Save);
        self.saves
            .lock()
            .unwrap()
            .remove(p)
            .ok_or(Error::NotFound)?;
        Ok(())
    }
    fn list(&self, mount: Mount, _: &str) -> Outcome<Vec<String>> {
        assert_eq!(mount, Mount::Save);
        let saves = self.saves.lock().unwrap();
        Ok(saves.keys().map(|path| path.relative().to_owned()).collect())
    }
}
pub(crate) struct Driver {
    files: Arc<Files>,
    pub clock: u64,
    /// When each sound ends.
    channels: std::collections::BTreeMap<u32, u64>,
    images: crysirror_image::DecoderRegistry,
    /// Layer operations by the time they were sent.
    pub sent: Vec<(u64, serde_json::Value)>,
}
#[derive(Debug)]
struct Bytes(Vec<u8>);
impl AssetReader for Bytes {
    fn len(&self) -> crysirror_core::Result<u64> {
        Ok(self.0.len() as u64)
    }
    fn read_at(&self, offset: u64, out: &mut [u8]) -> crysirror_core::Result<usize> {
        let rest = self.0.get(offset as usize..).unwrap_or(&[]);
        let count = rest.len().min(out.len());
        out[..count].copy_from_slice(&rest[..count]);
        Ok(count)
    }
}
impl Files {
    /// A game made of a few scripts.
    pub fn memory(files: Vec<(String, Vec<u8>)>) -> Self {
        let assets = files
            .into_iter()
            .map(|(name, bytes)| (name, Arc::new(Bytes(bytes)) as Arc<dyn AssetReader>));
        Self {
            assets: assets.collect(),
            ..Self::default()
        }
    }
}
impl Driver {
    pub fn new(files: Files) -> Self {
        Self {
            files: Arc::new(files),
            clock: 1000,
            channels: Default::default(),
            images: Default::default(),
            sent: vec![],
        }
    }
}
/// A picture of nothing.
#[derive(Clone, Debug)]
struct Blank(ClientId, [u32; 2]);
impl ImageResource for Blank {
    fn client(&self) -> ClientId {
        self.0
    }
    fn size(&self) -> [u32; 2] {
        self.1
    }
    fn rgba(&self) -> Arc<[u8]> {
        vec![0; self.1[0] as usize * self.1[1] as usize * 4].into()
    }
    fn opaque(&self) -> bool {
        false
    }
}
impl ImageProcess for Blank {
    fn poll(&mut self) -> Outcome<ImageProcessState> {
        Ok(ImageProcessState::Ready(Arc::new(self.clone())))
    }
}
/// Civil time stands still at the epoch.
struct Epoch(ClientId);
impl CivilTimeQuery for Epoch {
    fn client(&self) -> ClientId {
        self.0
    }
    fn poll(&mut self) -> Outcome<CivilTimeState> {
        Ok(CivilTime::from_unix_ms(self.0, 0, 0)
            .map_or(CivilTimeState::Pending, CivilTimeState::Ready))
    }
}
impl FileSystem for Driver {
    fn read(&mut self, _: ClientId, p: &VfsPath) -> Outcome<Vec<u8>> {
        self.files.read(p)
    }
    fn write_atomic(&mut self, _: ClientId, p: &VfsPath, data: &[u8]) -> Outcome<()> {
        self.files.write_atomic(p, data)
    }
}
impl HostServices for Driver {
    fn now_ms(&self) -> u64 {
        self.clock
    }
    fn submit(&mut self, _: ClientId, _: &[Command]) -> Outcome<()> {
        unreachable!()
    }
    fn storage(&mut self, _: ClientId) -> Outcome<Arc<dyn ClientStorage>> {
        Ok(self.files.clone())
    }
    fn image_size(&mut self, _: ClientId, name: &str) -> Outcome<[u32; 2]> {
        let r = self.files.open_asset(&VfsPath::new(Mount::Asset, name)?)?;
        let b = read_all(r.as_ref(), 64 << 20).unwrap();
        let image = self.images.decode_with(name, &b, None, None, None).unwrap();
        Ok([image.width, image.height])
    }
    fn submit_engine(&mut self, _: ClientId, _: u32, data: &[u8]) -> Outcome<()> {
        let _: crysirror_scene::ServiceBatch = serde_json::from_slice(data).unwrap();
        let batch: serde_json::Value = serde_json::from_slice(data).unwrap();
        // The latest are enough, and a whole game sends very many.
        if self.sent.len() >= 64 {
            self.sent.remove(0);
        }
        self.sent.push((self.clock, batch));
        Ok(())
    }
    fn begin_audio(&mut self, _: ClientId, r: AudioRequest) -> Outcome<u64> {
        let AudioRequest::PlayAsset {
            source, channel, ..
        } = r
        else {
            unreachable!()
        };
        self.files.open_asset(&source.path)?;
        self.channels.insert(channel, self.clock + 3000);
        Ok(u64::from(channel))
    }
    fn audio_preparation(&mut self, _: ClientId, id: u64) -> Outcome<AudioPreparation> {
        Ok(AudioPreparation {
            channel: id as u32,
            phase: AudioPreparePhase::Ready,
            error: None,
        })
    }
    fn release_audio(&mut self, _: ClientId, _: u64) -> Outcome<()> {
        Ok(())
    }
    fn submit_audio(&mut self, _: ClientId, r: AudioRequest) -> Outcome<()> {
        if let AudioRequest::Stop { channel, .. } = r {
            self.channels.remove(&channel);
        }
        Ok(())
    }
    fn begin_civil_time(&mut self, client: ClientId) -> Outcome<Box<dyn CivilTimeQuery>> {
        Ok(Box::new(Epoch(client)))
    }
    fn query_engine(&mut self, _: ClientId, query: EngineQuery) -> Outcome<Vec<u8>> {
        Ok(match query {
            EngineQuery::LayerTransition => b"null".to_vec(),
            // Every question is answered with the first button.
            EngineQuery::DialogEvents => {
                br#"[{"kind": "dialog_result", "widget": {"id": 1}, "value": 1.0}]"#.to_vec()
            }
            EngineQuery::ContextMenuOpen(_) => b"false".to_vec(),
            _ => b"[]".to_vec(),
        })
    }
    fn upload_rgba(
        &mut self,
        _: ClientId,
        id: u32,
        width: u32,
        height: u32,
        rgba: &[u8],
    ) -> Outcome<VfsPath> {
        assert_eq!(rgba.len() as u64, u64::from(width) * u64::from(height) * 4);
        VfsPath::new(Mount::Asset, &format!("upload/{id}"))
    }
    fn media_reader(
        &mut self,
        _: ClientId,
        id: u32,
        _: Arc<dyn AssetReader>,
        _: MediaSourceOptions,
    ) -> Outcome<VfsPath> {
        assert!(id < 1024);
        VfsPath::new(Mount::Asset, &format!("media/{id}"))
    }
    fn media_request(&mut self, _: ClientId, request: MediaRequest) -> Outcome<VfsPath> {
        VfsPath::new(Mount::Asset, &format!("media/{}", request.id()))
    }
    /// Every movie is over at once.
    fn media_info(&self, _: ClientId, _: u32) -> Outcome<MediaInfo> {
        Ok(MediaInfo {
            phase: MediaPhase::Ended,
            position_ms: 0,
            published_frames: 0,
            paused: false,
            frame_ms: 0,
            size: None,
            duration_ms: None,
        })
    }
    fn begin_detached_layers_image(
        &mut self,
        client: ClientId,
        size: [u32; 2],
        _: [i32; 2],
        commands: &[u8],
    ) -> Outcome<ImageJob> {
        let commands: serde_json::Value = serde_json::from_slice(commands).unwrap();
        assert!(commands.is_array());
        Ok(Box::new(Blank(client, size)))
    }
    fn audio_playing(&self, _: ClientId, ch: u32) -> Outcome<bool> {
        Ok(self.channels.get(&ch).is_some_and(|end| self.clock < *end))
    }
}
/// Collects what the adapter warns about, each once.
struct Warnings(Mutex<std::collections::BTreeSet<String>>);
static WARNINGS: Warnings = Warnings(Mutex::new(std::collections::BTreeSet::new()));
impl log::Log for Warnings {
    fn enabled(&self, metadata: &log::Metadata) -> bool {
        metadata.level() <= log::Level::Warn
    }
    fn log(&self, record: &log::Record) {
        if self.enabled(record.metadata()) {
            self.0.lock().unwrap().insert(record.args().to_string());
        }
    }
    fn flush(&self) {}
}

type Assets = std::collections::BTreeMap<String, Arc<dyn AssetReader>>;
type Counts = std::collections::BTreeMap<(String, usize), usize>;

/// Plays one script and all it leads to, taking the least used entry of every
/// selection, until `ticks` run out or the game ends.
fn play(
    player: &mut Player,
    host: &mut Driver,
    entry: &str,
    ticks: usize,
    taken: &mut Counts,
) -> Result<()> {
    player.halted = false;
    player.restart(host, Some(entry))?;
    let mut idle = 0;
    for tick in 0..ticks {
        let mut input = InputFrame {
            pointer_x: -1,
            pointer_y: -1,
            ..InputFrame::default()
        };
        match player.waits.last() {
            Some(Wait::Select(select)) => {
                let name = player.frames.last().map_or("", |frame| &frame.name);
                let choice = select
                    .entries()
                    .map(|(target, at)| {
                        let count = taken.get(&(name.to_owned(), target)).copied();
                        (count.unwrap_or(0), target, at)
                    })
                    .min();
                if let Some((_, target, at)) = choice {
                    *taken.entry((name.to_owned(), target)).or_default() += 1;
                    [input.pointer_x, input.pointer_y] = at;
                    input.buttons_pressed = buttons::MOUSE_LEFT;
                } else if tick % 3 == 0 {
                    input.buttons_pressed = buttons::MOUSE_RIGHT;
                }
            }
            Some(Wait::Key(_) | Wait::Timer(..)) if tick % 2 == 0 => input.buttons_pressed = buttons::MOUSE_LEFT,
            _ => {}
        }
        input.buttons_down = input.buttons_pressed;
        let steps = player.steps;
        player.tick(host, input, 4096)?;
        if player.halted {
            return Ok(());
        }
        if crate::VmAdapter::preparation_pending(player) {
            std::thread::sleep(std::time::Duration::from_micros(100));
        } else {
            host.clock += 200;
        }
        // Alone, some selections have nothing left to offer.
        if idle > 100 && matches!(player.waits.last(), Some(Wait::Select(_))) {
            return Ok(());
        }
        idle = if steps == player.steps { idle + 1 } else { 0 };
        ensure!(
            idle < 3000,
            "nothing happens: {}",
            String::from_utf8_lossy(&player.diagnostics())
        );
    }
    Ok(())
}

#[test]
#[ignore = "requires YUKA_GAME directory"]
fn walk_yuka_install() -> Result<()> {
    let root = std::env::var_os("YUKA_GAME").context("YUKA_GAME")?;
    let ticks = std::env::var("YUKA_TICKS").map_or(Ok(6000), |ticks| ticks.parse())?;
    log::set_logger(&WARNINGS).ok();
    log::set_max_level(log::LevelFilter::Warn);
    let format = crysirror_formats_arc::legacy_archive("yuka-script/ykc").unwrap();
    let cx = DecodeContext::new(ClientId(1));
    let mut assets = Assets::new();
    for item in std::fs::read_dir(root)? {
        let path = item?.path();
        if !path
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("ykc"))
        {
            continue;
        }
        let file = File::open(path)?;
        let size = file.metadata()?.len();
        let archive = format.open(Arc::new(Volume(Mutex::new(file), size)), &cx)?;
        for entry in archive.entries() {
            let name = entry.path.to_ascii_lowercase();
            assets.insert(name, archive.open(entry.id, &cx)?);
        }
    }
    let scripts: Vec<String> = assets
        .keys()
        .filter(|name| name.ends_with(".yks"))
        .cloned()
        .collect();
    let workers = 8;
    let results = std::thread::scope(|scope| {
        let workers: Vec<_> = (0..workers)
            .map(|worker| {
                let (assets, scripts) = (&assets, &scripts);
                scope.spawn(move || -> Result<_> {
                    let mut host = Driver::new(Files {
                        assets: assets.clone(),
                        ..Files::default()
                    });
                    let config = crate::Config {
                        roots: vec![String::new()],
                        entry: "start.yks".into(),
                        canvas: [800, 600],
                    };
                    let mut player = Player::new(ClientId(1), config)?;
                    while !matches!(player.waits.last(), Some(Wait::Select(_))) {
                        player.tick(&mut host, InputFrame::default(), 4096)?;
                        host.clock += 200;
                        std::thread::sleep(std::time::Duration::from_micros(100));
                    }
                    let mut taken = Counts::new();
                    let mut errors = vec![];
                    for name in scripts.iter().skip(worker).step_by(workers) {
                        if let Err(error) = play(&mut player, &mut host, name, ticks, &mut taken) {
                            let place = player.frames.last();
                            errors.push(format!(
                                "{name}: {}:{}: {error:#}",
                                place.map_or("", |frame| &frame.name),
                                place.map_or(0, |frame| frame.pc),
                            ));
                        }
                    }
                    Ok((player.read, errors))
                })
            })
            .collect();
        workers
            .into_iter()
            .map(|worker| worker.join().unwrap())
            .collect::<Result<Vec<_>>>()
    })?;
    // Which calls ran, by operation: [reached, all].
    let mut calls = std::collections::BTreeMap::<String, [usize; 2]>::new();
    for name in &scripts {
        let bytes = read_all(assets[name].as_ref(), 32 << 20)?;
        let script = crate::script::Script::parse(&bytes)?;
        let mut pc = 0;
        while pc < script.code.len() {
            let crate::script::Token::Function(op) = script.token(pc)? else {
                pc += 1;
                continue;
            };
            let ran = results.iter().any(|(read, _)| {
                read.get(name)
                    .and_then(|bits| bits.get(pc / 64))
                    .is_some_and(|bits| bits >> (pc % 64) & 1 != 0)
            });
            let count = calls.entry(op.clone()).or_default();
            count[0] += usize::from(ran);
            count[1] += 1;
            pc += script.code[pc + 1] as usize + 2;
        }
    }
    for (op, [ran, all]) in &calls {
        eprintln!("{op}: {ran}/{all}");
    }
    let total = calls
        .values()
        .fold([0, 0], |sum, count| [sum[0] + count[0], sum[1] + count[1]]);
    eprintln!("{} scripts, calls run {total:?}", scripts.len());
    for warning in WARNINGS.0.lock().unwrap().iter() {
        eprintln!("warning: {warning}");
    }
    let errors: Vec<_> = results.into_iter().flat_map(|(_, errors)| errors).collect();
    for error in &errors {
        eprintln!("error: {error}");
    }
    ensure!(errors.is_empty(), "{} scripts failed", errors.len());
    Ok(())
}
