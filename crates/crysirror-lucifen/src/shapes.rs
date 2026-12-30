// SPDX-License-Identifier: MPL-2.0
//! Coloured and textured figures over the screens: quadrilaterals, polygons
//! and triangles with the texture stages and blend factors of Direct3D 8.
use anyhow::{Result, bail};
use serde_json::{Value as Json, json};

/// How vertices make up a figure; numbers are Direct3D's.
pub(crate) const PRIMITIVES: [u8; 6] = [4, 5, 6, 2, 3, 1];

#[derive(Clone, Debug)]
pub(crate) struct Shape {
    pub primitive: u8,
    /// Vertices before the figure is put somewhere.
    pub base: Vec<[i32; 2]>,
    /// Vertices on the canvas.
    pub points: Vec<[f32; 2]>,
    pub colours: Vec<[u8; 4]>,
    /// Source and destination factor; none draws over what is there.
    pub blend: Option<[u8; 2]>,
    /// Operation and two arguments of the texture stage.
    pub colour: [u8; 3],
    pub alpha: [u8; 3],
    /// Size of a figure of free points, 16.16.
    pub zoom: i32,
}

impl Shape {
    pub fn new(primitive: u8, base: Vec<[i32; 2]>, colour: [u8; 4]) -> Self {
        Self {
            primitive,
            points: base.iter().map(|p| p.map(|n| n as f32)).collect(),
            colours: vec![colour; base.len()],
            base,
            blend: (colour[3] != 255).then_some([5, 6]),
            colour: [4, 2, 1],
            alpha: [2, 2, 1],
            zoom: 0x10000,
        }
    }
    /// Corners in the order of a strip.
    pub fn corners([w, h]: [i32; 2]) -> Vec<[i32; 2]> {
        vec![[0, 0], [w, 0], [0, h], [w, h]]
    }
    /// Vertices relative to the place, at the present size.
    fn scaled(&self) -> Vec<[i32; 2]> {
        if self.zoom == 0x10000 {
            return self.base.clone();
        }
        let low = [0, 1].map(|n| self.base.iter().map(|p| p[n]).min().unwrap_or(0));
        let zoom = |n: i32| (i64::from(n) * i64::from(self.zoom) >> 16) as i32;
        self.base.iter().map(|p| [zoom(p[0] - low[0]), zoom(p[1] - low[1])]).collect()
    }
    pub fn place(&mut self, at: [i32; 2]) {
        self.points = self.scaled().iter().map(|p| [(p[0] + at[0]) as f32, (p[1] + at[1]) as f32]).collect();
    }
    /// Turns the figure where it stands, counter-clockwise, 512 to a turn.
    /// Anchors are the corners of its bounds, then the middle.
    pub fn turn(&mut self, at: [i32; 2], angle: i32, anchor: u8) {
        let points = self.scaled();
        let ends = |n: usize| {
            let line = points.iter().map(move |p| p[n]);
            (line.clone().min().unwrap_or(0), line.max().unwrap_or(0))
        };
        let ((l, r), (t, b)) = (ends(0), ends(1));
        let pivot = match anchor {
            0 => [l, t],
            1 => [r, t],
            2 => [l, b],
            3 => [r, b],
            4 if points.len() == 3 => [0, 1].map(|n| points.iter().map(|p| p[n]).sum::<i32>() / 3),
            4 => [l + (r - l >> 1), t + (b - t >> 1)],
            n => [i32::from(n); 2],
        };
        let (sin, cos) = crate::surface::turn(angle);
        self.points = points
            .iter()
            .map(|p| {
                let [x, y] = [0, 1].map(|n| f64::from(p[n] - pivot[n]));
                [
                    (f64::from(at[0] + pivot[0]) + (x * cos + y * sin).floor()) as f32,
                    (f64::from(at[1] + pivot[1]) + (y * cos - x * sin).floor()) as f32,
                ]
            })
            .collect();
    }
    pub fn bounds(&self, at: [i32; 2]) -> crate::surface::Rect {
        let points = self.scaled();
        let low = |n: usize| points.iter().map(|p| p[n]).min().unwrap_or(0) + at[n];
        let high = |n: usize| points.iter().map(|p| p[n]).max().unwrap_or(0) + at[n];
        crate::surface::Rect::new(low(0), low(1), high(0), high(1))
    }
    pub fn tint(&mut self, corner: Option<usize>, rgb: i32) {
        let [r, g, b, _] = crate::surface::rgba(rgb);
        for (n, colour) in self.colours.iter_mut().enumerate() {
            if corner.is_none_or(|corner| corner == n) {
                *colour = [r, g, b, colour[3]];
            }
        }
    }
    pub fn fade(&mut self, corner: Option<usize>, alpha: i32) {
        for (n, colour) in self.colours.iter_mut().enumerate() {
            if corner.is_none_or(|corner| corner == n) {
                colour[3] = alpha.clamp(0, 255) as u8;
            }
        }
    }

    /// Triangles as vertex numbers, with vertices of their own for lines and
    /// points, which are a pixel thick.
    fn triangles(&self) -> (Vec<([f32; 2], usize)>, Vec<u32>) {
        let mut vertices: Vec<([f32; 2], usize)> = self.points.iter().copied().zip(0..).collect();
        let n = vertices.len() as u32;
        let mut indices = vec![];
        let mut thick = |a: usize, b: usize| {
            let (p, q) = (self.points[a], self.points[b]);
            let (dx, dy) = (q[0] - p[0], q[1] - p[1]);
            let long = dx.hypot(dy);
            let [ex, ey] = if long == 0.0 { [0.5, 0.0] } else { [dx / long * 0.5, dy / long * 0.5] };
            let first = vertices.len() as u32;
            for (p, by, from) in [(p, -1.0, a), (q, 1.0, b)] {
                let (x, y) = (p[0] + 0.5 + ex * by, p[1] + 0.5 + ey * by);
                vertices.push(([x - ey, y + ex], from));
                vertices.push(([x + ey, y - ex], from));
            }
            indices.extend([0, 1, 2, 1, 3, 2].map(|k| first + k));
        };
        match self.primitive {
            1 => (0..n as usize).for_each(|k| thick(k, k)),
            2 => (0..n as usize / 2).for_each(|k| thick(2 * k, 2 * k + 1)),
            3 => (1..n as usize).for_each(|k| thick(k - 1, k)),
            4 => indices.extend(0..n / 3 * 3),
            5 => (2..n).for_each(|k| indices.extend([k - 2, k - 1, k])),
            _ => (2..n).for_each(|k| indices.extend([0, k - 1, k])),
        }
        (vertices, indices)
    }

    /// The figure as a layer. A texture comes with the coordinates of its
    /// shown part: left, top, right, bottom.
    pub fn layer(&self, canvas: [i32; 2], texture: Option<(&str, [f32; 4])>) -> Result<Option<Json>> {
        let (vertices, indices) = self.triangles();
        if indices.is_empty() {
            return Ok(None);
        }
        let vertices: Vec<Json> = vertices
            .iter()
            .map(|&([x, y], from)| {
                let [l, t, r, b] = texture.map_or([0.0; 4], |(_, part)| part);
                let uv = [if from & 1 == 0 { l } else { r }, if from & 2 == 0 { t } else { b }];
                let tint = self.colours[from].map(|n| f32::from(n) / 255.0);
                json!({
                    "position": [x, y, 0.0, 1.0], "uv": uv, "color": [1.0, 1.0, 1.0, 1.0],
                    "varyings": [[uv[0], uv[1], 0.0, 0.0], tint],
                })
            })
            .collect();
        let (colour, alpha) = match texture {
            Some(_) => (stage(self.colour, "rgb")?, stage(self.alpha, "a")?),
            None => ("d.rgb".into(), "d.a".into()),
        };
        let mut parts = vec![];
        for (blend, c, a) in passes(self.blend.unwrap_or([2, 1]))? {
            let glsl = format!(
                "uniform sampler2D image;\nvarying vec4 shapeUv;\nvarying vec4 shapeTint;\nvoid main() {{\n\
                 vec4 t = texture2D(image, shapeUv.xy);\nvec4 d = shapeTint;\n\
                 vec3 c = clamp({colour}, 0.0, 1.0);\nfloat a = clamp({alpha}, 0.0, 1.0);\n\
                 gl_FragColor = vec4({c}, {a});\n}}\n"
            );
            parts.push(json!({
                "vertices": vertices, "indices": indices, "blend": blend, "linear": false,
                "program": {
                    "glsl": glsl, "varyings": ["shapeUv", "shapeTint"], "params": [],
                    "images": [{"asset": texture.map(|(asset, _)| asset), "linear": false}],
                },
            }));
        }
        Ok((!parts.is_empty()).then(|| {
            json!({
                "rect": [0, 0, canvas[0], canvas[1]],
                "paint": {"kind": "projected_mesh", "frame": {"size": canvas, "parts": parts}},
            })
        }))
    }
}

/// One operation of a texture stage on `t`, the texture, and `d`, the colour.
fn stage([op, first, second]: [u8; 3], part: &str) -> Result<String> {
    let arg = |n: u8| -> Result<String> {
        let own = if n & 0x20 != 0 && part == "rgb" { "aaa" } else { part };
        let value = match n & 15 {
            0 | 1 => format!("d.{own}"),
            2 => format!("t.{own}"),
            // The texture factor is never set, so it is white.
            3 => (if part == "rgb" { "vec3(1.0)" } else { "1.0" }).into(),
            _ => bail!("texture stage argument {n:#x}"),
        };
        Ok(if n & 0x10 != 0 { format!("(1.0 - {value})") } else { value })
    };
    let (a, b) = (arg(first)?, arg(second)?);
    let blend = |by: &str| format!("mix({b}, {a}, {by})");
    Ok(match op {
        1 => format!("d.{part}"),
        2 => a,
        3 => b,
        4 => format!("{a} * {b}"),
        5 => format!("{a} * {b} * 2.0"),
        6 => format!("{a} * {b} * 4.0"),
        7 => format!("{a} + {b}"),
        8 => format!("{a} + {b} - 0.5"),
        9 => format!("({a} + {b} - 0.5) * 2.0"),
        10 => format!("{a} - {b}"),
        11 => format!("{a} + {b} * (1.0 - {a})"),
        12 | 16 => blend("d.a"),
        13 => blend("t.a"),
        14 => a,
        15 => format!("{a} + {b} * (1.0 - t.a)"),
        18 if part == "rgb" => format!("{a} + t.a * {b}"),
        19 if part == "rgb" => format!("{a} * {b} + t.a"),
        20 if part == "rgb" => format!("(1.0 - t.a) * {b} + {a}"),
        21 if part == "rgb" => format!("(1.0 - {a}) * {b} + t.a"),
        24 if part == "rgb" => format!("vec3(4.0 * dot({a} - 0.5, {b} - 0.5))"),
        _ => bail!("texture stage operation {op}"),
    })
}

type Pass = (&'static str, String, String);

/// Draws that together give `source·S + target·D`: the blend of each, and
/// its colour and alpha made from `c` and `a`. The target counts as opaque.
fn passes([source, target]: [u8; 2]) -> Result<Vec<Pass>> {
    let (source, target) = match (source, target) {
        (12, _) => (5, 6),
        (13, _) => (6, 5),
        pair => pair,
    };
    // Factors as terms of the figure's own colour.
    let own = |n: u8| -> Option<&'static str> {
        Some(match n {
            1 | 8 | 11 => "0.0",
            2 | 7 => "1.0",
            3 => "c",
            4 => "(1.0 - c)",
            5 => "a",
            6 => "(1.0 - a)",
            _ => return None,
        })
    };
    let Some(kept) = own(target) else { bail!("blend factors {source}, {target}") };
    let one = || "1.0".to_owned();
    let every = |s: &str| format!("vec3(1.0) * {s}");
    Ok(match own(source) {
        Some(weight) => {
            let light = format!("c * {weight}");
            if matches!(target, 3 | 4) {
                // The target is dimmed first, then the light is added.
                let mut out = vec![("modulate", every(kept), one())];
                if weight != "0.0" {
                    out.push(("add", light, one()));
                }
                out
            } else {
                vec![("source_over", light, format!("1.0 - {kept}"))]
            }
        }
        // The target times (figure + kept).
        None if source == 9 => {
            let sum = format!("(c + {kept})");
            vec![("modulate", format!("min(vec3(1.0), {sum})"), one()), ("modulate_add", format!("max(vec3(0.0), {sum} - 1.0)"), one())]
        }
        None if source == 10 => match target {
            1 | 8 | 11 => vec![("inverse_destination", "c".into(), one())],
            2 | 7 => vec![("modulate", "1.0 - c".into(), one()), ("add", "c".into(), one())],
            3 => vec![("source_over", "c".into(), one())],
            _ => bail!("blend factors {source}, {target}"),
        },
        None => bail!("blend factors {source}, {target}"),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_turned_figure_keeps_its_anchor() {
        let mut shape = Shape::new(5, Shape::corners([20, 10]), [1, 2, 3, 255]);
        shape.place([100, 50]);
        assert_eq!(shape.points, [[100., 50.], [120., 50.], [100., 60.], [120., 60.]]);
        shape.turn([100, 50], 128, 0);
        assert_eq!(shape.points[0], [100., 50.]);
        assert!((shape.points[1][0] - 100.).abs() <= 1. && (shape.points[1][1] - 30.).abs() <= 1.);
    }

    #[test]
    fn programs_translate_for_every_operation_and_blend() {
        let mut shape = Shape::new(5, Shape::corners([20, 10]), [1, 2, 3, 255]);
        for op in (1..=16).chain([18, 19, 20, 21, 24]) {
            shape.colour = [op, 2, 1];
            shape.alpha = [if op < 17 { op } else { 2 }, 2, 0];
            shape.layer([800, 600], Some(("project:/a.png", [0., 0., 1., 1.]))).unwrap().unwrap();
        }
        for source in 1..=13 {
            for target in 1..=8 {
                let draws = passes([source, target]);
                assert_eq!(draws.is_err(), source == 10 && matches!(target, 4..=6), "{source} {target}");
            }
        }
        assert!(passes([2, 9]).is_err());
    }

    #[test]
    fn lines_and_points_become_triangles() {
        for (primitive, count) in [(1, 24), (2, 12), (3, 18), (4, 3), (5, 6), (6, 6)] {
            let shape = Shape::new(primitive, Shape::corners([20, 10]), [255; 4]);
            assert_eq!(shape.triangles().1.len(), count, "{primitive}");
        }
    }
}
