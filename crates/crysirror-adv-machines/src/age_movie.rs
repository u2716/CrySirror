// SPDX-License-Identifier: MPL-2.0
//! AGE movies are owned by texture slots. A blocking foreground movie and
//! the retained effect movies share playback, but have different VM waits.
use super::*;
use crysirror_core::service::{AssetReader, MediaPhase, MediaRequest, MediaSourceOptions};
use crysirror_tasks::Cancellation;
use na_mpeg2_decoder::{
    av::MpegAudioProbePipeline,
    demux::{Demuxer, StreamType},
};
use std::io::Read;

#[derive(Debug, Copy, Clone)]
pub(crate) enum MovieProperty {
    Loaded,
    Position,
    Stop,
}

#[derive(Debug, Copy, Clone)]
pub(crate) struct MovieSpec {
    pub slot: u32,
    pub file: u32,
    pub flags: u32,
    pub modal: bool,
    // SYS3 0x1c0 uses surface 2 as a staging area and updates the screen.
    // Some(true) opens by name, Some(false) through the catalog.
    pub legacy_by_name: Option<bool>,
    pub delay: u32,
    pub seek: u32,
}
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
#[repr(usize)]
enum Route {
    Silent,
    Music,
    Effects,
    Voice,
    Movie,
}
impl MovieSpec {
    fn route(self, default: i32) -> Route {
        match self.flags & 0xf0000 {
            0x10000 => Route::Silent,
            0x20000 => Route::Music,
            0x40000 => Route::Effects,
            0x80000 => Route::Voice,
            _ => match default {
                1 => Route::Music,
                2 => Route::Effects,
                3 => Route::Voice,
                4 => Route::Movie,
                _ => Route::Silent,
            },
        }
    }
    fn service(self) -> bool {
        self.flags & 5 == 4
    }
    fn looping(self) -> bool {
        self.flags & 1 != 0
    }
    fn keep_last(self) -> bool {
        self.flags & 3 == 2
    }
}

pub(super) struct Opened {
    spec: MovieSpec,
    reader: Arc<dyn AssetReader>,
    stop: u32,
    route: Route,
}
pub(super) struct Playback {
    route: Route,
    spec: MovieSpec,
    stop: u32,
    first_tick: Option<u64>,
    script_paused: bool,
    revision: Option<u64>,
}
impl Playback {
    fn clamp(&self, pos: i32) -> u64 {
        u64::from((pos.max(0) as u32).min(self.stop.saturating_sub(1)))
    }
    fn delayed(&mut self, now: u64) -> bool {
        self.first_tick.get_or_insert(now);
        self.pending_start(now)
    }
    fn pending_start(&self, now: u64) -> bool {
        self.spec.delay != 0
            && self
                .first_tick
                .is_none_or(|first| now.saturating_sub(first) < u64::from(self.spec.delay))
    }
    // Both a scheduled start and an explicit pause freeze the same host
    // clock. Toggling the latter must not start the former's timer early.
    fn clock_request(&self, now: u64, host_paused: bool, scripted: bool) -> Option<MediaRequest> {
        let hold = scripted || self.pending_start(now);
        let id = self.spec.slot;
        match (host_paused, hold) {
            (false, true) => Some(MediaRequest::Pause { id }),
            (true, false) => Some(MediaRequest::Resume { id }),
            _ => None,
        }
    }
    fn toggle_pause(
        &mut self,
        now: u64,
        paused: bool,
        send: impl FnOnce(MediaRequest) -> Result<()>,
    ) -> Result<()> {
        let next = !self.script_paused;
        if let Some(request) = self.clock_request(now, paused, next) {
            send(request)?;
        }
        self.script_paused = next;
        Ok(())
    }
}

// The host MPEG graph has no header duration. Query the video elementary
// stream rather than counting pack headers, encoded bytes or rendered frames.
// The start-code shift register survives PES boundaries and read boundaries.
#[derive(Default)]
struct Pictures {
    prefix: u32,
    count: u64,
    earliest: Option<i64>,
    latest: Option<i64>,
}
impl Pictures {
    fn feed(&mut self, pts: Option<i64>, data: &[u8]) {
        if let Some(pts) = pts {
            self.earliest = Some(self.earliest.map_or(pts, |x| x.min(pts)));
            self.latest = Some(self.latest.map_or(pts, |x| x.max(pts)));
        }
        for &b in data {
            self.prefix = (self.prefix << 8) | u32::from(b);
            if self.prefix == 0x100 {
                self.count += 1;
            }
        }
    }
}
pub(super) fn index(reader: Arc<dyn AssetReader>, cancel: &Cancellation) -> Result<(u64, u32)> {
    let mut reader = crysirror_io::AssetIo::new(reader)?;
    let sequence =
        crysirror_video::mpeg::sequence_info(&mut reader)?.context("missing MPEG sequence")?;
    let mut buf = vec![0; 64 << 10];
    let mut demux = Demuxer::new_auto();
    let mut sound = MpegAudioProbePipeline::new();
    let mut pictures = Pictures {
        prefix: u32::MAX,
        ..Default::default()
    };
    let mut packets = Vec::new();
    loop {
        ensure!(!cancel.is_cancelled(), "cancelled movie probe");
        let n = reader.read(&mut buf)?;
        if n == 0 {
            break;
        }
        sound.push(&buf[..n], None);
        demux.push_into(&buf[..n], None, &mut packets);
        for packet in packets.drain(..) {
            if packet.stream_type == StreamType::MpegVideo {
                pictures.feed(packet.pts_90k, &packet.data);
            }
        }
    }
    ensure!(pictures.count > 0, "movie contains no pictures");
    let audio = sound.finish();
    let start = pictures.earliest.unwrap_or(0);
    let lead = audio
        .as_ref()
        .map_or(0., |a| (start - a.first_audio_pts_90k).max(0) as f64 / 90.);
    let by_count = pictures.count as f64 * sequence.frame_ms;
    let by_pts = (pictures.latest.unwrap_or(start) - start) as f64 / 90. + sequence.frame_ms;
    let video = lead + by_count.max(by_pts);
    let audio = audio.map_or(0., |a| a.num_frames as f64 * 1000. / a.sample_rate as f64);
    let ms = video.max(audio);
    ensure!(
        ms.is_finite() && (1.0..=i32::MAX as f64).contains(&ms),
        "invalid MPEG duration"
    );
    Ok((pictures.count, ms as u32))
}

impl Opened {
    pub(super) fn prepare(
        cat: &age::Catalog,
        fs: &dyn crysirror_core::service::ClientStorage,
        spec: MovieSpec,
        cancel: &Cancellation,
    ) -> Result<Self> {
        let reader = if spec.legacy_by_name == Some(true) {
            cat.movie_by_name(fs, spec.file)?
        } else {
            cat.movie(fs, spec.file)?
        };
        let sound = cat.setting("DEPENDMOVIESOUND")?.map_or(1, |v| {
            std::str::from_utf8(v)
                .ok()
                .and_then(|s| s.trim().parse().ok())
                .unwrap_or(0)
        });
        let stop = if spec.modal {
            0
        } else {
            index(reader.clone(), cancel)?.1
        };
        Ok(Self {
            reader,
            spec,
            stop,
            route: spec.route(sound),
        })
    }
}

impl Player {
    pub(super) fn update_movie_gains(
        &self,
        h: &mut dyn HostServices,
        category: usize,
    ) -> Result<()> {
        for (&id, movie) in &self.movies {
            let route = movie.route as usize;
            if route != 0 && (category == 0 || category == route) {
                h.media_request(
                    self.id,
                    MediaRequest::SetGain {
                        id,
                        gain: self.state.age.read.mixer.gain(route),
                    },
                )?;
            }
        }
        Ok(())
    }
    pub(super) fn start_surface_movie(
        &mut self,
        h: &mut dyn HostServices,
        source: Opened,
    ) -> Result<()> {
        let Opened {
            spec,
            reader,
            stop,
            route,
        } = source;
        let id = spec.slot;
        self.detach_movie(h, id)?;
        h.media_reader(
            self.id,
            id,
            reader,
            MediaSourceOptions {
                looping: spec.looping(),
                audio: route != Route::Silent,
                gain: self.state.age.read.mixer.gain(route as usize),
            },
        )?;
        let movie = Playback {
            route,
            spec,
            stop,
            first_tick: None,
            script_paused: false,
            revision: None,
        };
        if spec.delay > 0 {
            h.media_request(self.id, MediaRequest::Pause { id })?;
        }
        if spec.seek > 0 {
            h.media_request(
                self.id,
                MediaRequest::Seek {
                    id,
                    position_ms: movie.clamp(spec.seek as i32),
                },
            )?;
        }
        self.movies.insert(id, movie);
        self.refresh_movie_wait();
        Ok(())
    }
    pub(super) fn movie_query(
        &self,
        h: &dyn HostServices,
        id: u32,
        property: MovieProperty,
    ) -> Result<i32> {
        // 42A4A0 and 42A520 select IMediaPosition +24 / +28. Read the
        // media clock, not a decoded frame PTS or the VM elapsed time.
        let movie = self.movies.get(&id);
        Ok(match (property, movie) {
            (MovieProperty::Loaded, _) => i32::from(movie.is_some()),
            (_, None) => -1,
            (MovieProperty::Stop, Some(m)) => m.stop as i32,
            (MovieProperty::Position, Some(m)) => {
                let info = h.media_info(self.id, id)?;
                ensure!(
                    info.phase != MediaPhase::Failed,
                    "movie {} surface {id} failed",
                    m.spec.file
                );
                info.position_ms as i32
            }
        })
    }
    pub(super) fn toggle_movie_pause(&mut self, h: &mut dyn HostServices, id: u32) -> Result<()> {
        let movie = self
            .movies
            .get_mut(&id)
            .with_context(|| format!("AGE 0x211: unbound movie surface {id}"))?;
        let info = h.media_info(self.id, id)?;
        ensure!(
            info.phase != MediaPhase::Failed,
            "movie {} surface {id} failed",
            movie.spec.file
        );
        movie.toggle_pause(h.now_ms(), info.paused, |request| {
            h.media_request(self.id, request)?;
            Ok(())
        })
    }
    pub(super) fn control_movie(
        &mut self,
        h: &mut dyn HostServices,
        id: u32,
        value: i32,
        rate: bool,
    ) -> Result<()> {
        let Some(m) = self.movies.get(&id) else {
            return Ok(());
        };
        let request = if rate {
            if value <= 0 {
                return Ok(());
            }
            MediaRequest::SetRate {
                id,
                rate: value as f32 / 100.,
                preserve_pitch: false,
            }
        } else {
            MediaRequest::Seek {
                id,
                position_ms: m.clamp(value),
            }
        };
        h.media_request(self.id, request)?;
        Ok(())
    }
    fn refresh_movie_wait(&mut self) {
        self.state.age.service_movie = self.movies.values().any(|m| m.spec.service());
    }
    pub(super) fn detach_movie(&mut self, h: &mut dyn HostServices, id: u32) -> Result<()> {
        if self.movies.remove(&id).is_some() {
            h.media_request(self.id, MediaRequest::Remove { id })?;
            self.refresh_movie_wait();
        }
        Ok(())
    }
    pub(super) fn detach_range(
        &mut self,
        h: &mut dyn HostServices,
        first: u32,
        last: u32,
    ) -> Result<()> {
        if first <= last {
            while let Some((&id, _)) = self.movies.range(first..=last).next() {
                self.detach_movie(h, id)?;
            }
        }
        Ok(())
    }
    pub(super) fn tick_movies(
        &mut self,
        h: &mut dyn HostServices,
        now: u64,
        keys: &mut u64,
    ) -> Result<bool> {
        // 3.09H 0x40ae70 observes held action 4, not just a press edge.
        let held = self.state.age.held_actions(self.down) & 16 != 0;
        let click = self.state.age.actions(*keys) & 16 != 0
            || *keys & crysirror_core::service::buttons::MOUSE_LEFT != 0;
        let mut modal = false;
        let ids = self.movies.keys().copied().collect::<Vec<_>>();
        for id in ids {
            let m = self.movies.get_mut(&id).unwrap();
            let info = h.media_info(self.id, id)?;
            ensure!(
                info.phase != MediaPhase::Failed,
                "movie {} surface {id} failed",
                m.spec.file
            );
            let screen = m.spec.legacy_by_name.is_some();
            let skip = if screen {
                held
            } else {
                click && m.spec.service() && (m.spec.modal || self.state.age.waiting_effects())
            };
            if !skip && m.delayed(now) {
                continue;
            }
            if !skip && let Some(request) = m.clock_request(now, info.paused, m.script_paused) {
                h.media_request(self.id, request)?;
            }
            let ended = skip || matches!(info.phase, MediaPhase::Ended | MediaPhase::Stopped);
            let clear = ended && !m.spec.keep_last();
            let mut update = None;
            if clear {
                let size = self.bitmaps.get(&id).context("movie surface lost")?.size;
                update = Some(agf::Bitmap {
                    size,
                    rgba: vec![0; (size[0] * size[1] * 4) as usize].into(),
                });
            } else if let Some(frame) = h.media_frame(self.id, id)?
                && Some(frame.revision) != m.revision
            {
                update = Some(if screen {
                    agf::Bitmap {
                        size: frame.size(),
                        rgba: frame.shared_rgba(),
                    }
                } else {
                    let old = self.bitmaps.get(&id).context("movie surface lost")?;
                    copy_frame(old, &frame)?
                });
                m.revision = Some(frame.revision);
            }
            if ended {
                if m.spec.modal || skip {
                    *keys = 0;
                }
                self.detach_movie(h, id)?;
            } else {
                modal |= m.spec.modal;
            }
            if let Some(bitmap) = update {
                if screen {
                    let full = screen_copy(&bitmap, self.config.canvas)?;
                    self.replace_pixels(h, id, bitmap)?;
                    self.replace_pixels(h, 0, full)?;
                } else {
                    self.replace_pixels(h, id, bitmap)?;
                }
            }
        }
        Ok(modal)
    }
}

// Keep the native-size frame in 2. Later script copies may refer to either
// 2 or the stretched pixels in 0, including after a skip or end of stream.
fn screen_copy(source: &agf::Bitmap, size: [u32; 2]) -> Result<agf::Bitmap> {
    ensure!(source.valid(), "invalid SYS3 movie frame");
    if source.size == size {
        return Ok(source.clone());
    }
    let [w, h] = size;
    ensure!(
        w > 0 && h > 0 && w <= 16384 && h <= 16384 && w * h <= 16 << 20,
        "invalid SYS3 movie canvas"
    );
    let [sw, sh] = source.size;
    let dst = agf::Bitmap {
        size,
        rgba: vec![0; (w * h * 4) as usize].into(),
    };
    Ok(age::filter::Filter {
        op: 0x32,
        legacy: true,
        args: [
            2, 0, 0, 0, sw as i32, sh as i32, 0, 0, w as i32, h as i32, 0,
        ],
    }
    .apply(source, dst, true, false)?
    .context("invalid SYS3 movie stretch")?
    .image)
}

fn copy_frame(
    old: &agf::Bitmap,
    frame: &crysirror_core::service::MediaFrame,
) -> Result<agf::Bitmap> {
    let size = old.size;
    if size == frame.size() {
        return Ok(agf::Bitmap {
            size,
            rgba: frame.shared_rgba(),
        });
    }
    let [w, h] = frame.size();
    ensure!(
        w <= size[0] && h <= size[1],
        "movie frame exceeds its surface"
    );
    let mut rgba = old.rgba.to_vec();
    for (src, dst) in frame
        .rgba()
        .chunks_exact(w as usize * 4)
        .zip(rgba.chunks_exact_mut(size[0] as usize * 4))
    {
        dst[..src.len()].copy_from_slice(src);
    }
    Ok(agf::Bitmap {
        size,
        rgba: rgba.into(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    fn spec(flags: u32) -> MovieSpec {
        MovieSpec {
            file: 17,
            slot: 5,
            flags,
            delay: 300,
            seek: 0,
            modal: false,
            legacy_by_name: None,
        }
    }
    #[test]
    fn sys3_screen_stretch_keeps_both_surfaces() {
        let frame = agf::Bitmap {
            size: [2, 1],
            rgba: vec![10, 20, 30, 255, 40, 50, 60, 255].into(),
        };
        let same = screen_copy(&frame, frame.size).unwrap();
        assert!(Arc::ptr_eq(&frame.rgba, &same.rgba));
        let big = screen_copy(&frame, [4, 2]).unwrap();
        assert_eq!(big.size, [4, 2]);
        for row in big.rgba.chunks_exact(16) {
            assert_eq!(&row[..4], &frame.rgba[..4]);
            assert_eq!(&row[12..], &frame.rgba[4..]);
        }
        assert_eq!(frame.size, [2, 1]);
        assert!(screen_copy(&frame, [u32::MAX, 1]).is_err());
    }
    #[test]
    fn flag_routes_and_lifetime_are_independent() {
        for (flag, route) in [
            (1, Route::Silent),
            (2, Route::Music),
            (4, Route::Effects),
            (8, Route::Voice),
        ] {
            let movie = spec((flag << 16) | 6);
            assert_eq!(movie.route(4), route);
            assert!(movie.service() && movie.keep_last() && !movie.looping());
        }
        for (n, route) in [
            (0, Route::Silent),
            (1, Route::Music),
            (2, Route::Effects),
            (3, Route::Voice),
            (4, Route::Movie),
            (5, Route::Silent),
        ] {
            assert_eq!(spec(0).route(n), route);
        }
        assert!(spec(1).looping() && !spec(5).service() && !spec(3).keep_last());
        assert!(!spec(2).service() && spec(2).keep_last());
    }
    #[test]
    fn service_clock_starts_on_first_tick_and_seek_preserves_delay() {
        let mut movie = Playback {
            route: Route::Voice,
            spec: spec(2),
            stop: 12016,
            first_tick: None,
            script_paused: false,
            revision: None,
        };
        assert!(movie.delayed(400));
        assert_eq!(movie.clamp(-1), 0);
        assert_eq!(movie.clamp(12016), 12015);
        assert_eq!(movie.clamp(500), 500);
        assert!(movie.delayed(699));
        assert!(!movie.delayed(700));
    }
    fn playback(delay: u32) -> Playback {
        Playback {
            route: Route::Voice,
            spec: MovieSpec { delay, ..spec(2) },
            stop: 12016,
            first_tick: None,
            script_paused: false,
            revision: Some(19),
        }
    }
    #[test]
    fn explicit_pause_survives_ticks_and_resumes_the_same_slot() -> Result<()> {
        let mut movie = playback(0);
        movie.toggle_pause(100, false, |r| {
            assert!(matches!(r, MediaRequest::Pause { id: 5 }));
            Ok(())
        })?;
        assert!(movie.script_paused);
        assert!(!movie.delayed(101));
        assert!(
            movie
                .clock_request(12000, true, movie.script_paused)
                .is_none()
        );
        let failed = movie.toggle_pause(12001, true, |_| bail!("media failure"));
        assert!(failed.is_err() && movie.script_paused);
        movie.toggle_pause(12002, true, |r| {
            assert!(matches!(r, MediaRequest::Resume { id: 5 }));
            Ok(())
        })?;
        assert!(!movie.script_paused);
        assert_eq!((movie.stop, movie.revision), (12016, Some(19)));
        Ok(())
    }
    #[test]
    fn delayed_start_and_explicit_pause_release_independently() -> Result<()> {
        let mut movie = playback(300);
        movie.toggle_pause(10, true, |_| panic!("already paused"))?;
        assert_eq!(movie.first_tick, None);
        assert!(movie.delayed(400));
        movie.toggle_pause(610, true, |_| panic!("early resume"))?;
        assert!(!movie.script_paused);
        assert!(movie.clock_request(699, true, false).is_none());
        assert!(matches!(
            movie.clock_request(700, true, false),
            Some(MediaRequest::Resume { id: 5 })
        ));
        let mut other = playback(300);
        assert!(other.delayed(400));
        other.toggle_pause(500, true, |_| panic!("already paused"))?;
        assert!(
            other
                .clock_request(700, true, other.script_paused)
                .is_none()
        );
        Ok(())
    }
    #[test]
    fn es_clock_ignores_packet_boundaries_and_truncates() {
        let mut data = vec![0, 0, 1, 0xb3, 20, 0, 240, 0x15, 0xff, 0xff, 0xe0, 0x18];
        data.resize(65534, 0x55);
        for _ in 0..61 {
            data.extend([0, 0, 1, 0, 0, 8, 0]);
        }
        let reader = Arc::new(MemoryAssetReader(data.into()));
        assert_eq!(
            index(reader.clone(), &Cancellation::default()).unwrap(),
            (61, 2033)
        );
        let token = Cancellation::default();
        token.cancel();
        assert!(index(reader, &token).is_err());
    }
    #[test]
    fn movie_frames_respect_texture_extent_and_existing_margins() {
        use crysirror_core::service::MediaFrame;
        let old = agf::Bitmap {
            size: [2, 2],
            rgba: vec![40; 16].into(),
        };
        let frame = MediaFrame::new([1, 2], vec![0, 2, 3, 255, 4, 5, 6, 255], 1, 10).unwrap();
        let pic = copy_frame(&old, &frame).unwrap();
        assert_eq!(
            &*pic.rgba,
            &[0, 2, 3, 255, 40, 40, 40, 40, 4, 5, 6, 255, 40, 40, 40, 40]
        );
        let frame = MediaFrame::new([3, 1], vec![7; 12], 1, 10).unwrap();
        assert!(copy_frame(&old, &frame).is_err());
        let frame = MediaFrame::new([2, 2], vec![2; 16], 1, 10).unwrap();
        assert!(Arc::ptr_eq(
            &copy_frame(&old, &frame).unwrap().rgba,
            &frame.shared_rgba()
        ));
    }
}
