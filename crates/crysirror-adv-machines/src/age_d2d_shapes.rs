// SPDX-License-Identifier: MPL-2.0
//! AGE 4.82J / 4.85Q Direct2D brush slots and retained geometry.
use super::*;
use crysirror_core::vector_scene::{
    PathCommand, VectorBrush, VectorGradientStop, VectorLineCap, VectorLineJoin, VectorNode,
    VectorSpread, VectorStroke,
};

const IDENTITY: [f32; 6] = [1., 0., 0., 1., 0., 0.];

fn rgba(rgb: i32, alpha: u8) -> [u8; 4] {
    let [_, r, g, b] = rgb.to_be_bytes();
    [r, g, b, alpha]
}

// The colour cells are already decoded at the VM boundary. Validate the
// complete address range, including local banks and indirect vector ends.
fn stop_cells(script: &Script, s: &State, first: Arg, count: u32) -> Result<u32> {
    crate::age::vector::check_range(s, first, count)?;
    script.key(Arg(first.0, first.1 + (count - 1)), false)?;
    script.key(first, false)
}
fn floats(script: &Script, s: &State, first: Arg, count: u32) -> Result<Vec<f32>> {
    let mut out = Vec::with_capacity(count as usize);
    for i in 0..count {
        let k = script.float_key(Arg(
            first.0,
            first.1.checked_add(i).context("AGE float array overflow")?,
        ))?;
        let value = f32::from_bits(*s.floats.get(&k).unwrap_or(&0));
        ensure!(value.is_finite(), "nonfinite AGE Direct2D coordinate");
        out.push(value);
    }
    Ok(out)
}

// Eight cubic arcs keep the radial error below 0.005 pixels even for
// SELACT's radius 920. Using shared endpoints also closes the stroke seam.
fn ellipse(cx: f32, cy: f32, rx: f32, ry: f32) -> Vec<PathCommand> {
    const H: f32 = std::f32::consts::FRAC_1_SQRT_2;
    const K: f32 = 0.265_216_5; // (4/3) tan(pi/16)
    let points = [
        [1., 0.],
        [H, H],
        [0., 1.],
        [-H, H],
        [-1., 0.],
        [-H, -H],
        [0., -1.],
        [H, -H],
        [1., 0.],
    ];
    let at = |x: f32, y: f32| [cx + rx * x, cy + ry * y];
    let mut commands = Vec::with_capacity(10);
    commands.push(PathCommand::Move { to: at(1., 0.) });
    for pair in points.windows(2) {
        let ([x, y], [u, v]) = (pair[0], pair[1]);
        commands.push(PathCommand::Cubic {
            control1: at(x - K * y, y + K * x),
            control2: at(u + K * v, v - K * u),
            to: at(u, v),
        });
    }
    commands.push(PathCommand::Close);
    commands
}

pub(super) fn step(script: &Script, s: &mut State, op: u32, a: [Arg; 11]) -> Result<()> {
    let n = |i: usize| script.num(s, a[i]);
    let f = |i: usize| -> Result<f32> {
        let value = script.float(s, a[i])? as f32;
        ensure!(value.is_finite(), "nonfinite AGE Direct2D operand");
        Ok(value)
    };
    let brush = n(usize::from(matches!(op, 0x390 | 0x393)))?;
    ensure!(
        (0..script.d2d_limits().0).contains(&brush),
        "AGE Direct2D brush slot {brush}"
    );
    let replacement = match op {
        0x384 => Some(VectorBrush::Solid {
            color: rgba(n(2)?, n(1)?.clamp(0, 255) as u8),
        }),
        0x386 => {
            let count = n(4)?;
            if count < 2 {
                eprintln!("AGE: 関数：ComCRadialBrush エラー：基点数{count}は不正です．");
                return Ok(());
            }
            ensure!(
                count <= 64,
                "AGE radial brush exceeds shared gradient budget"
            );
            let count = count as u32;
            let offsets = floats(script, s, a[1], count)?;
            let alpha = stop_cells(script, s, a[2], count)?;
            let rgb = stop_cells(script, s, a[3], count)?;
            let mut stops = Vec::with_capacity(count as usize);
            for (i, offset) in (0..count).zip(offsets) {
                let cell = |k: u32| s.ints.get(&(k + i)).copied().unwrap_or(0);
                stops.push(VectorGradientStop {
                    offset,
                    color: rgba(cell(rgb), cell(alpha) as u8),
                });
            }
            let (cx, cy, ox, oy, rx, ry) = (f(5)?, f(6)?, f(7)?, f(8)?, f(9)?, f(10)?);
            if rx <= 0.
                || ry <= 0.
                || stops.iter().any(|v| !(0.0..=1.0).contains(&v.offset))
                || stops.windows(2).any(|v| v[0].offset > v[1].offset)
            {
                eprintln!("AGE: cannot create radial brush {brush}: invalid radii or stops");
                None
            } else {
                // D2D gives the focal point as an offset in drawing space.
                // Map both it and the unit circle through the same ellipse.
                Some(VectorBrush::RadialGradient {
                    center: [0., 0.],
                    focal: [ox / rx, oy / ry],
                    radius: 1.,
                    stops,
                    spread: VectorSpread::Pad,
                    transform: [rx, 0., 0., ry, cx, cy],
                })
            }
        }
        0x391 => {
            let id = n(1)? as u32;
            if s.age.sources.contains_key(&id) {
                // Keep the surface identity, not a snapshot. Movies and
                // surface fills change the pixels between successive draws.
                Some(VectorBrush::Bitmap {
                    id,
                    transform: IDENTITY,
                    spread: VectorSpread::Pad,
                    smoothing: true,
                })
            } else {
                eprintln!(
                    "AGE: 関数：CBMPBrush エラー：作成元テクスチャが作成されていません．BrushNo={brush}"
                );
                None
            }
        }
        0x392 => None,
        0x390 | 0x393 => {
            let handle = n(0)?;
            let (commands, stroke) = if op == 0x390 {
                (ellipse(f(2)?, f(3)?, f(4)?, f(5)?), f(6)?)
            } else {
                let count = n(4)?;
                if count < 2 {
                    eprintln!("AGE: 関数：ComDrawLine エラー：基点数{count}は不正です．");
                    return Ok(());
                }
                ensure!(
                    count <= 8192,
                    "AGE polyline exceeds shared vector path budget"
                );
                let xs = floats(script, s, a[2], count as u32)?;
                let ys = floats(script, s, a[3], count as u32)?;
                // EndFigure(OPEN): fill implicitly closes, stroke does not.
                let path = xs
                    .into_iter()
                    .zip(ys)
                    .enumerate()
                    .map(|(i, (x, y))| {
                        let to = [x, y];
                        if i == 0 {
                            PathCommand::Move { to }
                        } else {
                            PathCommand::Line { to }
                        }
                    })
                    .collect();
                (path, f(5)?)
            };
            s.age.d2d.record(handle)?.kind = Some(Kind::Path {
                brush,
                commands,
                stroke,
            });
            return Ok(());
        }
        _ => unreachable!(),
    };
    if let Some(value) = replacement {
        s.age.d2d.brushes.insert(brush, value);
    } else {
        s.age.d2d.brushes.remove(&brush);
    }
    Ok(())
}

pub(super) fn node(
    commands: &[PathCommand],
    stroke: f32,
    brush: VectorBrush,
    transform: [f32; 6],
) -> VectorNode {
    let (fill, stroke) = if stroke > 0. {
        (
            None,
            Some(VectorStroke {
                brush,
                width: stroke,
                cap: VectorLineCap::Butt,
                join: VectorLineJoin::Miter,
                miter_limit: 10.,
                dash: vec![],
                dash_offset: 0.,
                start_cap: None,
                end_cap: None,
                inset: false,
                outset: false,
                side: 0,
                compound: vec![],
                min_device_width: 0.,
            }),
        )
    } else {
        (Some(brush), None)
    };
    VectorNode::Path {
        commands: commands.to_vec(),
        transform,
        fill,
        stroke,
        even_odd: false,
        anti_alias: true,
    }
}

#[cfg(test)]
#[path = "age_d2d_shapes_tests.rs"]
mod tests;
