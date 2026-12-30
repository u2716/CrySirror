// SPDX-License-Identifier: MPL-2.0
//! Layer movies (type y0). Tngg.exe 423E10 changes single bytes after the
//! first 2048. Key and distance count from 1 to 127 and start again.

const CLEAR: usize = 2048;

pub(super) fn decipher(data: &mut [u8]) {
    let mut at = CLEAR;
    for key in (1..=127u8).cycle() {
        let Some(byte) = data.get_mut(at) else {
            return;
        };
        *byte ^= key;
        at += if key == 127 { 1 } else { usize::from(key) + 1 };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_walk_restores_scattered_bytes() {
        let plain: Vec<u8> = (0..20000u32).map(|n| (n * 31 >> 3) as u8).collect();
        let mut data = plain.clone();
        decipher(&mut data);
        let changed: Vec<_> = (0..data.len()).filter(|&i| data[i] != plain[i]).collect();
        assert_eq!(changed[..4], [2048, 2050, 2053, 2057]);
        // One full key cycle later the distances start again.
        assert_eq!(changed[126..129], [2048 + 8127, 2048 + 8128, 2048 + 8130]);
        decipher(&mut data);
        assert_eq!(data, plain);
    }
}
