// SPDX-License-Identifier: MPL-2.0
//! SPM VER-2.00 frame geometry and motion directory. Parts refer to texture slots in
//! the following directory. The shared layer renderer applies the crop.
use anyhow::{Context, Result, ensure};

#[derive(Debug)]
pub(crate) struct Part {
    pub rect: [i32; 4],
    pub source: [u32; 4],
    pub texture: usize,
    pub alpha: f32,
}
#[derive(Debug)]
pub(crate) struct Sheet {
    pub frames: Vec<Vec<Part>>,
    pub files: Vec<Vec<u8>>,
    motions: Vec<Vec<(u64, usize)>>,
}

impl Sheet {
    // 0x47b530 selects an action, 0x41afb0 resolves its current frame.
    pub fn sample(&self, action: i32, ticks: u64) -> Result<(i32, u64)> {
        if self.motions.is_empty() {
            ensure!(
                (action as usize) < self.frames.len(),
                "invalid raw SPM frame"
            );
            return Ok((action, 1));
        }
        let entries = self
            .motions
            .get(action as usize)
            .context("unknown SPM action")?;
        let period = entries.last().context("empty SPM action")?.0;
        let phase = ticks % period;
        let index = entries.partition_point(|&(end, _)| end <= phase);
        let frame = entries[index].1;
        ensure!(
            frame < self.frames.len(),
            "SPM action {action} references absent frame {frame}"
        );
        Ok((frame as i32, period))
    }
}

fn directory(p: &mut &[u8]) -> Result<Vec<Vec<(u64, usize)>>> {
    ensure!(super::count(p)? == 1, "unsupported SPM motion banks");
    let n = super::count(p)?;
    ensure!(n <= 65536 && n <= p.len() / 13, "invalid SPM action count");
    let mut actions = Vec::with_capacity(n);
    for _ in 0..n {
        let len = p
            .iter()
            .position(|b| *b == 0)
            .context("unterminated SPM action")?;
        *p = &p[len + 1..];
        let k = super::count(p)?;
        p.split_off(..8).context("short SPM action attributes")?;
        ensure!(
            k <= 65536 && k <= p.len() / 8,
            "invalid SPM sequence length"
        );
        let mut entries = Vec::with_capacity(k);
        let mut ticks = 0u64;
        for _ in 0..k {
            // 0x529b40 adds one tick to each encoded delay.
            ticks += super::count(p)? as u64 + 1;
            entries.push((ticks, super::count(p)?));
        }
        actions.push(entries);
    }
    Ok(actions)
}

pub(crate) fn parse(bytes: &[u8]) -> Result<Sheet> {
    let mut p = bytes
        .strip_prefix(b"SPM VER-2.00\0")
        .context("unsupported NeXAS SPM version")?;
    let count = super::count(&mut p)?;
    ensure!(
        (1..=65536).contains(&count) && count <= p.len() / 44,
        "invalid SPM frame count"
    );
    let mut frames = Vec::with_capacity(count);
    for _ in 0..count {
        let n = super::count(&mut p)?;
        p = p.get(36..).context("short SPM frame")?;
        let regions = super::count(&mut p)?;
        ensure!(regions <= p.len() / 28, "short SPM region array");
        p = &p[regions * 28..];
        ensure!(n <= 4096 && n <= p.len() / 56, "invalid SPM part count");
        let mut parts = Vec::with_capacity(n);
        for _ in 0..n {
            let raw = p.split_off(..56).context("short SPM part")?;
            let v = |i: usize| i32::from_le_bytes(raw[4 * i..4 * i + 4].try_into().unwrap());
            let (x, y, w, h) = (v(1), v(2), v(5), v(6));
            ensure!(
                w > 0 && h > 0 && x.checked_add(w) == Some(v(3)) && y.checked_add(h) == Some(v(4)),
                "invalid SPM rectangle"
            );
            ensure!(
                v(7) >= 0 && v(8) >= 0 && v(9) > v(7) && v(10) > v(8),
                "invalid SPM crop"
            );
            ensure!(
                (0..=256).contains(&v(12)) && v(13) == 0,
                "unsupported SPM part attributes"
            );
            parts.push(Part {
                rect: [x, y, w, h],
                source: [v(7) as u32, v(8) as u32, v(9) as u32, v(10) as u32],
                texture: usize::try_from(v(0))?,
                alpha: v(12) as f32 / 256.,
            });
        }
        frames.push(parts);
    }
    let n = super::count(&mut p)?;
    ensure!((1..=4096).contains(&n), "invalid SPM texture count");
    let mut files = Vec::with_capacity(n);
    for _ in 0..n {
        let end = p
            .iter()
            .position(|b| *b == 0)
            .context("unterminated SPM filename")?;
        ensure!(end > 0 && end <= 1024, "invalid SPM filename");
        files.push(p[..end].to_vec());
        p = &p[end + 1..];
    }
    ensure!(
        frames.iter().flatten().all(|part| part.texture < n),
        "invalid SPM texture slot"
    );
    let motions = if p.is_empty() {
        Vec::new()
    } else {
        directory(&mut p)?
    };
    // System sheets can repeat the same action directory after the first.
    if !p.is_empty() {
        ensure!(
            directory(&mut p)? == motions && p.is_empty(),
            "unsupported alternate SPM actions"
        );
    }
    Ok(Sheet {
        frames,
        files,
        motions,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn action_ordinals_have_independent_timing() -> Result<()> {
        let mut d = b"SPM VER-2.00\0".to_vec();
        for word in [
            2u32, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 2, 0, 0, 1, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
            0, 0, 1,
        ] {
            d.extend(word.to_le_bytes());
        }
        d.extend(b"image.png\0");
        let mut actions = Vec::new();
        for v in [1u32, 3] {
            actions.extend(v.to_le_bytes());
        }
        for (a, b) in [(0u32, 0u32), (1, 1), (1, 0)] {
            actions.push(0);
            for v in [2, 0, 0, 1, a, 0, b] {
                actions.extend(v.to_le_bytes());
            }
        }
        d.extend(&actions);
        d.extend(&actions);
        let sheet = parse(&d)?;
        assert_eq!(sheet.sample(2, 0)?, (1, 3));
        assert_eq!(sheet.sample(2, 1)?, (1, 3));
        assert_eq!(sheet.sample(2, 2)?, (0, 3));
        assert_eq!(sheet.sample(2, 3)?, (1, 3));
        assert!(sheet.sample(3, 0).is_err());
        d.pop();
        assert!(parse(&d).is_err());
        Ok(())
    }

    #[test]
    fn signed_origin_and_texture_rect_are_independent() -> Result<()> {
        let mut d = b"SPM VER-2.00\0".to_vec();
        for word in [
            1i32, 1, 50, 20, -25, -10, 25, 10, 0, 0, 0, 0, 0, -25, -10, 25, 10, 50, 20, 8, 4, 58,
            24, 0, 128, 0, 1,
        ] {
            d.extend(word.to_le_bytes());
        }
        d.extend(b"tile.png\0");
        let sheet = parse(&d)?;
        let part = &sheet.frames[0][0];
        assert_eq!(part.rect, [-25, -10, 50, 20]);
        assert_eq!(part.source, [8, 4, 58, 24]);
        assert_eq!(part.alpha, 0.5);
        assert_eq!(sheet.files[part.texture], b"tile.png");
        for n in 0..d.len() {
            assert!(parse(&d[..n]).is_err());
        }
        d[61..65].copy_from_slice(&1u32.to_le_bytes());
        assert!(parse(&d).is_err());
        Ok(())
    }
}
