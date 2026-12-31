// SPDX-License-Identifier: MPL-2.0
//! Colours for the clear pixels beside a shape, so that a filter which reads
//! straight alpha does not mix the colour of nothing into its edge.

/// Gives every clear pixel that touches a visible one the mean colour of those
/// around it. Alpha and all visible pixels stay as they are.
pub fn colour_clear_edges(rgba: &mut [u8], width: usize) {
    if width == 0 || rgba.chunks_exact(4).all(|p| p[3] != 0) {
        return;
    }
    let height = rgba.len() / 4 / width;
    for y in 0..height {
        for x in 0..width {
            let at = (y * width + x) * 4;
            if rgba[at + 3] != 0 {
                continue;
            }
            let (mut sum, mut count) = ([0u32; 3], 0);
            for v in y.saturating_sub(1)..(y + 2).min(height) {
                for u in x.saturating_sub(1)..(x + 2).min(width) {
                    let near = (v * width + u) * 4;
                    // Pixels that were coloured here are still clear.
                    if rgba[near + 3] != 0 {
                        (0..3).for_each(|n| sum[n] += u32::from(rgba[near + n]));
                        count += 1;
                    }
                }
            }
            if count > 0 {
                (0..3).for_each(|n| rgba[at + n] = ((sum[n] + count / 2) / count) as u8);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_clear_pixels_beside_a_shape_change() {
        let mut rgba = [0; 4 * 4 * 2];
        rgba[..4].copy_from_slice(&[200, 100, 50, 255]);
        rgba[16..20].copy_from_slice(&[100, 50, 0, 8]);
        colour_clear_edges(&mut rgba, 4);
        assert_eq!(rgba[..4], [200, 100, 50, 255]);
        assert_eq!(rgba[4..8], [150, 75, 25, 0]);
        assert_eq!(rgba[16..20], [100, 50, 0, 8]);
        assert_eq!(rgba[20..24], [150, 75, 25, 0]);
        assert!(rgba[8..16].iter().chain(&rgba[24..]).all(|n| *n == 0));
    }
}
