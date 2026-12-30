// SPDX-License-Identifier: MPL-2.0
//! SCR references the entire AN00 sequence. Let the shared archive reader
//! retain the original source and decode only the selected picture on demand.
use super::*;
use crysirror_core::service::AssetReader;
use crysirror_resource::{ArchiveMount, DecodeContext, io::read_exact_at};

pub(super) type Item = (String, [i32; 4], u8);
#[derive(Default)]
pub(super) struct Scene {
    pub shake: i32,
    pub items: Vec<Item>,
    pub animations: Vec<Sequence>,
    pub mounts: Vec<(String, ArchiveMount)>,
}
pub(super) struct Sequence {
    pub layer: usize,
    pub target: u16,
    frames: Vec<(String, [i32; 4])>,
    ends: Vec<(u64, usize)>,
    cycle: u64,
    start: u64,
}
impl Sequence {
    pub fn start(&mut self, now: u64) {
        self.start = now;
    }
    pub fn ticks(&self, now: u64) -> u64 {
        now.saturating_sub(self.start).saturating_mul(60) / 1000
    }
    pub fn duration(&self) -> u64 {
        self.cycle
    }
    pub fn frame(&self, now: u64) -> &(String, [i32; 4]) {
        let tick = self.ticks(now) % self.cycle;
        let i = self.ends.partition_point(|&(end, _)| end <= tick);
        &self.frames[self.ends[i].1]
    }
}
fn timeline(b: &[u8], frames: usize) -> Result<(Vec<(u64, usize)>, u64)> {
    let mut ends = Vec::new();
    let mut total = 0;
    ensure!(b.len() % 4 == 0, "truncated AN00 timing");
    for row in b.chunks_exact(4) {
        let frame = word(row, 2)? as usize;
        ensure!(frame < frames, "AN00 picture index");
        total += u64::from(word(row, 0)?);
        ends.push((total, frame));
    }
    ensure!(total > 0, "empty AN00 cycle");
    Ok((ends, total))
}
impl Scene {
    pub fn animation(
        &mut self,
        id: ClientId,
        src: Arc<dyn AssetReader>,
        root: String,
        pos: [i32; 2],
        alpha: u8,
        target: u16,
    ) -> Result<()> {
        let mut header = [0; 24];
        read_exact_at(src.as_ref(), 0, &mut header)?;
        ensure!(
            &header[..4] == b"AN00" && word(&header, 22)? == 1,
            "unsupported animation header"
        );
        let x = pos[0]
            .checked_add(long(&header, 4)?)
            .context("animation x")?;
        let y = pos[1]
            .checked_add(long(&header, 8)?)
            .context("animation y")?;
        let n = word(&header, 20)? as usize;
        let mut timing = vec![0; 4 * n];
        read_exact_at(src.as_ref(), 24, &mut timing)?;
        let format = crysirror_formats_arc::legacy_archive("kaguya/an00").context("AN00 reader")?;
        let cx = DecodeContext::new(id);
        let archive = format.open(src, &cx)?;
        let (ends, cycle) = timeline(&timing, archive.entries().len())?;
        let mut frames = vec![];
        for e in archive.entries() {
            let val = |field: &str| -> Result<i32> {
                Ok(u32::try_from(e.metadata[field].as_u64().context("picture field")?)? as i32)
            };
            let (w, h) = (val("width")?, val("height")?);
            ensure!(
                (1..=8192).contains(&w) && (1..=8192).contains(&h),
                "invalid AN00 dimensions"
            );
            let rect = [
                x.checked_add(val("x")?).context("frame x")?,
                y.checked_add(val("y")?).context("frame y")?,
                w,
                h,
            ];
            frames.push((format!("{root}/{}", e.path), rect));
        }
        let sequence = Sequence {
            layer: self.items.len(),
            target,
            frames,
            ends,
            cycle,
            start: 0,
        };
        let (path, rect) = sequence.frame(0);
        self.items.push((path.clone(), *rect, alpha));
        self.animations.push(sequence);
        self.mounts.push((root, ArchiveMount::new(archive, cx)?));
        Ok(())
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn an00_cycles_at_the_end_of_each_hold() {
        let (ends, cycle) = timeline(&[2, 0, 0, 0, 1, 0, 1, 0], 2).unwrap();
        let anim = Sequence {
            layer: 0,
            target: 3,
            frames: vec![("a".into(), [0; 4]), ("b".into(), [0; 4])],
            ends,
            cycle,
            start: 100,
        };
        assert_eq!(anim.frame(133).0, "a");
        assert_eq!(anim.frame(134).0, "b");
        assert_eq!(anim.frame(150).0, "a");
        assert!(timeline(&[1, 0, 2, 0], 2).is_err());
        assert!(timeline(&[0, 0, 0, 0], 1).is_err());
    }
}
