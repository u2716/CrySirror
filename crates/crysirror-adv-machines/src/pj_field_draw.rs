// SPDX-License-Identifier: MPL-2.0
//! LYRSADV 2019 field billboards. The projected queue is rebuilt from saved
//! particles and planes, with no random draws or mutations on publication.
use super::{Field, Plane};
use crate::scene::Layers;
use serde_json::{Value, json};

const CAPACITY: usize = 1024;
const FIRST_LAYER: u32 = 812830;

struct Camera<'a> {
    plane: &'a Plane,
    rows: [[f32; 3]; 3],
    divider: f32,
    limit: f32,
    slope: f32,
}

struct Quad<'a> {
    texture: &'a str,
    depth: f32,
    foreground: bool,
    rect: [f32; 4],
    opacity: u8,
}

fn dot(a: [f32; 3], b: [f32; 3]) -> f32 {
    let [x, y, z] = std::array::from_fn(|i| f64::from(a[i]) * f64::from(b[i]));
    (x + y + z) as f32
}

impl<'a> Camera<'a> {
    fn new(plane: &'a Plane, origin: [f32; 3]) -> Self {
        // 45DE50 stores a column-major matrix. The separate split distance
        // at +58 uses the last *column*, unlike the particle's projected Z.
        let [(sx, cx), (sy, cy), (sz, cz)] = plane.angles.map(|v| {
            let (s, c) = v.sin_cos();
            (f64::from(s), f64::from(c))
        });
        let rows = [
            [cz * cy, sy * sx * cz - sz * cx, sz * sx + cz * sy * cx],
            [sz * cy, cz * cx + sz * sy * sx, sy * cx * sz - sx * cz],
            [-sy, cy * sx, cx * cy],
        ]
        .map(|r| r.map(|v| v as f32));
        let divider = dot(
            rows.map(|r| r[2]),
            std::array::from_fn(|i| origin[i] - plane.position[i]),
        );
        // 45DFE0 extrapolates the distance at which size reaches zero.
        let [near, far, _, _, start, end, _] = plane.shape.map(f64::from);
        let limit = if end == 0. {
            far
        } else {
            (far * start - near * end) / (start - end)
        } as f32;
        let slope = (start / (f64::from(limit) - near)) as f32;
        Self {
            plane,
            rows,
            divider,
            limit,
            slope,
        }
    }

    fn project<'t>(
        &self,
        position: [f32; 3],
        alpha: f32,
        texture: &'t str,
        size: [u32; 2],
    ) -> Option<Quad<'t>> {
        let p = self.plane;
        let mut opacity = p.alpha * alpha;
        if opacity <= 0. {
            return None;
        }
        // 45E0E0. In fixed-depth mode the Z divisor is replaced before
        // computing radial distance. Neither perspective rejection applies.
        let rel = std::array::from_fn(|i| position[i] - p.position[i]);
        let [x, y, z] = self.rows.map(|r| dot(r, rel));
        let z = if p.mode == 0 { z } else { p.parameter };
        if z == 0. || (p.mode == 0 && z < 0.) {
            return None;
        }
        let depth = dot([x, y, z], [x, y, z]).sqrt();
        if !depth.is_finite() || (p.mode == 0 && depth > self.limit) {
            return None;
        }
        let [near, far, fade_in, fade_out, start, _, focal] = p.shape;
        let screen =
            |v: f32, center: f64| (f64::from(v) * f64::from(focal) / f64::from(z) + center) as f32;
        let (x, y) = (screen(x, 640.), screen(y, 360.));
        let [w, h] = size.map(|v| v as f32);
        // Culling uses full near-plane sizes, not the final half extents.
        if x - w * start >= 1330.
            || x + w * start < -50.
            || y - h * start >= 770.
            || y + h * start < -50.
        {
            return None;
        }
        if depth <= fade_in {
            opacity *= (depth - near) / (fade_in - near);
        } else if depth >= fade_out {
            opacity *= (far - depth) / (far - fade_out);
        }
        if !opacity.is_finite() || opacity <= 0. {
            return None;
        }
        // 45E610 packs the truncated low byte in ARGB, not saturating it.
        let scale = (self.limit - depth) * self.slope;
        let [dx, dy] = [w, h].map(|v| v * scale * 0.5);
        let rect = [x - dx, y - dy, x + dx, y + dy];
        if !rect.iter().all(|v| v.is_finite()) {
            return None;
        }
        Some(Quad {
            texture,
            depth,
            foreground: depth < self.divider,
            rect,
            opacity: (f64::from(opacity) * 255.) as i64 as u8,
        })
    }
}

impl Field {
    pub(in crate::pajamas) fn draw(&self, layers: &mut Layers) {
        if !self.running || self.images.is_empty() || self.planes.is_empty() {
            return;
        }
        let mut queue = Vec::new();
        // 45F890 / 45F7D0 walk plane, emitter, slot in that order. 45E610
        // caps accepted records before sorting and before the two passes.
        let planes = self
            .plane_order
            .iter()
            .filter_map(|id| self.planes.get(id))
            .chain(self.planes.values().filter(|_| self.plane_order.is_empty()));
        'planes: for p in planes.filter(|p| p.alpha > 0.) {
            let camera = Camera::new(p, self.vectors[2]);
            for (file, particle) in self.emitters.visible() {
                let Some((path, size)) = self.images.get(file) else {
                    continue;
                };
                if let Some(quad) = camera.project(particle.position, particle.alpha, path, *size) {
                    queue.push(quad);
                    if queue.len() == CAPACITY {
                        break 'planes;
                    }
                }
            }
        }
        // Native insertion stops at the first depth <= the incoming one.
        queue.reverse();
        queue.sort_by(|a, b| b.depth.total_cmp(&a.depth));
        for foreground in [false, true] {
            publish(layers, &queue, foreground);
        }
    }
}

fn publish(layers: &mut Layers, queue: &[Quad<'_>], foreground: bool) {
    // 45E820 issues a strip per particle. Merge only contiguous same-texture
    // runs in this pass so translucent, overlapping particles keep their order.
    let mut parts = Vec::new();
    let mut ordered = queue
        .iter()
        .filter(|q| q.foreground == foreground)
        .peekable();
    while let Some(first) = ordered.peek() {
        let texture = first.texture;
        let mut vertices = Vec::new();
        let mut indices = Vec::new();
        while let Some(q) = ordered.next_if(|q| q.texture == texture) {
            let base = vertices.len() as u32;
            let [left, top, right, bottom] = q.rect;
            let alpha = f32::from(q.opacity) / 255.;
            for (x, y, u, v) in [
                (left, top, 0., 0.),
                (right, top, 1., 0.),
                (left, bottom, 0., 1.),
                (right, bottom, 1., 1.),
            ] {
                vertices
                    .push(json!({"position":[x,y,0.5,1.0],"uv":[u,v],"color":[1.,1.,1.,alpha]}));
            }
            indices.extend([0, 1, 2, 2, 1, 3].map(|i| base + i));
        }
        let mut part = json!({"texture":texture});
        part["vertices"] = Value::Array(vertices);
        part["indices"] = Value::Array(indices.into_iter().map(Value::from).collect());
        parts.push(part);
    }
    if parts.is_empty() {
        return;
    }
    // 44A8D5 / 44A923: after the other weather effects, before groups 4 / 8.
    let id = FIRST_LAYER + u32::from(foreground);
    let mut layer = json!({"id":id, "order":[i32::from(foreground)-1,id], "rect":[0,0,1280,720],
        "paint":{"kind":"projected_mesh","frame":{"size":[1280,720]}}});
    layer["paint"]["frame"]["parts"] = Value::Array(parts);
    layers.insert(id, layer);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn field() -> Field {
        let mut f = Field::default();
        f.dispatch(0x0403000a, &[0, 0, 0, 0, 0, 0, 0, 0, 50])
            .unwrap();
        f.dispatch(
            0x04030210,
            &[7, 0, 0, 0, 0, 0, 0, 0, 100, 20, 80, 100, 0, 100, 255],
        )
        .unwrap();
        f
    }
    fn add(f: &mut Field, id: i32, texture: &str, z: i32, n: i32) {
        f.emitters
            .register(&[id, 0, n, 0, 0, z, 0, 0, 0, 0, 0, 0, 0], texture.into())
            .unwrap();
        f.images
            .insert(texture.into(), (format!("arc/{texture}"), [20, 10]));
    }

    #[test]
    fn projection_rejects_behind_camera_and_fades_at_both_ends() {
        let f = field();
        let c = Camera::new(&f.planes[&7], f.vectors[2]);
        let project = |z| c.project([0., 0., z], 1., "a", [20, 10]);
        for z in [-5., 0., 100., 101.] {
            assert!(project(z).is_none());
        }
        let near = project(10.).unwrap();
        assert!(near.foreground);
        assert_eq!(near.rect, [631., 355.5, 649., 364.5]);
        assert_eq!(near.opacity, 127);
        let far = project(90.).unwrap();
        assert!(!far.foreground);
        assert_eq!(far.rect, [639., 359.5, 641., 360.5]);
        assert_eq!(far.opacity, 127);
        assert_eq!(project(50.).unwrap().opacity, 255);
        assert!(!project(50.).unwrap().foreground);
    }
    #[test]
    fn fixed_depth_and_rotation_affect_position_and_radial_attenuation() {
        let mut f = field();
        f.dispatch(0x04031205, &[7, 0, 0, 900]).unwrap();
        f.dispatch(0x04031604, &[7, 1, 40]).unwrap();
        let c = Camera::new(&f.planes[&7], f.vectors[2]);
        let q = c.project([30., 0., -200.], 1., "a", [20, 10]).unwrap();
        assert_eq!(q.depth, 50.);
        assert_eq!(q.rect, [635., 432.5, 645., 437.5]);
        assert!(!q.foreground);
        f.dispatch(0x04031604, &[7, 1, 0]).unwrap();
        assert!(
            Camera::new(&f.planes[&7], f.vectors[2])
                .project([0., 0., 20.], 1., "a", [20, 10])
                .is_none()
        );
    }
    #[test]
    fn draw_splits_passes_preserves_equal_depth_order_and_batches_neighbors() {
        let mut f = field();
        add(&mut f, 9, "first", 50, 1);
        add(&mut f, 3, "near", 10, 1);
        add(&mut f, 8, "second", 50, 2);
        add(&mut f, 7, "far", 90, 1);
        f.emitters.start(2, &mut (1, 1)).unwrap();
        let mut layers = Layers::new();
        f.draw(&mut layers);
        assert!(layers.is_empty());
        f.dispatch(0x04030302, &[2]).unwrap();
        f.draw(&mut layers);
        let back = &layers[&FIRST_LAYER];
        let front = &layers[&(FIRST_LAYER + 1)];
        assert_eq!(back["order"][0], -1);
        assert_eq!(front["order"][0], 0);
        let parts = &back["paint"]["frame"]["parts"];
        assert_eq!(parts[0]["texture"], "arc/far");
        assert_eq!(parts[1]["texture"], "arc/second");
        assert_eq!(
            parts[1]["indices"],
            json!([0, 1, 2, 2, 1, 3, 4, 5, 6, 6, 5, 7])
        );
        assert_eq!(parts[2]["texture"], "arc/first");
        let v = &front["paint"]["frame"]["parts"][0]["vertices"][3];
        assert_eq!(v["position"], json!([649., 364.5, 0.5, 1.]));
        assert_eq!(v["uv"], json!([1., 1.]));
        assert_eq!(v["color"][3], json!(127f32 / 255.));
    }

    #[test]
    fn budget_is_shared_and_applies_before_sorting() {
        let mut f = field();
        add(&mut f, 1, "near", 25, 1024);
        add(&mut f, 2, "far", 75, 1);
        f.emitters.start(1024, &mut (1, 1)).unwrap();
        f.dispatch(0x04030302, &[1024]).unwrap();
        let mut layers = Layers::new();
        f.draw(&mut layers);
        assert!(!layers.contains_key(&FIRST_LAYER));
        let part = &layers[&(FIRST_LAYER + 1)]["paint"]["frame"]["parts"][0];
        assert_eq!(part["vertices"].as_array().unwrap().len(), 4096);
    }
}
