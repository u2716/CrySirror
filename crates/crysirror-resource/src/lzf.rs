// SPDX-License-Identifier: MPL-2.0
//! Headerless LZF blocks with a caller-supplied exact output size.
use anyhow::{Context, Result, ensure};

pub fn decode(input: &[u8], size: usize) -> Result<Vec<u8>> {
    let mut data = Vec::new();
    data.try_reserve_exact(size)?;
    let mut it = input.iter().copied();
    while let Some(code) = it.next() {
        if code < 32 {
            let count = code as usize + 1;
            ensure!(
                count <= size - data.len() && count <= it.len(),
                "bad LZF literal"
            );
            data.extend(it.by_ref().take(count));
        } else {
            let mut len = (code >> 5) as usize + 2;
            if len == 9 {
                len += it.next().context("short LZF length")? as usize
            }
            let dist =
                1 + ((code as usize & 31) << 8) + it.next().context("short LZF distance")? as usize;
            ensure!(
                dist <= data.len() && len <= size - data.len(),
                "invalid LZF match"
            );
            for _ in 0..len {
                data.push(data[data.len() - dist])
            }
        }
    }
    ensure!(data.len() == size, "short LZF block");
    Ok(data)
}
pub fn encode(data: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut last = vec![usize::MAX; 16384];
    let (mut pos, mut start) = (0, 0);
    let literals = |out: &mut Vec<u8>, slice: &[u8]| {
        for block in slice.chunks(32) {
            out.push((block.len() - 1) as u8);
            out.extend_from_slice(block)
        }
    };
    while pos + 2 < data.len() {
        let key = (data[pos] as usize * 251 + data[pos + 1] as usize * 31 + data[pos + 2] as usize)
            & 16383;
        let from = std::mem::replace(&mut last[key], pos);
        if from >= pos || pos - from > 8192 || data[from..from + 3] != data[pos..pos + 3] {
            pos += 1;
            continue;
        }
        let mut len = 3;
        while len < 264 && pos + len < data.len() && data[from + len] == data[pos + len] {
            len += 1
        }
        literals(&mut out, &data[start..pos]);
        let off = pos - from - 1;
        out.push((((len - 2).min(7) << 5) | (off >> 8)) as u8);
        if len >= 9 {
            out.push((len - 9) as u8)
        }
        out.push(off as u8);
        pos += len;
        start = pos;
    }
    literals(&mut out, &data[start..]);
    out
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn overlapping_and_truncated_blocks() {
        assert_eq!(decode(&[0, 42, 224, 1, 0], 11).unwrap(), vec![42; 11]);
        for bad in [&[0][..], &[32, 0], &[224], &[0, 0, 224, 0, 0]] {
            assert!(decode(bad, 3).is_err())
        }
        for v in [
            vec![0; 685304],
            (0..10000).map(|n| (n * 29) as u8).collect(),
            vec![0, 1],
        ] {
            assert_eq!(decode(&encode(&v), v.len()).unwrap(), v)
        }
    }
}
