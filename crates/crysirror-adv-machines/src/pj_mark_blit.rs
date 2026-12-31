// SPDX-License-Identifier: MPL-2.0
//! ANM1 41/42 need a retained destination. Ordinary 6/24 animations
//! still use the direct atlas path and do not decode another copy.
use super::*;
use crate::agf::Bitmap;
use crysirror_core::image_processing::{ImageInput, ImageJob, ImageProcessState};
use crysirror_core::service::HostServices;

const MAX_PIXELS: usize = 4 << 20;
const MARK_LAYER: u32 = 159999;

#[derive(Clone, Serialize, Deserialize)]
pub(super) struct Raster {
    slot: usize,
    images: Vec<Bitmap>,
    target: Option<([i32; 2], Bitmap)>,
}

impl Raster {
    pub(super) fn reset(&mut self) {
        self.target = None;
    }
    pub(super) fn valid(&self, images: &[(String, [i32; 2])]) -> bool {
        self.slot < 2
            && self.images.len() == images.len()
            && self.images.len() <= 16
            && self
                .images
                .iter()
                .zip(images)
                .all(|(src, (_, size))| src.valid() && src.size == size.map(|v| v as u32))
            && self.images.iter().map(|s| s.rgba.len()).sum::<usize>() <= MAX_PIXELS * 4
            && self.target.as_ref().is_none_or(|(at, b)| {
                at.iter().all(|n| n.unsigned_abs() <= 16384)
                    && b.valid()
                    && b.rgba.len() <= MAX_PIXELS * 4
            })
    }

    fn stamp(&mut self, id: usize, [x, y, w, h, u, v]: [i32; 6], mode: u8) -> Result<()> {
        let image = self.images.get(id).context("missing ANM1 source pixels")?;
        let [sw, sh] = image.size.map(|v| v as i32);
        ensure!(
            mode <= 12 && w > 0 && h > 0 && u >= 0 && v >= 0 && w <= sw - u && h <= sh - v,
            "invalid ANM1 source or blend"
        );
        if self.target.is_none() {
            // No implicit clear colour is established for an unbound mark.
            // Take its initialized extent from the first full copy only.
            ensure!(mode == 9, "ANM1 blend requires an initialized destination");
            ensure!(
                w as usize * h as usize <= MAX_PIXELS,
                "oversized ANM1 destination"
            );
            self.target = Some((
                [x, y],
                Bitmap {
                    size: [w as u32, h as u32],
                    rgba: vec![0u8; w as usize * h as usize * 4].into(),
                },
            ));
        }
        let ([ox, oy], target) = self.target.as_mut().unwrap();
        let [tw, th] = target.size.map(|n| n as i32);
        let dx = x - *ox;
        let dy = y - *oy;
        ensure!(
            dx >= 0 && dy >= 0 && w <= tw - dx && h <= th - dy,
            "ANM1 blit outside initialized destination"
        );
        let pixels = Arc::make_mut(&mut target.rgba);
        let bytes = w as usize * 4;
        for j in 0..h {
            let i = ((v + j) * sw + u) as usize * 4;
            let o = ((dy + j) * tw + dx) as usize * 4;
            let src = &image.rgba[i..i + bytes];
            let dst = &mut pixels[o..o + bytes];
            if mode == 9 {
                dst.copy_from_slice(src);
            } else {
                // 41FBBB and 41FC02 -> 434610 -> 4440F0 -> 440F80.
                // The last operand is the 441908 table index, not opacity.
                for (d, s) in dst.chunks_exact_mut(4).zip(src.chunks_exact(4)) {
                    crate::pajamas::graphic::blend::pixel(d, s, mode);
                }
            }
        }
        Ok(())
    }

    pub(super) fn draw(&self, layers: &mut Layers, origin: [i32; 2]) {
        let Some(([x, y], image)) = &self.target else {
            return;
        };
        let [w, h] = image.size;
        layers.insert(
            MARK_LAYER,
            serde_json::json!({
                "id":MARK_LAYER,"order":[51000,0],"rect":[origin[0]+x,origin[1]+y,w,h],
                "paint":{"kind":"image","pj_mark_slot":self.slot}
            }),
        );
    }
}

impl Mark {
    pub(crate) fn needs_blits(&self) -> bool {
        self.code.iter().any(|s| matches!(s, Step::Composite(..)))
    }
    pub(super) fn stamp(&mut self, id: usize, r: [i32; 6], mode: u8) -> Result<()> {
        self.raster
            .as_mut()
            .context("ANM1 raster must be prepared before dispatch")?
            .stamp(id, r, mode)?;
        self.current = Some(self.next);
        Ok(())
    }
}

pub(crate) struct BlitJob {
    id: usize,
    mark: Option<Mark>,
    images: Vec<Bitmap>,
    job: ImageJob,
}
impl BlitJob {
    fn begin(
        image: &(String, [i32; 2]),
        h: &mut dyn HostServices,
        client: ClientId,
    ) -> Result<ImageJob> {
        let input = ImageInput::Asset {
            path: image.0.clone(),
            size: image.1.map(|n| n as u32),
            fingerprint: None,
        };
        Ok(h.image_metadata(client)?
            .begin_process(input, Arc::from(&b"[]"[..]))?)
    }
    pub(crate) fn new(
        id: usize,
        mark: Mark,
        h: &mut dyn HostServices,
        client: ClientId,
    ) -> Result<Self> {
        ensure!(
            id < 2
                && mark.valid()
                && mark.needs_blits()
                && mark.bound.is_none()
                && mark.images.len() <= 16,
            "invalid ANM1 raster"
        );
        let pixels = mark
            .images
            .iter()
            .map(|(_, s)| s[0] as usize * s[1] as usize)
            .sum::<usize>();
        ensure!(pixels <= MAX_PIXELS, "ANM1 source budget exceeded");
        let job = Self::begin(mark.images.first().context("no ANM1 images")?, h, client)?;
        Ok(Self {
            id,
            mark: Some(mark),
            images: Vec::new(),
            job,
        })
    }
    pub(crate) fn poll(
        &mut self,
        h: &mut dyn HostServices,
        client: ClientId,
    ) -> Result<Option<(usize, Mark)>> {
        let mark = self.mark.as_ref().context("finished ANM1 image job")?;
        let src = match self.job.poll()? {
            ImageProcessState::Pending => return Ok(None),
            ImageProcessState::Failed(msg) => anyhow::bail!("ANM1 image decode: {msg}"),
            ImageProcessState::Ready(src) => src,
        };
        let image = Bitmap {
            size: src.size(),
            rgba: src.rgba(),
        };
        ensure!(
            image.valid() && image.size == mark.images[self.images.len()].1.map(|n| n as u32),
            "invalid ANM1 image decode"
        );
        self.images.push(image);
        if let Some(next) = mark.images.get(self.images.len()) {
            self.job = Self::begin(next, h, client)?;
            return Ok(None);
        }
        let mut mark = self.mark.take().unwrap();
        mark.raster = Some(Box::new(Raster {
            slot: self.id,
            images: std::mem::take(&mut self.images),
            target: None,
        }));
        Ok(Some((self.id, mark)))
    }
}

pub(crate) fn publish_blit(
    marks: &[Option<Mark>; 2],
    layers: &mut Layers,
    h: &mut dyn HostServices,
    client: ClientId,
    lease: &mut Option<(String, Arc<[u8]>)>,
    retire: &mut Vec<String>,
) -> Result<()> {
    let target = layers
        .get_mut(&MARK_LAYER)
        .and_then(|l| l["paint"].as_object_mut())
        .and_then(|p| p.remove("pj_mark_slot"));
    let Some(slot) = target else {
        if let Some((path, _)) = lease.take() {
            retire.push(path);
        }
        return Ok(());
    };
    let slot = slot.as_u64().context("bad ANM1 slot")? as usize;
    let (_, image) = marks
        .get(slot)
        .and_then(Option::as_ref)
        .and_then(|m| m.raster.as_ref())
        .and_then(|r| r.target.as_ref())
        .context("missing ANM1 destination")?;
    if lease
        .as_ref()
        .is_none_or(|(_, bytes)| !Arc::ptr_eq(&image.rgba, bytes))
    {
        let [w, ht] = image.size;
        let path = h
            .upload_rgba_lease(client, 0x57000000 + slot as u32, w, ht, image.rgba.clone())?
            .relative()
            .to_owned();
        if let Some((old, _)) = lease.replace((path.clone(), image.rgba.clone()))
            && old != path
        {
            retire.push(old);
        }
    }
    layers.get_mut(&MARK_LAYER).unwrap()["paint"]["asset"] =
        serde_json::json!(lease.as_ref().unwrap().0);
    Ok(())
}

#[cfg(test)]
#[path = "pj_mark_blit_tests.rs"]
mod tests;
