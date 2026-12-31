// SPDX-License-Identifier: MPL-2.0
//! Frame barrier for retained AGE commands. Read one range at a time,
//! then publish the new slot before later commands sample its generation.
use super::*;
use crate::age::composite::{Command, contains};
use crate::agf::Bitmap;
use std::collections::VecDeque;

/// One decoder cursor, never a decoded movie in the save or cache. Restoring
/// an earlier clock rebuilds it from the catalog. Only the VM clock is saved.
pub(super) struct MaskMovie {
    pub(super) file: u32,
    stream: Box<dyn crysirror_video::VideoStream>,
    total: u64,
    next: u64,
    current: Option<crysirror_video::Frame>,
}

impl MaskMovie {
    fn open(
        file: u32,
        reader: Arc<dyn crysirror_core::service::AssetReader>,
        size: [u32; 2],
        cancel: &crysirror_tasks::Cancellation,
    ) -> Result<Self> {
        let mut stream = crysirror_video::open_mpeg_seekable(crysirror_io::AssetIo::new(reader)?)?;
        ensure!(
            [stream.info().width, stream.info().height] == size,
            "mask {file}: unexpected movie dimensions"
        );
        // MPEG playback in the shared decoder is constant-rate. Count
        // presented frames, not PES packets or a byte-rate estimate.
        let mut total = 0;
        while stream.next_frame()?.is_some() {
            ensure!(!cancel.is_cancelled(), "cancelled mask index");
            total += 1;
        }
        ensure!(total > 0, "empty mask movie");
        stream.rewind()?;
        Ok(Self {
            file,
            stream,
            total,
            next: 0,
            current: None,
        })
    }
    fn sample(
        &mut self,
        elapsed: u32,
        duration: u32,
        cancel: &crysirror_tasks::Cancellation,
    ) -> Result<&[u8]> {
        ensure!(elapsed < duration, "invalid mask time");
        let index = (self.total * u64::from(elapsed)) / u64::from(duration);
        if self.next > index + 1 {
            self.stream.rewind()?;
            self.next = 0;
        }
        while self.next <= index {
            ensure!(!cancel.is_cancelled(), "cancelled mask frame");
            self.current = Some(self.stream.next_frame()?.context("short mask movie")?);
            self.next += 1;
        }
        Ok(&self.current.as_ref().context("missing mask frame")?.rgba)
    }
}
pub(super) struct Pass {
    commands: VecDeque<(i32, Command)>,
    job: Option<(ImageJob, Layers)>,
    images: Vec<Bitmap>,
    worker: Option<Task<(Bitmap, Option<MaskMovie>)>>,
    explicit: bool,
    range: Option<(i32, i32)>,
}
#[derive(Default)]
pub(super) struct Cache(VecDeque<(Layers, Bitmap)>);
impl Cache {
    fn add(&mut self, layers: Layers, image: Bitmap) {
        let n = image.rgba.len();
        if n > 16 << 20 {
            return;
        }
        while self.0.len() >= 2
            || self.0.iter().map(|(_, i)| i.rgba.len()).sum::<usize>() + n > 16 << 20
        {
            self.0.pop_front();
        }
        self.0.push_back((layers, image));
    }
}

impl Player {
    pub(super) fn begin_composite(
        &mut self,
        h: &mut dyn HostServices,
        explicit: bool,
        range: Option<(i32, i32)>,
    ) -> Result<VmYield> {
        self.pass = Some(Pass {
            commands: self
                .state
                .age
                .commands
                .iter()
                .map(|(&k, &v)| (k, v))
                .collect(),
            job: None,
            images: vec![],
            worker: None,
            explicit,
            range,
        });
        self.poll_composite(h)
    }
    pub(super) fn poll_composite(&mut self, h: &mut dyn HostServices) -> Result<VmYield> {
        let mut pass = self.pass.take().context("missing AGE pass")?;
        while let Some(&(key, cmd)) = pass.commands.front() {
            if let Some(task) = &mut pass.worker {
                let Some((image, movie)) = task.poll_owner()? else {
                    break;
                };
                pass.worker = None;
                if cmd.mask().is_some() {
                    self.mask_movie = movie;
                }
                self.replace_pixels(h, cmd.slot, image)?;
                pass.commands.pop_front();
                continue;
            }
            let size = self
                .bitmaps
                .get(&cmd.slot)
                .with_context(|| format!("AGE command {key} needs surface {}", cmd.slot))?
                .size;
            let capture_size = cmd.capture_size(self.config.canvas, size);
            if let Some((job, layers)) = &mut pass.job {
                match job.poll()? {
                    ImageProcessState::Pending => break,
                    ImageProcessState::Failed(e) => bail!("AGE range capture {key}: {e}"),
                    ImageProcessState::Ready(img) => {
                        ensure!(img.size() == capture_size, "invalid AGE capture dimensions");
                        let bitmap = Bitmap {
                            size: capture_size,
                            rgba: img.rgba(),
                        };
                        self.captures.add(std::mem::take(layers), bitmap.clone());
                        pass.images.push(bitmap);
                        pass.job = None;
                    }
                }
            }
            let range = match pass.images.len() {
                0 => Some(cmd.first),
                1 => cmd.second,
                _ => None,
            };
            if let Some(range) = range {
                let mut layers = Layers::new();
                self.state.age.draw_objects(&mut layers, &self.surfaces);
                layers.extend(self.drawings.layers.clone());
                self.state
                    .age
                    .draw_polygons(&mut layers, &self.surfaces, capture_size);
                layers.retain(|_, l| {
                    l["order"][0]
                        .as_i64()
                        .is_some_and(|order| contains(range, order as i32))
                });
                // Reuse only an identical presentation, including texture
                // generation leases. Movie frames can change behind a lease.
                if self.movie.is_none()
                    && let Some((_, img)) = self
                        .captures
                        .0
                        .iter()
                        .find(|(old, img)| img.size == capture_size && *old == layers)
                {
                    pass.images.push(img.clone());
                    continue;
                }
                if layers.is_empty() {
                    let [w, ht] = capture_size;
                    ensure!(w as u64 * ht as u64 <= 16 << 20, "oversized AGE capture");
                    pass.images.push(Bitmap {
                        size: capture_size,
                        rgba: vec![0; w as usize * ht as usize * 4].into(),
                    });
                    continue;
                }
                let cmds = layers
                    .values()
                    .map(|layer| json!({"op":"put","layer":layer}))
                    .collect::<Vec<_>>();
                let job = h.begin_detached_layers_image(
                    self.id,
                    capture_size,
                    [i32::MAX; 2],
                    &serde_json::to_vec(&cmds)?,
                )?;
                pass.job = Some((job, layers));
                break;
            }
            let rect =
                self.state
                    .age
                    .effect_rect(key)
                    .unwrap_or([0, 0, size[0] as i32, size[1] as i32]);
            let mut images = pass.images.drain(..);
            let first = images.next().context("missing AGE capture")?;
            let second = images.next();
            let pool = self.pool.as_ref().context("missing AGE worker")?;
            pass.worker = Some(if let Some(mask) = cmd.mask() {
                let catalog = self.catalog.clone();
                let fs = h.storage(self.id)?;
                let prior = self.mask_movie.take().filter(|m| m.file == mask.file);
                pool.spawn(move |cancel| {
                    if let Some((elapsed, duration)) = cmd.mask_time() {
                        let mut movie = if let Some(m) = prior {
                            m
                        } else {
                            let reader = catalog
                                .get()
                                .context("missing mask catalog")?
                                .movie(&*fs, mask.file)?;
                            MaskMovie::open(mask.file, reader, mask.size, &cancel)?
                        };
                        let pixels = movie.sample(elapsed, duration, &cancel)?;
                        Ok((mask.apply(first, Some(pixels), false)?, Some(movie)))
                    } else {
                        Ok((mask.apply(first, None, !cmd.pending())?, None))
                    }
                })?
            } else {
                pool.spawn(move |_| Ok((cmd.render(first, second, size, rect)?, None)))?
            });
            break;
        }
        if pass.commands.is_empty() {
            return self.present(h, pass.explicit, pass.range, false);
        }
        self.pass = Some(pass);
        Ok(VmYield::BudgetExhausted)
    }
}

impl Player {
    pub(super) fn age_lock(
        &mut self,
        h: &mut dyn HostServices,
        slot: u32,
        lock: bool,
    ) -> Result<()> {
        if let Some(staged) =
            self.state
                .age
                .staging
                .map_pixels(slot, lock, self.bitmaps.get(&slot))?
        {
            self.replace_pixels(h, slot, staged)?;
        }
        Ok(())
    }
    pub(super) fn age_keep_alpha(
        &mut self,
        h: &mut dyn HostServices,
        slot: u32,
        rect: [i32; 5],
    ) -> Result<()> {
        let clip = self.state.age.clips.get(&slot).copied();
        if let Some(image) =
            self.state
                .age
                .staging
                .keep_alpha(slot, rect, clip, self.bitmaps.get(&slot))?
        {
            self.replace_pixels(h, slot, image)?;
        }
        Ok(())
    }
    pub(super) fn restore_age_screen(
        &mut self,
        h: &mut dyn HostServices,
        saved_fullscreen: Option<bool>,
    ) -> Result<()> {
        let Some(fullscreen) = saved_fullscreen else {
            return Ok(());
        };
        let catalog = self
            .catalog
            .get()
            .context("AGE screen restore without catalog")?;
        if fullscreen && catalog.setting("FORCESCREEN")? == Some(b"1") {
            return Ok(());
        }
        if h.window_fullscreen(self.id)? != Some(fullscreen) {
            submit_screen(h, self.id, fullscreen)?;
            self.state.age.screen_mode = Some(fullscreen);
        }
        Ok(())
    }
    pub(super) fn age_screen(
        &mut self,
        h: &mut dyn HostServices,
        fullscreen: bool,
    ) -> Result<bool> {
        let id = self.id;
        let observed = h.window_fullscreen(id)?;
        let catalog = self
            .catalog
            .get()
            .context("AGE screen switch without catalog")?;
        let profile = self
            .profile
            .as_mut()
            .context("AGE screen switch without profile")?;
        let mut switched = false;
        let entered =
            age::Display::switch_screen(&mut self.state, catalog, observed, fullscreen, || {
                submit_screen(h, id, fullscreen)?;
                switched = true;
                Ok(())
            })?;
        if switched {
            profile.screen_mode = Some(fullscreen);
            self.flush = true;
        }
        if entered {
            self.fresh = true;
        }
        Ok(entered)
    }
}

fn submit_screen(h: &mut dyn HostServices, id: ClientId, fullscreen: bool) -> Result<()> {
    h.submit_engine(
        id,
        1,
        &serde_json::to_vec(&json!({"ui":[{"op":"set_fullscreen","enabled":fullscreen}]}))?,
    )?;
    Ok(())
}

impl Player {
    fn desired_age_background(&mut self, h: &dyn HostServices) -> Result<age::border::Background> {
        // Use pending script requests as well as external fullscreen changes.
        // A headless host without a display has no physical margins.
        let observed = h.window_fullscreen(self.id)?;
        let fullscreen = observed.is_some() && self.state.age.effective_fullscreen(observed);
        Ok(self.state.age.background.for_display(fullscreen))
    }

    pub(super) fn sync_age_background(&mut self, h: &mut dyn HostServices) -> Result<bool> {
        use age::border::Background;
        let requested = self.desired_age_background(h)?;
        if requested == self.age_background {
            return Ok(true);
        }
        match requested {
            Background::Unset => h.set_presentation_background(self.id, None)?,
            Background::Solid([r, g, b]) => {
                h.set_presentation_background(self.id, Some(([1, 1], Arc::from([r, g, b, 255]))))?;
            }
            Background::Picture(file) => {
                // Restoring a snapshot may precede mounting the root catalog.
                if self.catalog.get().is_none() && self.program.is_none() {
                    return Ok(true);
                }
                ensure!(
                    self.pending.is_none(),
                    "AGE background during resource load"
                );
                let fs = h.storage(self.id)?;
                let catalog = self.catalog.clone();
                self.pending = Some(
                    self.pool
                        .as_ref()
                        .context("missing AGE background worker")?
                        .spawn(move |_| {
                            let catalog = catalog
                                .get()
                                .context("missing AGE display picture catalog")?;
                            let data = catalog
                                .read_member(&*fs, file)
                                .with_context(|| format!("AGE display picture {file:#x}"))?;
                            let image = Background::decode(&data).with_context(|| {
                                format!("invalid AGE display picture {file:#x}")
                            })?;
                            Ok(Loaded::AgeBackground(file, image))
                        })?,
                );
                return Ok(false);
            }
        }
        self.age_background = requested;
        Ok(true)
    }

    pub(super) fn publish_age_background(
        &mut self,
        h: &mut dyn HostServices,
        file: u32,
        image: Bitmap,
    ) -> Result<()> {
        let ready = age::border::Background::Picture(file);
        // A window owner may leave fullscreen while the worker decodes.
        if self.desired_age_background(h)? == ready {
            h.set_presentation_background(self.id, Some((image.size, image.rgba)))?;
            self.age_background = ready;
        }
        Ok(())
    }
}

#[cfg(test)]
mod background_tests {
    use super::*;
    use age::border::Background;
    use crysirror_core::{
        Result as HostResult, service::FileSystem, state::Command as HostCommand,
    };

    #[derive(Default)]
    struct Window {
        fullscreen: Option<bool>,
        published: Vec<Option<([u32; 2], Arc<[u8]>)>>,
    }
    impl FileSystem for Window {
        fn read(&mut self, _: ClientId, _: &VfsPath) -> HostResult<Vec<u8>> {
            panic!("unexpected file read")
        }
        fn write_atomic(&mut self, _: ClientId, _: &VfsPath, _: &[u8]) -> HostResult<()> {
            panic!("unexpected write")
        }
    }
    impl HostServices for Window {
        fn submit(&mut self, _: ClientId, _: &[HostCommand]) -> HostResult<()> {
            panic!("unexpected scene command")
        }
        fn now_ms(&self) -> u64 {
            0
        }
        fn window_fullscreen(&self, _: ClientId) -> HostResult<Option<bool>> {
            Ok(self.fullscreen)
        }
        fn set_presentation_background(
            &mut self,
            id: ClientId,
            image: Option<([u32; 2], Arc<[u8]>)>,
        ) -> HostResult<()> {
            assert_eq!(id, ClientId(7));
            self.published.push(image);
            Ok(())
        }
    }

    #[test]
    fn fullscreen_picture_rejects_stale_completions_and_clears_on_windowed_return() -> Result<()> {
        let mut p = Player::new(
            Engine::Age,
            ClientId(7),
            Config {
                entry: "SYS4INI.BIN".into(),
                canvas: [800, 600],
                text: None,
                names: None,
                roots: vec![],
            },
        );
        let mut h = Window::default();
        let picture = Bitmap {
            size: [2, 1],
            rgba: vec![7, 8, 9, 255, 80, 90, 100, 255].into(),
        };
        p.state.age.background = Background::Picture(42);
        assert!(p.sync_age_background(&mut h)?);
        h.fullscreen = Some(false);
        assert!(p.sync_age_background(&mut h)?);
        p.publish_age_background(&mut h, 42, picture.clone())?;
        h.fullscreen = Some(true);
        p.publish_age_background(&mut h, 41, picture.clone())?;
        assert!(h.published.is_empty());
        p.publish_age_background(&mut h, 42, picture.clone())?;
        assert!(p.sync_age_background(&mut h)?);
        assert_eq!(h.published, [Some((picture.size, picture.rgba))]);
        p.state.age.background = Background::Solid([33, 44, 55]);
        assert!(p.sync_age_background(&mut h)?);
        assert_eq!(h.published[1], Some(([1, 1], Arc::from([33, 44, 55, 255]))));
        h.fullscreen = Some(false);
        assert!(p.sync_age_background(&mut h)?);
        assert!(p.sync_age_background(&mut h)?);
        assert_eq!(h.published.len(), 3);
        assert!(h.published[2].is_none());
        Ok(())
    }
}
