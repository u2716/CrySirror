// SPDX-License-Identifier: MPL-2.0
//! 459670 starts the 46E040 screenshot worker. Capture the owned scene
//! before resuming the script, then encode and atomically publish on a
//! worker. Keep screenshots under the client save mount on every platform.
use super::*;
use crysirror_core::image_processing::ImageProcessState;
impl Player {
    pub(super) fn begin_capture(&mut self, h: &mut dyn HostServices) -> Result<()> {
        self.state = State::Capture(h.begin_layer_prefix_image_over(
            self.id,
            self.config.canvas,
            [4, 0],
            [0, 0, 0, 255],
        )?);
        Ok(())
    }
    pub(super) fn poll_capture(&mut self, h: &mut dyn HostServices) -> Result<()> {
        let State::Capture(job) = &mut self.state else {
            bail!("invalid capture state")
        };
        let image = match job.poll()? {
            ImageProcessState::Pending => return Ok(()),
            ImageProcessState::Failed(error) => bail!("screen capture: {error}"),
            ImageProcessState::Ready(image) => image,
        };
        ensure!(
            image.client() == self.id && image.size() == self.config.canvas,
            "incorrect capture owner or size"
        );
        let store = h.storage(self.id)?;
        let timestamp = h.now_ms();
        self.state = State::Writing(self.pool.spawn(move |cancel| {
            cancel.check()?;
            let [w, height] = image.size();
            let data = crysirror_image::encode_png_pixels(w, height, &image.rgba())?;
            // Millisecond clocks can restart across runs. Keep old shots.
            for suffix in 0..1024 {
                let path =
                    VfsPath::new(Mount::Save, &format!("cyberworks-{timestamp}-{suffix}.png"))?;
                cancel.check()?;
                if !store.exists(&path) {
                    store.write_atomic(&path, &data)?;
                    return Ok(());
                }
            }
            bail!("screenshot name limit")
        })?);
        Ok(())
    }
}
