// SPDX-License-Identifier: MPL-2.0
//! Per-draw influence selection on Unity's four-channel vertex streams.
//! Never mutate the source Mesh: renderers sharing it can use different limits.
use super::MeshSkin;

#[derive(Clone, Copy, Debug, Default, Hash, PartialEq, Eq)]
pub(in crate::native::render::static_world) enum Influences {
    One,
    Two,
    #[default]
    Four,
}

type Row = ([u16; 4], [f32; 4]);

impl Influences {
    pub(super) fn select(renderer: Option<i64>, quality: Option<i64>) -> Self {
        match renderer.filter(|&n| n != 0).or(quality) {
            Some(1) => Self::One,
            Some(2) => Self::Two,
            // Unlimited has no extra channels on a four-weight mesh.
            _ => Self::Four,
        }
    }

    pub(in crate::native::render::static_world) fn rows(
        self,
        skin: &MeshSkin,
    ) -> impl Iterator<Item = Row> + '_ {
        skin.joints
            .iter()
            .zip(&skin.weights)
            .map(move |(&j, &w)| self.row(j, w))
    }

    fn row(self, mut joints: [u16; 4], mut weights: [f32; 4]) -> Row {
        if self != Self::Four && weights.iter().all(|w| w.is_finite() && *w >= 0.) {
            // Select even on unsorted runtime mesh streams. Lower channel wins ties.
            let limit = if self == Self::One { 1 } else { 2 };
            let mut order = [0, 1, 2, 3];
            order.sort_by(|&a, &b| weights[b].total_cmp(&weights[a]));
            let kept = &order[..limit];
            let sum: f32 = kept.iter().map(|&i| weights[i]).sum();
            if sum > 0. && order[limit..].iter().any(|&i| weights[i] > 0.) {
                joints = std::array::from_fn(|i| kept.get(i).map_or(0, |&k| joints[k]));
                weights = std::array::from_fn(|i| kept.get(i).map_or(0., |&k| weights[k] / sum));
            }
        }
        // Shader loads happen before multiplication, even for padding channels.
        for (j, w) in joints.iter_mut().zip(weights) {
            if w == 0. {
                *j = 0;
            }
        }
        (joints, weights)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renderer_overrides_active_level_and_keeps_shared_sources_unchanged() {
        let skin = MeshSkin {
            joints: vec![[3, 8, 5, 1], [2, 9, u16::MAX, u16::MAX]],
            weights: vec![[0.125, 0.5, 0.125, 0.25], [0.5, 0.5, 0., 0.]],
            ..Default::default()
        };
        let auto = Influences::select(Some(0), Some(2));
        let one = Influences::select(Some(1), Some(4));
        let four = Influences::select(Some(4), Some(1));
        assert_eq!(
            auto.rows(&skin).next(),
            Some(([8, 1, 0, 0], [2. / 3., 1. / 3., 0., 0.]))
        );
        assert_eq!(
            one.rows(&skin).next(),
            Some(([8, 0, 0, 0], [1., 0., 0., 0.]))
        );
        assert_eq!(
            four.rows(&skin).next(),
            Some((skin.joints[0], skin.weights[0]))
        );
        assert_eq!(auto.rows(&skin).nth(1).unwrap().0, [2, 9, 0, 0]);
        assert_eq!(one.rows(&skin).nth(1).unwrap().0, [2, 0, 0, 0]);
        assert_eq!(skin.joints[1][2], u16::MAX);
    }
}
