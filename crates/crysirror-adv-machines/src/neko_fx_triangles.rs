// SPDX-License-Identifier: MPL-2.0
//! TriangleBreak1..4 and TriangleBreakFade1..4.
//! Draw slots 5A0F40..5A9DB0 (2007), 5132F2..519175 (2017).
use super::rotation;
use crysirror_core::random::Mt19937;

type Point = [f32; 2];

// 49EE40 / 4A8AB5. Re-seed per draw so revisiting a phase gives identical pieces.
const SEED: u32 = 0x7d8f;

struct Motion {
    phase: u32,
    center: Point,
    radius: f32,
    scattered: bool,
}

impl Motion {
    fn new(phase: u32, [w, h]: [u32; 2], scattered: bool) -> Self {
        let center = [(w / 2) as f32, (h / 2) as f32];
        // The first pair deliberately uses half-width for *both* components.
        let radius = if scattered {
            (w as f32).hypot(h as f32)
        } else {
            center[0].hypot(center[0])
        };
        Self {
            phase,
            center,
            radius,
            scattered,
        }
    }

    fn translation(&self, [x, y]: Point, rng: &mut Mt19937) -> Point {
        if self.scattered {
            // 516F60: a fourth draw picks a separate direction for each half.
            let (c, s) = rotation((rng.next_u32() & 511) as i32);
            let distance = self.radius * super::super::sine((self.phase / 8) as i32) / 65536.;
            [x + c as f32 * distance, y + s as f32 * distance]
        } else {
            // 5A1800 / 513594: +1 is applied only to atan2's X argument.
            let dx = x - self.center[0];
            let dy = y - self.center[1];
            let angle = if dx == -1. { 0. } else { dy.atan2(dx + 1.) };
            let distance = (self.radius - dx.hypot(dy)) * self.phase as f32 / 1024.;
            [x + angle.cos() * distance, y + angle.sin() * distance]
        }
    }

    fn piece(&self, rng: &mut Mt19937, center: Point, local: [Point; 3]) -> [Point; 3] {
        // The first random number drives Z, despite X being applied first.
        let mut turn = |mask: u32| rotation((((rng.next_u32() & mask) * self.phase) >> 10) as i32);
        let (cz, sz) = turn(2047);
        let (cx, sx) = turn(511);
        let (cy, sy) = turn(511);
        let [tx, ty] = self.translation(center, rng);
        // 5138C0..5138EA: Rx, Rz, then the reversed Y rotation. These
        // vertices enter DrawPrimitive as XYZRHW with z=0, rhw=1.
        local.map(|[x, y]| {
            let x = f64::from(x);
            let y = f64::from(y);
            [
                tx + (cy * (cz * x - sz * cx * y) - sy * sx * y) as f32,
                ty + (sz * x + cz * cx * y) as f32,
            ]
        })
    }
}

fn over(dst: &mut [u8], src: &[u8], opacity: u32) {
    let alpha = (u32::from(src[3]) * opacity + 127) / 255;
    if alpha == 0 {
        return;
    }
    if alpha == 255 || dst[3] == 0 {
        dst[..3].copy_from_slice(&src[..3]);
        dst[3] = alpha as u8;
        return;
    }
    let front = alpha * 255;
    let back = u32::from(dst[3]) * (255 - alpha);
    let sum = front + back;
    for i in 0..3 {
        dst[i] = ((u32::from(src[i]) * front + u32::from(dst[i]) * back + sum / 2) / sum) as u8;
    }
    dst[3] = ((sum + 127) / 255) as u8;
}

fn edge([ax, ay]: Point, [bx, by]: Point, [x, y]: Point) -> f32 {
    (bx - ax) * (y - ay) - (by - ay) * (x - ax)
}

struct Canvas<'a> {
    size: [u32; 2],
    src: &'a [u8],
    out: Vec<u8>,
    opacity: u32,
}

impl Canvas<'_> {
    fn triangle(&mut self, mut p: [Point; 3], mut uv: [Point; 3]) {
        // Disable culling, but retain D3D8's top-left ownership of shared
        // edges. Unlike the matrix texture path, these vertices have no
        // half-pixel offset and the sampler stays at POINT + CLAMP.
        let area = edge(p[0], p[1], p[2]);
        if area == 0. {
            return;
        }
        if area < 0. {
            p.swap(1, 2);
            uv.swap(1, 2);
        }
        let [w, h] = self.size;
        let bounds = |i: usize, limit: u32| {
            let v = p.map(|q| q[i]);
            let lo = v[0].min(v[1]).min(v[2]).ceil() as u32;
            let hi = v[0].max(v[1]).max(v[2]).floor() as u32;
            lo..=hi.min(limit - 1)
        };
        let edges = [(p[1], p[2]), (p[2], p[0]), (p[0], p[1])];
        let open = edges.map(|(a, b)| b[1] > a[1] || (a[1] == b[1] && b[0] < a[0]));
        let xs = bounds(0, w);
        for y in bounds(1, h) {
            for x in xs.clone() {
                let weights = edges.map(|(a, b)| edge(a, b, [x as f32, y as f32]));
                if (0..3).any(|i| weights[i] < 0. || (weights[i] == 0. && open[i])) {
                    continue;
                }
                let sample = |i: usize, limit: u32| {
                    let coord = uv[0][i]
                        + ((uv[1][i] - uv[0][i]) * weights[1] + (uv[2][i] - uv[0][i]) * weights[2])
                            / area.abs();
                    (coord as u32).min(limit - 1)
                };
                let src_at = (sample(1, h) as usize * w as usize + sample(0, w) as usize) * 4;
                let dst_at = (y as usize * w as usize + x as usize) * 4;
                over(
                    &mut self.out[dst_at..dst_at + 4],
                    &self.src[src_at..src_at + 4],
                    self.opacity,
                );
            }
        }
    }
}

pub(in super::super) fn triangles(kind: i32, step: u32, src: &[u8], size: [u32; 2]) -> Vec<u8> {
    let incoming = match kind {
        30 | 31 | 34 | 35 => false,
        32 | 33 | 36 | 37 => true,
        _ => unreachable!("not a TriangleBreak transition: {kind}"),
    };
    if step == 0 || step >= 1023 {
        return if incoming == (step == 0) {
            vec![0; src.len()]
        } else {
            src.to_vec()
        };
    }
    let opacity = match kind {
        31 | 35 => 255 - (step >> 2),
        33 | 37 => step >> 2,
        _ => 255,
    };
    let phase = if incoming { 1024 - step } else { step };
    let motion = Motion::new(phase, size, kind >= 34);
    let mut rng = super::super::Random::seeded(SEED).0;
    let mut canvas = Canvas {
        size,
        src,
        out: vec![0; src.len()],
        opacity,
    };
    let halves = [
        [[-32., -32.], [32., -32.], [-32., 32.]],
        [[32., -32.], [32., 32.], [-32., 32.]],
    ];
    for y in (0..size[1]).step_by(64) {
        for x in (0..size[0]).step_by(64) {
            let center = [x as f32 + 32., y as f32 + 32.];
            for local in halves {
                let p = motion.piece(&mut rng, center, local);
                let uv = local.map(|[x, y]| [center[0] + x, center[1] + y]);
                canvas.triangle(p, uv);
            }
        }
    }
    canvas.out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn two_displacements_share_the_same_first_rotated_piece() {
        // 0x7d8f gives the initial 248,511,4 phases (124,255,2 at
        // midpoint) and, for TriangleBreak3, direction 88. Coordinates
        // below use sequential axis rotations, independent of the raster.
        for (scattered, expected, next) in [
            (
                false,
                [
                    [-17.253, -14.64364],
                    [-14.11431, 49.27921],
                    [46.62621, -17.78305],
                ],
                0x5b0b2658,
            ),
            (
                true,
                [
                    [58.82771, 114.49073],
                    [61.9664, 178.41358],
                    [122.70691, 111.35132],
                ],
                0xe0d29d15,
            ),
        ] {
            let mut rng = super::super::super::Random::seeded(SEED).0;
            let motion = Motion::new(512, [128, 128], scattered);
            let got = motion.piece(
                &mut rng,
                [32., 32.],
                [[-32., -32.], [32., -32.], [-32., 32.]],
            );
            for (actual, want) in got
                .into_iter()
                .flatten()
                .zip(expected.into_iter().flatten())
            {
                assert!((actual - want).abs() < 0.001, "{actual} != {want}");
            }
            assert_eq!(rng.next_u32(), next);
        }
    }

    #[test]
    fn reversed_winding_has_coverage_and_shared_edges_blend_once() {
        let src: Vec<u8> = (0..4)
            .flat_map(|y| (0..4).flat_map(move |x| [x, y, 2, 255]))
            .collect();
        let mut canvas = Canvas {
            src: &src,
            size: [4, 4],
            out: vec![0; src.len()],
            opacity: 128,
        };
        let a = [[0., 0.], [4., 0.], [0., 4.]];
        let b = [[4., 0.], [0., 4.], [4., 4.]];
        canvas.triangle(a, a);
        canvas.triangle(b, b);
        for (actual, original) in canvas.out.chunks_exact(4).zip(src.chunks_exact(4)) {
            assert_eq!(&actual[..3], &original[..3]);
            assert_eq!(actual[3], 128);
        }
        // A separate overlapping piece must accumulate alpha and use the
        // second piece's own UVs, unlike the diagonal shared by a and b.
        canvas.triangle(a, [[3.8, 1.2]; 3]);
        assert_eq!(&canvas.out[..4], &[2, 1, 2, 192]);
        assert_eq!(&canvas.out[60..], &[3, 3, 2, 128]);
    }

    #[test]
    fn both_families_reseed_and_reverse_motion_without_reversing_alpha() {
        let size = [117, 91];
        let src = [12, 34, 56, 255].repeat(117 * 91);
        let mut frames = Vec::new();
        for out_kind in [30, 34] {
            let image = triangles(out_kind, 64, &src, size);
            assert_eq!(image, triangles(out_kind + 2, 960, &src, size));
            let fade_out = triangles(out_kind + 1, 64, &src, size);
            let fade_in = triangles(out_kind + 3, 960, &src, size);
            let alphas =
                |pixels: &Vec<u8>, alpha: u8| pixels.chunks_exact(4).any(|px| px[3] == alpha);
            assert!(alphas(&image, 0) && alphas(&image, 255));
            assert!(alphas(&fade_out, 239) && alphas(&fade_in, 240));
            assert_eq!(image, triangles(out_kind, 64, &src, size));
            assert_eq!(triangles(out_kind, 0, &src, size), src);
            assert_eq!(triangles(out_kind + 3, 1023, &src, size), src);
            frames.push(image);
        }
        assert_ne!(frames[0], frames[1]);
    }
}
