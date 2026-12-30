// SPDX-License-Identifier: MPL-2.0
use winit::window::ResizeDirection;
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub(crate) enum Hit {
    #[default]
    Game,
    Button(i32),
    Title,
    Edge(ResizeDirection),
}
pub(crate) fn hit([width, height]: [u32; 2], top: u32, x: f64, y: f64, maximized: bool) -> Hit {
    if top == 0 || x < 0. || y < 0. || x >= width as f64 || y >= height as f64 {
        return Hit::Game;
    }
    use ResizeDirection::*;
    let b = f64::from(top).min(width as f64 / 4.);
    let grip = (b / 10.).max(1.);
    let right = width as f64 - x;
    let bottom = height as f64 - y;
    if !maximized {
        let side = if x < grip {
            -1
        } else if right <= grip {
            1
        } else {
            0
        };
        let row = if y < grip {
            -1
        } else if bottom <= grip {
            1
        } else {
            0
        };
        match (side, row) {
            (-1, -1) => return Hit::Edge(NorthWest),
            (1, -1) => return Hit::Edge(NorthEast),
            (-1, 1) => return Hit::Edge(SouthWest),
            (1, 1) => return Hit::Edge(SouthEast),
            (0, -1) => return Hit::Edge(North),
            (0, 1) => return Hit::Edge(South),
            (-1, 0) => return Hit::Edge(West),
            (1, 0) => return Hit::Edge(East),
            _ => {}
        }
    }
    if y >= top as f64 {
        Hit::Game
    } else if x < b {
        Hit::Button(1)
    } else if right <= 3. * b {
        Hit::Button(5 - (right / b).ceil() as i32)
    } else {
        Hit::Title
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn buttons_scale_and_disappear_in_fullscreen() {
        for scale in [1, 2, 3] {
            let w = 800 * scale;
            let h = 36 * scale;
            let at = |x, y| {
                hit(
                    [w, 600 * scale + h],
                    h,
                    x as f64 * scale as f64,
                    y as f64 * scale as f64,
                    false,
                )
            };
            for (x, n) in [(18, 1), (710, 2), (746, 3), (782, 4)] {
                assert_eq!(at(x, 18), Hit::Button(n));
            }
            assert_eq!(at(420, 18), Hit::Title);
            assert_eq!(at(420, 36), Hit::Game);
            assert_eq!(at(0, 0), Hit::Edge(ResizeDirection::NorthWest));
            assert_eq!(hit([w, 600 * scale], 0, 18., 18., false), Hit::Game);
        }
    }
}
