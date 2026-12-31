// SPDX-License-Identifier: MPL-2.0
use super::*;
use crysirror_core::{
    image_processing::{ImageJob, ImageProcessState},
    service::HostServices,
    state::ClientId,
};

#[derive(Default)]
pub(super) struct Feedback {
    intensity: Option<i32>,
    first: bool,
    fade: Option<(i32, i32, i32)>,
    history: Option<String>,
    pending: Option<ImageJob>,
}
impl Feedback {
    pub(super) fn begin(&mut self, strength: i32) {
        self.intensity = Some(strength);
        self.fade = None;
        self.first = true;
    }
    pub(super) fn end(&mut self, n: i32) {
        if n <= 0 {
            self.intensity = None;
            self.fade = None;
        } else if let Some(start) = self.intensity {
            self.fade = Some((start, n, 0));
        }
    }
    pub(super) fn tick(&mut self) -> bool {
        if let Some((from, n, t)) = self.fade {
            if t + 1 >= n {
                self.end(0);
            } else {
                self.fade = Some((from, n, t + 1));
                self.intensity = Some(from - ((from as i64 * (t + 1) as i64) / (n as i64)) as i32);
            }
            return true;
        }
        self.intensity.is_some()
    }
    // CMotionBlur3D::Draw 5B6FCC: the previous *composite* is drawn
    // once or three times, then the resulting backbuffer becomes history.
    fn compose(&self, out: &mut Layers, size: [u32; 2]) {
        // Message boxes, text and choice rows are part of the player UI.
        // Keep them outside the scene camera both on screen and when
        // recording its feedback target (as with the bust-up manager).
        for (_, layer) in out.range_mut(1500..89999) {
            if let Some(z @ 1500..=3001) = layer["order"][0].as_i64() {
                layer["order"][0] = json!(65536 + z);
            }
        }
        if self.first {
            return;
        }
        let (Some(v), Some(asset)) = (self.intensity, &self.history) else {
            return;
        };
        let (count, a) = if v >= 128 { (3, v / 2) } else { (1, v) };
        for i in 0..count {
            let id = 860000u32 + i;
            out.insert(id,json!({"id":id,"order":[65535,id],"rect":[0,0,size[0],size[1]],"paint":{"kind":"image","asset":asset,"tint":[255,255,255,a]}}));
        }
    }
}
impl Effects {
    pub(crate) fn capture_pending(&self) -> bool {
        self.feedback.pending.is_some()
    }
    pub(crate) fn blurring(&self) -> bool {
        self.feedback.intensity.is_some() || self.feedback.pending.is_some()
    }
    pub(crate) fn discard_blur(&mut self, retire: &mut Vec<String>) {
        retire.extend(self.feedback.history.take());
        self.feedback = Feedback::default();
    }
    pub(crate) fn poll(
        &mut self,
        h: &mut dyn HostServices,
        id: ClientId,
        retire: &mut Vec<String>,
    ) -> Result<bool> {
        let f = &mut self.feedback;
        if let Some(job) = &mut f.pending {
            match job.poll()? {
                ImageProcessState::Pending => return Ok(false),
                ImageProcessState::Failed(e) => anyhow::bail!("Neko motion blur capture: {e}"),
                ImageProcessState::Ready(img) => {
                    let [w, height] = img.size();
                    let path = h
                        .upload_rgba_lease(id, 0x54400000, w, height, img.rgba())?
                        .relative()
                        .to_owned();
                    if let Some(old) = f.history.replace(path.clone())
                        && old != path
                    {
                        retire.push(old);
                    }
                    f.pending = None;
                }
            }
        }
        Ok(true)
    }
    pub(crate) fn blur(
        &mut self,
        h: &mut dyn HostServices,
        id: ClientId,
        out: &mut Layers,
        size: [u32; 2],
        retire: &mut Vec<String>,
    ) -> Result<()> {
        let f = &mut self.feedback;
        if f.intensity.is_none() {
            retire.extend(f.history.take());
            return Ok(());
        }
        if f.first {
            retire.extend(f.history.take());
        }
        f.compose(out, size);
        f.first = false;
        let cmds = out
            .values()
            .filter(|l| l["order"][0].as_i64().is_some_and(|z| z <= 65535))
            .map(|l| json!({"op":"put","layer":l}))
            .collect::<Vec<_>>();
        if cmds.is_empty() {
            retire.extend(f.history.take());
        } else {
            f.pending = Some(h.begin_detached_layers_image(
                id,
                size,
                [i32::MAX; 2],
                &serde_json::to_vec(&cmds)?,
            )?);
        }
        Ok(())
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn composite_threshold_and_fade() {
        let mut f = Feedback::default();
        f.history = Some("prev".into());
        f.begin(129);
        let mut out = Layers::default();
        f.compose(&mut out, [320, 200]);
        assert!(out.is_empty());
        out.insert(1502, json!({"order":[1502,1502]}));
        f.compose(&mut out, [320, 200]);
        assert!(out.remove(&1502).unwrap()["order"][0].as_u64().unwrap() > 65535);
        f.first = false;
        f.compose(&mut out, [320, 200]);
        assert_eq!(out.len(), 3);
        assert_eq!(out[&860002]["paint"]["tint"][3], 64);
        f.end(3);
        f.tick();
        out.clear();
        f.compose(&mut out, [320, 200]);
        assert_eq!(out.len(), 1);
        assert_eq!(out[&860000]["paint"]["tint"][3], 86);
        f.tick();
        f.tick();
        assert!(f.intensity.is_none());
    }
}
