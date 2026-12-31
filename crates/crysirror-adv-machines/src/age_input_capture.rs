// SPDX-License-Identifier: MPL-2.0
//! SYS4422 0x407ce0 / 0x486320. Capture the presented frame on a host
//! fence and encode it on the owner pool. Keep files in the client's Save
//! capability; the guest's Desktop and absolute SaveBMPPath are not mounts.
use super::*;
use crysirror_core::image_processing::{ImageJob, ImageProcessState};
use crysirror_image::bmp_encode::{BmpDepth, encode_bmp};
use crysirror_tasks::{Task, TaskPool};
use std::collections::VecDeque;

impl Display {
    pub(crate) fn allow_screenshot(&self, keys: u64) -> bool {
        keys & b::F1 != 0 && self.controller.system_key_mask & 1 == 0
    }
}

#[derive(Default)]
pub(crate) struct Screenshots {
    next: u32,
    pending: VecDeque<ImageJob>,
    writing: Option<Task<u32>>,
}

fn bmp([w, h]: [u32; 2], rgba: &[u8]) -> Result<Vec<u8>> {
    let mut bytes = encode_bmp(w, h, rgba, BmpDepth::Bgr24)?;
    // Native's bfSize counts everything after the 14-byte BITMAPFILEHEADER.
    let size = u32::try_from(bytes.len() - 14)?;
    bytes[2..6].copy_from_slice(&size.to_le_bytes());
    Ok(bytes)
}

fn store(
    fs: &dyn ClientStorage,
    mut next: u32,
    bytes: &[u8],
    mut check: impl FnMut() -> Result<()>,
) -> Result<u32> {
    while next < 1_000_000 {
        check()?;
        let name = VfsPath::new(Mount::Save, &format!("CG{next:06}.BMP"))?;
        next += 1;
        if fs.create_file_new(&name)? {
            if let Err(e) = fs.write_atomic(&name, bytes) {
                let _ = fs.remove(&name);
                return Err(e.into());
            }
            break;
        }
    }
    Ok(next)
}

impl Screenshots {
    pub(crate) fn tick(
        &mut self,
        host: &mut dyn HostServices,
        id: ClientId,
        pool: Option<&TaskPool>,
        requested: bool,
    ) -> Result<()> {
        if requested && self.pending.len() < 4 && self.next < 1_000_000 {
            match host.begin_frame_capture(id) {
                Ok(job) => self.pending.push_back(job),
                Err(e) => eprintln!("AGE F1 capture unavailable: {e}"),
            }
        }
        if let Some(task) = &mut self.writing {
            match task.try_take() {
                Ok(None) => return Ok(()),
                Ok(Some(next)) => self.next = next,
                Err(e) => eprintln!("AGE F1 write failed: {e}"),
            }
            self.writing = None;
        }
        let Some(job) = self.pending.front_mut() else {
            return Ok(());
        };
        let image = match job.poll() {
            Ok(ImageProcessState::Pending) => return Ok(()),
            Ok(ImageProcessState::Ready(image)) => image,
            Ok(ImageProcessState::Failed(reason)) => {
                self.pending.pop_front();
                eprintln!("AGE F1 capture failed: {reason}");
                return Ok(());
            }
            Err(e) => {
                self.pending.pop_front();
                eprintln!("AGE F1 capture failed: {e}");
                return Ok(());
            }
        };
        self.pending.pop_front();
        ensure!(image.client() == id, "foreign AGE screenshot");
        let next = self.next;
        // The native screenshot command never interrupts a running script
        // on capture/storage failure. Keep the reason in diagnostics.
        let writing = (|| -> Result<Task<u32>> {
            let fs = host.storage(id)?;
            pool.context("AGE screenshot worker unavailable")?
                .spawn(move |cancel| {
                    cancel.check()?;
                    let bytes = bmp(image.size(), &image.rgba())?;
                    store(&*fs, next, &bytes, || cancel.check())
                })
        })();
        match writing {
            Ok(job) => self.writing = Some(job),
            Err(e) => eprintln!("AGE F1 storage unavailable: {e}"),
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crysirror_core::Result as IoResult;
    use std::sync::Mutex;

    #[derive(Default)]
    struct Files(Mutex<BTreeMap<VfsPath, Vec<u8>>>);

    impl ClientStorage for Files {
        fn read(&self, path: &VfsPath) -> IoResult<Vec<u8>> {
            self.0
                .lock()
                .unwrap()
                .get(path)
                .cloned()
                .ok_or(Error::NotFound)
        }
        fn create_file_new(&self, path: &VfsPath) -> IoResult<bool> {
            assert_eq!(path.mount(), Mount::Save);
            let mut files = self.0.lock().unwrap();
            if files.contains_key(path) {
                return Ok(false);
            }
            files.insert(path.clone(), Vec::new());
            Ok(true)
        }
        fn write_atomic(&self, path: &VfsPath, data: &[u8]) -> IoResult<()> {
            self.0.lock().unwrap().insert(path.clone(), data.to_vec());
            Ok(())
        }
        fn remove(&self, path: &VfsPath) -> IoResult<()> {
            self.0.lock().unwrap().remove(path);
            Ok(())
        }
        fn list(&self, _: Mount, _: &str) -> IoResult<Vec<String>> {
            Err(Error::Unsupported("list"))
        }
    }

    #[test]
    fn f1_bmp_is_bottom_up_bgr_and_advances_past_existing_names() -> Result<()> {
        let data = bmp([1, 2], &[1, 2, 3, 255, 4, 5, 6, 0])?;
        assert_eq!(&data[..2], b"BM");
        assert_eq!(word(&data, 2)?, 48);
        assert_eq!(&data[54..], &[6, 5, 4, 0, 3, 2, 1, 0]);
        let files = Files::default();
        let old = VfsPath::new(Mount::Save, "CG000000.BMP")?;
        files.write_atomic(&old, b"keep")?;
        let next = store(&files, 0, &data, || Ok(()))?;
        assert_eq!(next, 2);
        assert_eq!(files.read(&old)?, b"keep");
        assert_eq!(
            files.read(&VfsPath::new(Mount::Save, "CG000001.BMP")?)?,
            data
        );
        assert_eq!(store(&files, 1_000_000, &data, || Ok(()))?, 1_000_000);
        assert_eq!(files.0.lock().unwrap().len(), 2);
        Ok(())
    }
}
