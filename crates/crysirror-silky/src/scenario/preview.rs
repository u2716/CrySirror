//! The thumbnail is optional presentation metadata. Only a checked MES
//! receipt authorizes a restore. Serialize both in one atomic write.
use super::{checkpoint::Preview, *};
use crysirror_core::{
    image_processing::{ImageInput, ImageJob, ImageProcessState, RgbaImage},
    service::{CivilTimeQuery, CivilTimeState},
};

pub(super) struct Capture {
    data: Data,
    slot: usize,
    preview: Preview,
    image: Option<ImageJob>,
    resizing: bool,
    clock: Option<Box<dyn CivilTimeQuery>>,
    polls: u16,
}

impl Capture {
    pub fn begin(h: &mut dyn HostServices, s: &Session, data: Data, slot: usize) -> Self {
        let text = if s.screen == Screen::Choice {
            s.flow
                .choices
                .iter()
                .map(|(_, line)| line.as_str())
                .collect::<Vec<_>>()
                .join(" / ")
        } else {
            s.flow.text.clone()
        };
        Self {
            data,
            slot,
            preview: Preview {
                caption: text.chars().filter(|c| !c.is_control()).take(64).collect(),
                date: String::new(),
                rgba: Arc::from([]),
            },
            // Only scene, dialogue and choices. Never capture the slot picker,
            // overwrite prompt or a stale notification into the next preview.
            image: h
                .begin_layer_prefix_image(s.client, profile::CANVAS, [100, 0])
                .ok(),
            resizing: false,
            clock: h.begin_civil_time(s.client).ok(),
            polls: 0,
        }
    }
    fn poll(&mut self, h: &mut dyn HostServices, client: ClientId) -> bool {
        if let Some(mut query) = self.clock.take() {
            match query.poll() {
                Ok(CivilTimeState::Pending) => self.clock = Some(query),
                Ok(CivilTimeState::Ready(t)) if t.client == client => {
                    self.preview.date = format!(
                        "{:04}/{:02}/{:02}  {:02}:{:02}:{:02}",
                        t.year, t.month, t.day, t.hour, t.minute, t.second
                    );
                }
                _ => {}
            }
        }
        if let Some(mut job) = self.image.take() {
            match job.poll() {
                Ok(ImageProcessState::Pending) => self.image = Some(job),
                Ok(ImageProcessState::Ready(image)) if !self.resizing => {
                    self.resizing = true;
                    self.image = h
                        .image_metadata(client)
                        .and_then(|service| {
                            service.begin_process(
                                ImageInput::Resource(image),
                                (&br#"[{"kind":"resize","width":128,"height":72}]"#[..]).into(),
                            )
                        })
                        .ok();
                }
                Ok(ImageProcessState::Ready(image)) if image.size() == [128, 72] => {
                    self.preview.rgba = image.rgba();
                }
                _ => {}
            }
        }
        // A missing or stalled capture provider must not prevent saving.
        self.polls += 1;
        (self.image.is_none() && self.clock.is_none()) || self.polls >= 120
    }
}

impl Session {
    pub(super) fn poll_capture(&mut self, h: &mut dyn HostServices, pool: &TaskPool) -> Result<()> {
        let mut pending = self.capture.take().context("missing save capture")?;
        if pending.poll(h, self.client) {
            pending.data.previews[pending.slot] = Some(pending.preview);
            self.write(h, pool, pending.data, Write::Slot(pending.slot))?;
        } else {
            self.capture = Some(pending);
        }
        Ok(())
    }
    // Keep at most eight small publications. Release superseded generations
    // only after the old slot menu has been removed from the live scene.
    pub(super) fn sync_previews(&mut self, h: &mut dyn HostServices) -> Result<()> {
        let open = matches!(self.menu, Some(Menu::Save | Menu::Load));
        for (i, path) in self.thumbnails.iter_mut().enumerate() {
            if !open {
                if let Some(old) = path.take() {
                    h.release_image_resource(self.client, &old)?;
                }
            } else if path.is_none()
                && let Some(p) = &self.data.previews[i]
                && !p.rgba.is_empty()
            {
                let image = RgbaImage::new(self.client, [128, 72], p.rgba.clone())?;
                let asset =
                    h.publish_image_resource(self.client, 0x534b2000 + i as u32, Arc::new(image))?;
                *path = Some(asset.path.relative().to_owned());
            }
        }
        Ok(())
    }
}
