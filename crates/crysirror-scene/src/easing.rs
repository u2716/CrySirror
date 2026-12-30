// SPDX-License-Identifier: MPL-2.0
//! Penner's easing curves, `f(t)` from 0 to 1 over `t` from 0 to 1.
use std::f64::consts::{FRAC_PI_2, PI, TAU};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Curve {
    Sine,
    Quad,
    Cubic,
    Quart,
    Quint,
    Expo,
    Circ,
    Elastic,
    Back,
    Bounce,
}

impl Curve {
    pub const ALL: [Self; 10] = [
        Self::Sine,
        Self::Quad,
        Self::Cubic,
        Self::Quart,
        Self::Quint,
        Self::Expo,
        Self::Circ,
        Self::Elastic,
        Self::Back,
        Self::Bounce,
    ];
}

/// Where the curve is slow.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Side {
    In,
    Out,
    InOut,
    OutIn,
}

fn bounce(t: f64) -> f64 {
    const N: f64 = 7.5625;
    const D: f64 = 2.75;
    let (shift, add) = match t * D {
        x if x < 1.0 => (0.0, 0.0),
        x if x < 2.0 => (1.5, 0.75),
        x if x < 2.5 => (2.25, 0.9375),
        _ => (2.625, 0.984375),
    };
    let t = t - shift / D;
    N * t * t + add
}

/// The half that begins slowly. `period` and `over` differ in both halves of
/// the double curves.
fn begin(curve: Curve, t: f64, period: f64, over: f64) -> f64 {
    match curve {
        Curve::Sine => 1.0 - (t * FRAC_PI_2).cos(),
        Curve::Quad => t.powi(2),
        Curve::Cubic => t.powi(3),
        Curve::Quart => t.powi(4),
        Curve::Quint => t.powi(5),
        Curve::Expo => 2f64.powf(10.0 * (t - 1.0)),
        Curve::Circ => 1.0 - (1.0 - t * t).max(0.0).sqrt(),
        Curve::Elastic => -(2f64.powf(10.0 * (t - 1.0)) * ((t - 1.0 - period / 4.0) * TAU / period).sin()),
        Curve::Back => t * t * ((over + 1.0) * t - over),
        Curve::Bounce => 1.0 - bounce(1.0 - t),
    }
}

pub fn ease(curve: Curve, side: Side, t: f64) -> f64 {
    if t <= 0.0 {
        return 0.0;
    }
    if t >= 1.0 {
        return 1.0;
    }
    const OVER: f64 = 1.70158;
    let double = |t: f64| begin(curve, t, 0.3 * 1.5, OVER * 1.525);
    match side {
        Side::In => begin(curve, t, 0.3, OVER),
        Side::Out => 1.0 - begin(curve, 1.0 - t, 0.3, OVER),
        Side::InOut if curve == Curve::Sine => (1.0 - (PI * t).cos()) / 2.0,
        Side::InOut if t < 0.5 => double(t * 2.0) / 2.0,
        Side::InOut => 1.0 - double(2.0 - t * 2.0) / 2.0,
        Side::OutIn if t < 0.5 => ease(curve, Side::Out, t * 2.0) / 2.0,
        Side::OutIn => 0.5 + ease(curve, Side::In, t * 2.0 - 1.0) / 2.0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn curves_begin_and_end_in_place_and_mirror() {
        for curve in Curve::ALL {
            for side in [Side::In, Side::Out, Side::InOut, Side::OutIn] {
                assert_eq!((ease(curve, side, 0.0), ease(curve, side, 1.0)), (0.0, 1.0));
                assert!((ease(curve, side, 1e-9)).abs() < 2e-3, "{curve:?} {side:?}");
                assert!((ease(curve, side, 1.0 - 1e-9) - 1.0).abs() < 2e-3, "{curve:?} {side:?}");
            }
            for t in [0.1, 0.3, 0.45, 0.8] {
                let mirrored = 1.0 - ease(curve, Side::In, 1.0 - t);
                assert!((ease(curve, Side::Out, t) - mirrored).abs() < 1e-12);
                assert!((ease(curve, Side::InOut, t) + ease(curve, Side::InOut, 1.0 - t) - 1.0).abs() < 1e-12);
            }
        }
        assert_eq!(ease(Curve::Quad, Side::Out, 0.5), 0.75);
        assert_eq!(ease(Curve::Cubic, Side::InOut, 0.25), 0.0625);
    }
}
