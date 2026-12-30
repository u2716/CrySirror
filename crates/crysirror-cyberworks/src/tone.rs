// SPDX-License-Identifier: MPL-2.0
//! M#164 (45C5F0, 440B70) reads the red, green, and blue ramps from
//! consecutive runs of 256 source pixels. The shared renderer consumes a
//! single lookup row. Keep conversion of this native table in the adapter.
use super::*;
use crysirror_core::image_processing::RgbaImage;
use crysirror_resource::io::read_all_checked;

#[derive(Clone)]
pub(super) struct Tone {
    pub(super) source: i32,
    path: String,
}
fn row(pixels: &[u8]) -> Result<Arc<[u8]>> {
    ensure!(pixels.len() == 3 * 256 * 4, "expected 768 tone samples");
    let mut out = vec![255; 256 * 4];
    for (i, sample) in out.as_chunks_mut::<4>().0.iter_mut().enumerate() {
        for channel in 0..3 {
            sample[channel] = pixels[4 * (i + 256 * channel) + channel];
        }
    }
    Ok(out.into())
}

impl Player {
    pub(super) fn select_tone(&mut self, h: &mut dyn HostServices, source: i32) -> Result<()> {
        if source == -1 {
            return self.stage.replace_tone(h, self.id, None);
        }
        if self.stage.tone.as_ref().is_some_and(|t| t.source == source) {
            return Ok(());
        }
        let root = self.config.picture_root()?.to_owned();
        let member = stage::picture_id(&self.picture_ids, source)?;
        let storage = h.storage(self.id)?;
        let client = self.id;
        self.state = State::Tone(
            source,
            self.pool.spawn(move |cancel| {
                let (path, [w, height]) = stage::picture(storage.as_ref(), &root, member)?;
                ensure!(
                    w * height == 768,
                    "unsupported tone table dimensions {w}x{height}"
                );
                let path = VfsPath::new(Mount::Asset, &path)?;
                let bytes =
                    read_all_checked(storage.open_asset(&path)?.as_ref(), 1 << 20, &|| {
                        cancel.check()
                    })?;
                let decoded = crysirror_image::decode_standard(&bytes)?;
                cancel.check()?;
                Ok(Arc::new(RgbaImage::new(
                    client,
                    [256, 1],
                    row(&decoded.rgba)?,
                )?))
            })?,
        );
        Ok(())
    }
}

impl stage::Stage {
    pub(super) fn filter(&self) -> Option<serde_json::Value> {
        self.tone
            .as_ref()
            .map(|tone| json!({"tone_curve":{"asset":tone.path}}))
    }
    pub(super) fn publish_tone(
        &mut self,
        h: &mut dyn HostServices,
        id: ClientId,
        source: i32,
        image: Arc<RgbaImage>,
    ) -> Result<()> {
        let path = h
            .publish_image_resource(id, 0x4000_0000, image)?
            .path
            .relative()
            .to_owned();
        self.replace_tone(h, id, Some(Tone { source, path }))
    }
    pub(super) fn replace_tone(
        &mut self,
        h: &mut dyn HostServices,
        id: ClientId,
        tone: Option<Tone>,
    ) -> Result<()> {
        let previous = std::mem::replace(&mut self.tone, tone);
        let filter = self.filter();
        let ops = self
            .visible
            .keys()
            .map(|slot| json!({"op":"set_filter","id":slot+1,"filter":filter}))
            .collect();
        if let Err(error) = stage::submit(h, id, ops) {
            if let Some(rejected) = std::mem::replace(&mut self.tone, previous) {
                let _ = h.release_image_resource(id, &rejected.path);
            }
            return Err(error);
        }
        if let Some(old) = previous {
            h.release_image_resource(id, &old.path)?;
        }
        Ok(())
    }
}

#[cfg(test)]
#[test]
fn tone_table_keeps_channel_order_and_uses_opaque_output() -> Result<()> {
    let mut input = vec![0; 256 * 3 * 4];
    for i in 0..256 {
        input[i * 4] = i as u8;
        input[(256 + i) * 4 + 1] = 252;
        input[(512 + i) * 4 + 2] = 255 - i as u8;
    }
    let table = row(&input)?;
    assert_eq!(&table[100..104], &[25, 252, 230, 255]);
    assert!(row(&input[4..]).is_err());
    Ok(())
}
