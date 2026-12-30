// SPDX-License-Identifier: MPL-2.0
use super::*;
use crysirror_core::{
    Result as HostResult,
    service::{
        AudioPlaybackInfo, AudioRequest, ClientStorage, FileSystem, MediaInfo, MediaPhase,
        MediaRequest,
    },
};

// A single-frame MV93 Score with a PCM cue and a linked movie or video.
// All levels deliberately reuse the same channel numbers.
fn reel(name: &str, video: bool) -> Vec<u8> {
    let mut cfg = vec![0; 80];
    for (at, v) in [(8, 120), (10, 160), (12, 1), (14, 2), (36, 0x45d), (54, 24)] {
        u16_at(&mut cfg, at, v);
    }
    let mut score = vec![0; 50];
    u32_at(&mut score, 0, 50);
    u32_at(&mut score, 4, 20);
    for (at, v) in [
        (12, 4),
        (14, 20),
        (16, 50),
        (18, 256),
        (20, 30),
        (22, 2),
        (24, 6),
        (26, 1),
        (28, 18),
        (30, 40),
        (32, 16),
        (38, 2),
        (40, 28),
        (42, 32),
        (44, 64),
        (46, 96),
    ] {
        u16_at(&mut score, at, v);
    }
    if !video {
        // Movie locations are registration points, digital video uses top left.
        u16_at(&mut score, 40, 60);
        u16_at(&mut score, 42, 80);
    }
    let mut snd = vec![0; 36];
    for (at, v) in [(0, 2), (4, 1), (6, 0x8051), (22, 8000)] {
        u16_at(&mut snd, at, v);
    }
    u32_at(&mut snd, 10, 14);
    u32_at(&mut snd, 18, 800);
    snd.extend([128; 800]);
    let mut info = vec![0; 42];
    u32_at(&mut info, 0, 20);
    u16_at(&mut info, 20, 4);
    u32_at(&mut info, 38, name.len() + 1);
    info.push(name.len() as u8);
    info.extend(name.as_bytes());
    let mut link = vec![0, 2, 0, 0, 0, 0, if video { 10 } else { 9 }, 0];
    u32_at(&mut link, 2, info.len());
    link.extend(info);
    let mut key = vec![0; 24];
    for (at, v) in [(0, 12), (2, 12), (6, 1), (10, 1), (14, 5), (18, 3)] {
        u16_at(&mut key, at, v);
    }
    key[20..].copy_from_slice(b"snd ");
    let chunks = [
        (b"VWCF", cfg),
        (b"VWSC", score),
        (b"CAS*", vec![0, 0, 0, 3, 0, 0, 0, 4]),
        (b"CASt", vec![0, 2, 0, 0, 0, 0, 6, 0]),
        (b"CASt", link),
        (b"snd ", snd),
        (b"KEY*", key),
    ];
    let mut data = vec![0; 76 + chunks.len() * 20];
    data[..4].copy_from_slice(b"RIFX");
    data[8..16].copy_from_slice(b"MV93imap");
    data[44..48].copy_from_slice(b"mmap");
    for (at, v) in [
        (16, 24),
        (24, 44),
        (48, 24 + 20 * chunks.len()),
        (56, chunks.len()),
        (60, chunks.len()),
    ] {
        u32_at(&mut data, at, v);
    }
    u16_at(&mut data, 52, 24);
    u16_at(&mut data, 54, 20);
    for (i, (tag, bytes)) in chunks.into_iter().enumerate() {
        let off = 76 + 20 * i;
        let start = data.len();
        data[off..off + 4].copy_from_slice(tag);
        u32_at(&mut data, off + 4, bytes.len());
        u32_at(&mut data, off + 8, start);
        data.extend(tag);
        data.extend((bytes.len() as u32).to_be_bytes());
        data.extend(bytes);
        if data.len() % 2 != 0 {
            data.push(0)
        }
    }
    let size = data.len() - 8;
    u32_at(&mut data, 4, size);
    data
}
#[derive(Clone)]
struct Files(BTreeMap<String, Vec<u8>>);
impl ClientStorage for Files {
    fn read(&self, p: &VfsPath) -> HostResult<Vec<u8>> {
        self.0.get(p.relative()).cloned().ok_or(Error::NotFound)
    }
    fn write_atomic(&self, _: &VfsPath, _: &[u8]) -> HostResult<()> {
        Err(Error::ReadOnly)
    }
    fn remove(&self, _: &VfsPath) -> HostResult<()> {
        Err(Error::ReadOnly)
    }
    fn list(&self, _: Mount, _: &str) -> HostResult<Vec<String>> {
        Ok(self.0.keys().cloned().collect())
    }
}
struct Host {
    files: Arc<Files>,
    audio: Vec<(u32, Option<u64>)>,
    video: Vec<MediaRequest>,
    layers: Vec<u8>,
}
impl FileSystem for Host {
    fn read(&mut self, _: ClientId, p: &VfsPath) -> HostResult<Vec<u8>> {
        self.files.read(p)
    }
    fn write_atomic(&mut self, _: ClientId, _: &VfsPath, _: &[u8]) -> HostResult<()> {
        Err(Error::ReadOnly)
    }
}
impl HostServices for Host {
    fn now_ms(&self) -> u64 {
        400
    }
    fn submit(&mut self, _: ClientId, _: &[crysirror_core::state::Command]) -> HostResult<()> {
        unreachable!()
    }
    fn storage(&mut self, _: ClientId) -> HostResult<Arc<dyn ClientStorage>> {
        Ok(self.files.clone())
    }
    fn submit_engine(&mut self, _: ClientId, _: u32, d: &[u8]) -> HostResult<()> {
        self.layers = d.to_vec();
        Ok(())
    }
    fn submit_audio(&mut self, _: ClientId, req: AudioRequest) -> HostResult<()> {
        self.audio.push(match req {
            AudioRequest::PlayPcm {
                channel,
                parameters,
                ..
            } => (channel, parameters.start_frame),
            AudioRequest::Stop { channel, .. } => (channel, None),
            _ => unreachable!(),
        });
        Ok(())
    }
    fn media_request(&mut self, _: ClientId, r: MediaRequest) -> HostResult<VfsPath> {
        self.video.push(r);
        VfsPath::new(Mount::Asset, "video/surface.png")
    }
    fn media_info(&self, _: ClientId, _: u32) -> HostResult<MediaInfo> {
        Ok(MediaInfo {
            phase: MediaPhase::Playing,
            position_ms: 731,
            published_frames: 20,
            paused: false,
            frame_ms: 33,
            size: Some([64, 64]),
            duration_ms: Some(2000),
        })
    }
    fn audio_info(&self, _: ClientId, ch: u32) -> HostResult<Option<AudioPlaybackInfo>> {
        Ok(Some(AudioPlaybackInfo {
            source_peak: 0.,
            source_taps: [0.; 4],
            balance: Default::default(),
            source_playing: true,
            first_pass_complete: false,
            paused: false,
            retain_on_finish: false,
            transport_active: true,
            looping: false,
            loop_passes: None,
            swap_channels: false,
            age_frames: 0,
            transport_frames: 0,
            stopping: false,
            pausing: false,
            position_frames: 100 + u64::from(ch),
            source_rate: 8000,
            source_frames: Some(800),
            output_rate: 48000,
            fade_out_frames: 0,
            resume_delay_frames: 0,
            gain: 1.,
            gain_target: 1.,
            gain_fade_frames: 0,
            gain_stop_after_fade: false,
        }))
    }
}
fn setup() -> Result<(Player, Host)> {
    let files = Files(BTreeMap::from([
        ("root.dir".into(), reel("middle.dir", false)),
        ("middle.dir".into(), reel("leaf.dir", false)),
        ("leaf.dir".into(), reel("test.mp4", true)),
    ]));
    let player = Player {
        id: ClientId(1),
        path: VfsPath::new(Mount::Asset, "root.dir")?,
        pool: TaskPool::new("director-test", 1, 2)?,
        job: None,
        saving: None,
        services: Default::default(),
        nested: Default::default(),
        restoring: false,
        detach: false,
        ready: None,
        state: State::default(),
        last: None,
    };
    Ok((
        player,
        Host {
            files: Arc::new(files),
            audio: vec![],
            video: vec![],
            layers: vec![],
        },
    ))
}
fn present(p: &mut Player, h: &mut Host) -> Result<()> {
    h.layers.clear();
    for _ in 0..1000 {
        p.step(h, InputFrame::default(), 50_000)?;
        if !h.layers.is_empty() {
            return Ok(());
        }
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    bail!("no nested stage")
}
#[test]
fn nested_snapshot_rebinds_media_and_preserves_transport() -> Result<()> {
    let (mut p, mut h) = setup()?;
    present(&mut p, &mut h)?;
    assert_eq!(h.audio, [(1, Some(0)), (3, Some(0)), (5, Some(0))]);
    assert!(matches!(
        h.video.as_slice(),
        [MediaRequest::Play { id: 2, .. }]
    ));
    let layers = h.layers.clone();
    let input = InputFrame {
        pointer_x: 76,
        pointer_y: 58,
        buttons_pressed: buttons::MOUSE_LEFT,
        buttons_down: buttons::MOUSE_LEFT,
    };
    p.step(&mut h, input, 50_000)?;
    let leaf = &mut p
        .state
        .child
        .as_mut()
        .unwrap()
        .state
        .child
        .as_mut()
        .unwrap()
        .state;
    assert_eq!(leaf.mouse, [68, 52]);
    assert!(leaf.down);
    assert_eq!(leaf.click, 0); // This video has no mouse handler.
    leaf.paused = true;
    let save = p.snapshot()?;
    h.audio.clear();
    h.video.clear();
    p.restore(&save)?;
    present(&mut p, &mut h)?;
    assert_eq!(h.layers, layers);
    assert!(
        p.state
            .child
            .as_ref()
            .unwrap()
            .state
            .child
            .as_ref()
            .unwrap()
            .state
            .paused
    );
    assert_eq!(
        h.audio,
        [
            (5, None),
            (3, None),
            (1, None),
            (1, Some(101)),
            (3, Some(103)),
            (5, Some(105))
        ]
    );
    assert!(matches!(
        h.video.as_slice(),
        [
            MediaRequest::Remove { id: 2 },
            MediaRequest::Play { id: 2, .. },
            MediaRequest::Seek {
                id: 2,
                position_ms: 731
            }
        ]
    ));
    Ok(())
}
#[test]
fn child_identity_change_and_cycles_fail_closed() -> Result<()> {
    let (mut p, mut h) = setup()?;
    present(&mut p, &mut h)?;
    p.restore(&p.snapshot()?)?;
    Arc::make_mut(&mut h.files)
        .0
        .insert("leaf.dir".into(), reel("other.mp4", true));
    assert!(
        present(&mut p, &mut h)
            .unwrap_err()
            .to_string()
            .contains("content mismatch")
    );
    let (mut p, mut h) = setup()?;
    Arc::make_mut(&mut h.files)
        .0
        .insert("middle.dir".into(), reel("ROOT.DIR", false));
    assert!(
        present(&mut p, &mut h)
            .unwrap_err()
            .to_string()
            .contains("recursive movie")
    );
    Ok(())
}

#[test]
fn switching_child_releases_only_the_retired_branch() -> Result<()> {
    let (mut p, mut h) = setup()?;
    present(&mut p, &mut h)?;
    p.state.links.insert(2, "leaf.dir".to_owned());
    p.state.changed = true;
    h.audio.clear();
    h.video.clear();
    present(&mut p, &mut h)?;
    assert_eq!(h.audio, [(5, None), (3, None), (3, Some(0))]);
    assert!(matches!(
        h.video.as_slice(),
        [
            MediaRequest::Remove { id: 2 },
            MediaRequest::Play { id: 1, .. }
        ]
    ));
    assert!(p.state.child.as_ref().unwrap().state.child.is_none());
    Ok(())
}

#[test]
fn bounded_nesting_allows_four_children_and_rejects_fifth() -> Result<()> {
    for over in [false, true] {
        let (mut p, mut h) = setup()?;
        let f = &mut Arc::make_mut(&mut h.files).0;
        f.insert("leaf.dir".into(), reel("third.dir", false));
        f.insert("third.dir".into(), reel("fourth.dir", false));
        f.insert(
            "fourth.dir".into(),
            if over {
                reel("fifth.dir", false)
            } else {
                reel("test.mp4", true)
            },
        );
        if over {
            assert!(
                present(&mut p, &mut h)
                    .unwrap_err()
                    .to_string()
                    .contains("depth limit")
            );
        } else {
            present(&mut p, &mut h)?;
            assert_eq!(h.audio.len(), 5);
            assert!(matches!(
                h.video.as_slice(),
                [MediaRequest::Play { id: 4, .. }]
            ));
            p.restore(&p.snapshot()?)?;
            present(&mut p, &mut h)?;
        }
    }
    Ok(())
}
