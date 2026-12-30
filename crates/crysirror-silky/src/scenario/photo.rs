//! SYS 29/12 builds the complete surface before scaling, shaking or fading.
//! In the reviewed zero-mode blit (49e67a -> 48b1a0, 48b523..48b554)
//! the native compositor passes RGB 00ff00 as the transparent key. This
//! includes holes inside the coded AKB rectangle, not just its padding.
use super::{
    flow::{Flow, Picture},
    profile::CANVAS,
};
use anyhow::{Context, Result, bail, ensure};
use crysirror_core::{
    image_blend::RgbaBlendState,
    image_processing::{
        ImageCompositeLayer, ImageCompositeMath, ImageInput, ImageJob, ImageProcessState,
    },
    service::HostServices,
    state::ClientId,
};
use std::collections::BTreeMap;

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct Pair(String, Vec<(String, bool)>);
impl Pair {
    fn of(p: &Picture) -> Option<Self> {
        let patches = p
            .overlay
            .iter()
            .chain(&p.overlay2)
            .map(|s| (s.clone(), false))
            .chain(p.alpha_patch.iter().map(|s| (s.clone(), true)))
            .collect::<Vec<_>>();
        (!patches.is_empty()).then(|| Self(p.path.clone(), patches))
    }
    fn input(&self) -> ImageInput {
        let asset = |path: &String| {
            Box::new(ImageInput::Asset {
                path: path.clone(),
                size: CANVAS,
                fingerprint: None,
            })
        };
        let [w, h] = CANVAS.map(|v| v as i32);
        ImageInput::Composite {
            base: asset(&self.0),
            layers: self
                .1
                .iter()
                .map(|(patch, alpha)| ImageCompositeLayer {
                    input: asset(patch),
                    source: [0, 0, w, h],
                    destination: [0, 0],
                    opacity: 255,
                    clip: None,
                    math: if *alpha {
                        ImageCompositeMath::MaskHoldAlphaScalar256
                    } else {
                        ImageCompositeMath::Normalized(RgbaBlendState {
                            source_color_key: Some([0, 255, 0]),
                            ..Default::default()
                        })
                    },
                })
                .collect(),
        }
    }
}

#[derive(Default)]
pub(super) struct Photos {
    ready: BTreeMap<Pair, String>,
    pending: Option<(Pair, ImageJob)>,
}
impl Photos {
    pub fn pending(&self) -> bool {
        self.pending.is_some()
    }
    pub fn asset<'a>(&'a self, p: &'a Picture) -> Result<&'a str> {
        match Pair::of(p) {
            None => Ok(&p.path),
            Some(k) => Ok(self.ready.get(&k).context("unprepared Silky composite")?),
        }
    }
    pub fn prepare(
        &mut self,
        h: &mut dyn HostServices,
        client: ClientId,
        f: &Flow,
    ) -> Result<bool> {
        if let Some((key, mut job)) = self.pending.take() {
            match job.poll()? {
                ImageProcessState::Pending => {
                    self.pending = Some((key, job));
                    return Ok(false);
                }
                ImageProcessState::Failed(e) => bail!("Silky background composition: {e}"),
                ImageProcessState::Ready(image) => {
                    ensure!(image.size() == CANVAS, "unexpected Silky composite extent");
                    let published = h.publish_image_resource(client, 0x534b1000, image)?;
                    self.ready.insert(key, published.path.relative().to_owned());
                }
            }
        }
        for picture in std::iter::once(&f.bg).chain(f.previous.iter()) {
            if let Some(key) = Pair::of(picture)
                && !self.ready.contains_key(&key)
            {
                let job = h
                    .image_metadata(client)?
                    .begin_process(key.input(), (&b"[]"[..]).into())?;
                self.pending = Some((key, job));
                return Ok(false);
            }
        }
        Ok(true)
    }
    // Submit replacement layers before relinquishing their predecessors.
    pub fn retire(&mut self, h: &mut dyn HostServices, client: ClientId, f: &Flow) -> Result<()> {
        let active = [Pair::of(&f.bg), f.previous.as_ref().and_then(Pair::of)];
        for (_, path) in self
            .ready
            .extract_if(.., |k, _| !active.iter().flatten().any(|v| v == k))
        {
            h.release_image_resource(client, &path)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn patch_slots_follow_display_order_and_keep_the_alpha_copy_distinct() {
        let mut pic = Picture {
            path: "base".into(),
            overlay2: Some("second".into()),
            ..Default::default()
        };
        let one = Pair::of(&pic).unwrap();
        pic.overlay = Some("first".into());
        let both = Pair::of(&pic).unwrap();
        assert_ne!(one, both);
        let ImageInput::Composite { layers, .. } = both.input() else {
            panic!()
        };
        assert_eq!(layers.len(), 2);
        for (layer, name) in layers.iter().zip(["first", "second"]) {
            assert!(matches!(layer.input.as_ref(), ImageInput::Asset { path, .. } if path == name));
            let ImageCompositeMath::Normalized(state) = layer.math else {
                panic!()
            };
            assert_eq!(state.source_color_key, Some([0, 255, 0]));
        }
        pic.overlay = None;
        pic.alpha_patch = pic.overlay2.take();
        let alpha = Pair::of(&pic).unwrap();
        assert_ne!(alpha, one);
        let ImageInput::Composite { layers, .. } = alpha.input() else {
            panic!()
        };
        assert_eq!(layers.len(), 1);
        assert!(matches!(
            layers[0].math,
            ImageCompositeMath::MaskHoldAlphaScalar256
        ));
    }

    #[test]
    fn key_applies_to_the_patch_only_before_the_surface_is_transformed() {
        let mut pic = Picture {
            path: "base".into(),
            zoom: 200,
            offset: [0, -700],
            ..Default::default()
        };
        assert!(Pair::of(&pic).is_none());
        pic.overlay = Some("patch".into());
        let ImageInput::Composite { base, layers } = Pair::of(&pic).unwrap().input() else {
            panic!()
        };
        assert!(matches!(*base,ImageInput::Asset{ref path,..} if path=="base"));
        assert_eq!(layers.len(), 1);
        let layer = &layers[0];
        assert!(matches!(layer.input.as_ref(), ImageInput::Asset{path,..} if path=="patch"));
        assert_eq!(layer.source, [0, 0, 1280, 720]);
        assert_eq!(layer.destination, [0, 0]);
        let ImageCompositeMath::Normalized(state) = layer.math else {
            panic!()
        };
        assert_eq!(state.source_color_key, Some([0, 255, 0]));
        assert!(!state.source_color_key_invert);
        assert!(Photos::default().asset(&pic).is_err());
    }
}
