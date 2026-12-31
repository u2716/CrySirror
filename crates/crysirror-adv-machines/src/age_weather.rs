// SPDX-License-Identifier: MPL-2.0
//! SYS4 D3D9 / D3D11 scene effects. Only file identities and simulation data survive a
//! save. The same asynchronous loader rebuilds the mesh cache on restore.
use super::*;
use glam::{EulerRot, Mat4, Quat, Vec2, Vec3, Vec4};
use serde_json::{Value, json};
use std::f32::consts::{PI, TAU};
#[path = "age_mesh.rs"]
mod mesh;
#[path = "age_model.rs"]
pub(crate) mod model;
pub(crate) use mesh::Mesh;

type Rand = ops::Extra;
fn u(r: &mut Rand) -> f32 {
    (r.random() % 100) as f32 / 100.
}
fn c(r: &mut Rand) -> f32 {
    u(r) - 0.5
}
fn rotation(v: Vec3) -> Quat {
    Quat::from_euler(EulerRot::YXZ, v.x, v.y, v.z)
}
fn fade(y: f32) -> f32 {
    ((5. - y) * PI / 5.).sin().clamp(0., 1.)
}
#[derive(Serialize, Deserialize)]
struct Leaf {
    p: Vec3,
    v: Vec3,
    angles: Vec3,
    spin: Vec3,
    scale: f32,
    file: u32,
}
impl Leaf {
    fn spawn(r: &mut Rand, files: &[u32]) -> Self {
        Self {
            p: Vec3::new(10. * c(r), 5. * u(r), 10. * c(r)),
            v: Vec3::new(0.01 * c(r), -0.01 - 0.01 * u(r), 0.01 * c(r)),
            angles: Vec3::new(u(r), u(r), u(r)) * TAU,
            spin: Vec3::new(c(r), c(r), c(r)) * 0.03,
            scale: 1. + 2. * u(r),
            file: files[r.random() as usize % files.len()],
        }
    }
    fn step(&mut self, r: &mut Rand, files: &[u32], d3d11: bool) {
        self.p += self.v;
        self.angles += self.spin;
        // SYS4482 49D050 still advances the shared rand twice, discarding
        // both jitters. SYS4472 4CDF50 applies them to the next step.
        let (x, z) = (c(r), c(r));
        if !d3d11 {
            self.v.x += 0.001 * x;
            self.v.z += 0.001 * z;
        }
        if self.p.y < 0. {
            *self = Self::spawn(r, files);
            if !d3d11 {
                self.p.y = 5.;
            }
        }
    }
}
#[derive(Serialize, Deserialize)]
struct Drop {
    p: Vec3,
    v: Vec3,
    a: Vec3,
    angles: Vec3,
    scale: f32,
    age: u8,
    life: u8,
}
impl Drop {
    fn spawn(r: &mut Rand) -> Self {
        let velocity = |r: &mut Rand| Vec3::new(u(r) * 0.05, -0.1 * u(r) - 0.1, u(r) * 0.05);
        Self {
            p: Vec3::new(20. * c(r), 10. * u(r), 20. * c(r)),
            v: velocity(r),
            a: velocity(r) * 0.01,
            angles: Vec3::new(0.01 * u(r), 0.01 * u(r), 0.1 + 0.01 * u(r)),
            scale: 1. + 0.1 * u(r),
            age: 0,
            life: 0,
        }
    }
    fn step(&mut self, r: &mut Rand) {
        if self.life == 0 {
            self.p += self.v;
            self.v += self.a;
            if self.p.y < 0. {
                self.life = (15. + 5. * u(r)) as u8;
                self.p.y = 0.01;
                self.scale = 0.;
                self.angles = Vec3::ZERO;
            }
        } else {
            self.age += 1;
            self.scale += 0.01;
            if self.age > self.life {
                *self = Self::spawn(r);
                self.p.y = 10.;
            }
        }
    }
}
#[derive(Default, Serialize, Deserialize)]
struct Snow {
    flakes: Vec<Vec4>,
    texture: u32,
    speed: f32,
    fade: bool,
}
#[derive(Serialize, Deserialize)]
struct Light {
    direction: Vec3,
    rgb: Vec3,
}
// Display colour is distinct from the device's process-lifetime rasterizer state.
#[derive(Clone, Copy, Serialize, Deserialize)]
struct Effect {
    mode: i32,
    leaf: [u8; 4],
}
impl Default for Effect {
    fn default() -> Self {
        Self {
            mode: 0,
            leaf: [255; 4],
        }
    }
}
impl Effect {
    fn blend(self) -> &'static str {
        match self.mode {
            1 => "add",
            2 => "opaque",
            3 => "subtract",
            _ => "normal",
        }
    }
}
#[derive(Default, Clone, Copy)]
enum Cull {
    None,
    Clockwise,
    #[default]
    CounterClockwise,
}
#[derive(Serialize, Deserialize)]
pub(crate) struct Weather {
    #[serde(default)]
    pub(crate) d3d11: bool,
    #[serde(default)]
    effect: Effect,
    #[serde(skip)]
    cull: Cull,
    order: [i32; 2],
    rain: Vec<Drop>,
    snow: Snow,
    leaves: Vec<Leaf>,
    files: Vec<u32>,
    slots: BTreeMap<u32, u32>,
    #[serde(skip)]
    meshes: BTreeMap<u32, Mesh>,
    #[serde(skip)]
    texture_paths: BTreeMap<u32, String>,
    #[serde(default)]
    clocks: BTreeMap<u32, u64>,
    remainder: u32,
    view: Mat4,
    projection: [f32; 3],
    ambient: Vec3,
    lights: BTreeMap<i32, Light>,
}
impl Default for Weather {
    fn default() -> Self {
        Self {
            d3d11: false,
            effect: Effect::default(),
            cull: Cull::default(),
            order: [0; 2],
            rain: vec![],
            snow: Snow::default(),
            leaves: vec![],
            files: vec![],
            slots: BTreeMap::new(),
            meshes: BTreeMap::new(),
            texture_paths: BTreeMap::new(),
            clocks: BTreeMap::new(),
            remainder: 0,
            view: Mat4::IDENTITY,
            projection: [45., 1., 1000.],
            ambient: Vec3::ZERO,
            lights: BTreeMap::new(),
        }
    }
}
const LIMIT: usize = 4096;
fn check_projection([angle, near, far]: [f32; 3]) -> bool {
    angle > 0. && angle < 180. && near > 0. && near < far && far.is_finite()
}
impl Weather {
    pub(super) fn scene_reset(&self) -> Self {
        Self {
            d3d11: self.d3d11,
            cull: self.cull,
            texture_paths: self.texture_paths.clone(),
            effect: self.effect,
            ..Self::default()
        }
    }
    pub(crate) fn inherit_device(&mut self, live: &Self) {
        self.cull = live.cull;
        self.texture_paths.clone_from(&live.texture_paths);
    }
    // SYS4482 4D6740 writes the mesh objects' ambient at gfx+0xD910.
    // The effect display retains the white ambient from 46FA50.
    fn effect_ambient(&self) -> Vec3 {
        if self.d3d11 { Vec3::ONE } else { self.ambient }
    }
    fn light_index_valid(&self, i: i32) -> bool {
        (i as u32) < if self.d3d11 { 3 } else { 10 }
    }
    // D3D9 screen Y grows down. A zero-area primitive has no winding
    // and the rasterizer covers no samples for it.
    pub(super) fn visible(&self, [[ax, ay], [bx, by], [cx, cy]]: [[f32; 2]; 3]) -> bool {
        if matches!(self.cull, Cull::None) {
            return true;
        }
        let area = (f64::from(bx) - f64::from(ax)) * (f64::from(cy) - f64::from(ay))
            - (f64::from(by) - f64::from(ay)) * (f64::from(cx) - f64::from(ax));
        match self.cull {
            Cull::None => true,
            Cull::Clockwise => area <= 0.,
            Cull::CounterClockwise => area >= 0.,
        }
    }
    pub(crate) fn valid(&self) -> bool {
        self.slots.keys().all(|&k| k < 1000)
            && self.clocks.keys().all(|k| self.slots.contains_key(k))
            && self.files.len() <= 1000
            && self.lights.keys().all(|&i| self.light_index_valid(i))
            && self.view.is_finite()
            && self.remainder < 1000
            && check_projection(self.projection)
            && self.rain.len() <= LIMIT
            && self.rain.iter().all(|d| d.age <= d.life && d.life <= 20)
            && self.leaves.len() <= LIMIT
            && self
                .leaves
                .iter()
                .all(|l| self.files.contains(&l.file) && l.scale >= 1.)
            && self.snow.texture < 1000
            && self.snow.flakes.len() <= LIMIT
    }
    fn collect(&mut self) {
        self.meshes
            .retain(|f, _| self.slots.values().any(|v| v == f) || self.files.contains(f));
    }
    pub(crate) fn missing(&self) -> Option<u32> {
        self.slots
            .values()
            .chain(&self.files)
            .copied()
            .find(|f| !self.meshes.contains_key(f))
    }
    fn check_draw(&self, count: usize, files: &[u32]) -> Result<()> {
        let maximum = files
            .iter()
            .filter_map(|k| self.meshes.get(k))
            .map(|m| m.triangles.len())
            .max()
            .unwrap_or(0);
        ensure!(
            maximum.saturating_mul(count) <= 262144,
            "AGE effect triangle budget"
        );
        Ok(())
    }
    pub(crate) fn cache(&mut self, file: u32, mut mesh: Mesh) -> Result<()> {
        ensure!(
            self.meshes
                .values()
                .map(|m| m.triangles.len())
                .sum::<usize>()
                + mesh.triangles.len()
                <= 1_000_000,
            "mesh cache budget"
        );
        // Materials in different X assets can refer to the same AGF.
        // Keep just one immutable allocation per resident catalog entry.
        let mut resident = BTreeMap::new();
        for m in self.meshes.values() {
            resident.extend(m.images.iter().map(|(&id, image)| (id, image)));
        }
        let mut bytes = resident.values().map(|v| v.rgba.len() as u64).sum::<u64>();
        for (&id, image) in &mut mesh.images {
            if let Some(previous) = resident.get(&id) {
                image.clone_from(previous);
            } else {
                bytes += image.rgba.len() as u64;
            }
        }
        ensure!(bytes <= 256 << 20, "AGE resident mesh texture budget");
        self.meshes.insert(file, mesh);
        self.check_draw(self.leaves.len(), &self.files)
    }
}
impl Script {
    pub(super) fn weather_op(&self, s: &mut State, op: u32, a: [Arg; 11]) -> Result<Output> {
        // 4.85Q retains 4.82J's effect display, lights and particle steps.
        s.age.weather.d3d11 = matches!(&self.bytes[..7], b"SYS4482" | b"SYS4485");
        let int = |i: usize| self.num(s, a[i]);
        let float = |i: usize| -> Result<f32> {
            let v = self.float(s, a[i])? as f32;
            ensure!(v.is_finite(), "nonfinite effect argument");
            Ok(v)
        };
        let vec = |i| -> Result<Vec3> { Ok(Vec3::new(float(i)?, float(i + 1)?, float(i + 2)?)) };
        let slot = |i| -> Result<u32> {
            let n = int(i)? as u32;
            ensure!(n < 1000, "invalid effect slot");
            Ok(n)
        };
        let count = || -> Result<usize> {
            let n = int(0)? as usize;
            ensure!(n <= LIMIT, "effect count out of range");
            Ok(n)
        };
        let rgb = |i| -> Result<Vec3> {
            let [_, r, g, b] = int(i)?.to_be_bytes();
            Ok(Vec3::new(r as f32, g as f32, b as f32) / 255.)
        };
        match op {
            0x324 => {
                let w = &mut s.age.weather;
                w.rain = vec![];
                w.leaves = vec![];
                w.files.clear();
                w.snow = Snow::default();
                w.collect();
            }
            0x325 => s.age.weather.order = [int(0)?, int(1)?],
            0x326 => {
                let n = count()?;
                let texture = slot(1)?;
                let speed = float(2)?;
                let fade = int(3)? != 0;
                ensure!((speed * 20.).is_finite(), "invalid snow speed");
                let r = &mut s.age.extra;
                let flakes = (0..n)
                    .map(|_| {
                        Vec4::new(
                            -u(r) * speed * 20.,
                            u(r) * 5.,
                            c(r) * 20.,
                            0.03 * u(r) + 0.03,
                        )
                    })
                    .collect();
                s.age.weather.snow = Snow {
                    flakes,
                    speed,
                    texture,
                    fade,
                };
            }
            0x327 => {
                s.age.weather.rain = (0..count()?)
                    .map(|_| Drop::spawn(&mut s.age.extra))
                    .collect()
            }
            0x328 => {
                let n = count()?;
                let len = int(2)? as u32;
                ensure!((1..=1000).contains(&len), "invalid mesh array length");
                super::vector::check_range(s, a[1], len)?;
                let files = (0..len)
                    .map(|i| {
                        let k = self.key(
                            Arg(
                                a[1].0,
                                a[1].1.checked_add(i).context("mesh index overflow")?,
                            ),
                            false,
                        )?;
                        let id = s.ints.get(&k).copied().unwrap_or_default() as u32;
                        s.age
                            .weather
                            .slots
                            .get(&id)
                            .copied()
                            .with_context(|| format!("unbound leaf mesh {id}"))
                    })
                    .collect::<Result<Vec<_>>>()?;
                let w = &mut s.age.weather;
                w.check_draw(n, &files)?;
                w.leaves = (0..n)
                    .map(|_| Leaf::spawn(&mut s.age.extra, &files))
                    .collect();
                w.files = files;
                w.collect();
            }
            0x329 => {
                let file = int(0)? as u32;
                let k = slot(1)?;
                let w = &mut s.age.weather;
                w.slots.insert(k, file);
                w.clocks.remove(&k);
                w.collect();
                if w.missing().is_some() {
                    s.scene.dirty = true;
                    return Ok(Output::LoadMesh);
                }
            }
            0x32a => {
                let k = slot(0)?;
                s.age.weather.slots.remove(&k);
                s.age.weather.clocks.remove(&k);
                s.age.weather.collect();
            }
            0x32b => {
                s.age.weather.slots.clear();
                s.age.weather.clocks.clear();
                s.age.weather.collect();
            }
            0x32c => {
                let eye = vec(0)?;
                let target = vec(3)?;
                ensure!(
                    (target - eye).cross(Vec3::Y).length_squared() > 0.,
                    "degenerate view"
                );
                let view = Mat4::look_at_lh(eye, target, Vec3::Y);
                ensure!(view.is_finite(), "invalid view");
                s.age.weather.view = view;
            }
            0x32d => {
                let _alpha = int(0)?;
                s.age.weather.ambient = rgb(1)?;
            }
            0x32e | 0x32f => {
                let index = int(0)?;
                // SYS4482 4D8830 / 4C7F80 compare unsigned and warn without
                // changing the display. Older builds have ten D3DLIGHT9s.
                if !s.age.weather.light_index_valid(index) {
                    ensure!(s.age.weather.d3d11, "invalid D3D light");
                    let name = if op == 0x32e {
                        "SetLight"
                    } else {
                        "EraseLight"
                    };
                    eprintln!("AGE: 関数：{name} エラー：無効なインデックス． Index={index}");
                    return Ok(Output::Continue);
                }
                if op == 0x32f {
                    s.age.weather.lights.remove(&index);
                } else {
                    let kind = int(1)?;
                    let position = [
                        self.float(s, a[2])?,
                        self.float(s, a[3])?,
                        self.float(s, a[4])?,
                    ];
                    let dir = vec(5)?;
                    let _alpha = int(8)?;
                    let rgb = rgb(9)?;
                    let range = self.float(s, a[10])?;
                    // BasicEffect::SetLightDirection (4F8740) stores even
                    // a zero vector verbatim. Type, position and range are
                    // read by the opcode but unused by this display.
                    let direction = if s.age.weather.d3d11 {
                        dir
                    } else {
                        ensure!(
                            position.into_iter().all(f64::is_finite) && range.is_finite(),
                            "nonfinite effect argument"
                        );
                        ensure!(kind == 3, "unsupported AGE light type {kind}");
                        dir.try_normalize().context("null light direction")?
                    };
                    s.age.weather.lights.insert(index, Light { direction, rgb });
                }
            }
            0x33d => {
                let p = vec(0)?.to_array();
                ensure!(check_projection(p), "invalid perspective");
                s.age.weather.projection = p;
            }
            0x33f => {
                ensure!(
                    self.bytes.starts_with(b"SYS4") && &self.bytes[..7] >= b"SYS4443".as_slice(),
                    "scene effect colour predates SYS4443"
                );
                let mode = int(0)?;
                let leaf = s.age.effect_color(mode, int(1)?, int(2)?);
                s.age.weather.effect = Effect { mode, leaf };
            }
            0x340 => {
                ensure!(
                    self.bytes.starts_with(b"SYS4448"),
                    "cull mode requires SYS4448"
                );
                s.age.weather.cull = match int(0)? {
                    1 => Cull::None,
                    2 => Cull::Clockwise,
                    _ => Cull::CounterClockwise,
                };
            }
            _ => unreachable!(),
        }
        s.scene.dirty = true;
        Ok(Output::Continue)
    }
}
impl Display {
    pub(crate) fn advance_weather(&mut self, dt: u32) -> bool {
        let w = &mut self.weather;
        let animated = self.models.tick(w, dt);
        let ticks = w.remainder as u64 + dt as u64 * 60;
        w.remainder = (ticks % 1000) as u32;
        if ticks < 1000 || w.leaves.is_empty() && w.rain.is_empty() && w.snow.flakes.is_empty() {
            return animated;
        }
        let r = &mut self.extra;
        for _ in 0..(ticks / 1000).min(100) {
            for d in &mut w.rain {
                d.step(r);
            }
            let delta = w.snow.speed * 0.01;
            for f in &mut w.snow.flakes {
                f.x += delta;
                f.y -= delta;
                if f.y < 0. {
                    *f = Vec4::new(20. * c(r), 5., 20. * c(r), 0.03 * u(r) + 0.03);
                }
            }
            for l in &mut w.leaves {
                l.step(r, &w.files, w.d3d11);
            }
        }
        true
    }
}

struct Camera {
    half: Vec2,
    focal: f32,
    near: f32,
    far: f32,
}
impl Camera {
    fn project(&self, v: Vec3) -> Option<Vec4> {
        if !(self.near..=self.far).contains(&v.z) {
            return None;
        }
        let xy = self.half + Vec2::new(v.x, -v.y) * (self.focal / v.z);
        let z = (self.far / (self.far - self.near)) * (1. - self.near / v.z);
        xy.is_finite().then_some(xy.extend(z).extend(v.z))
    }
}
#[derive(Default)]
struct Batch {
    vertices: Vec<Value>,
    indices: Vec<u32>,
}
fn linear(color: Vec3) -> Vec3 {
    Vec3::from_array(
        color
            .clamp(Vec3::ZERO, Vec3::ONE)
            .to_array()
            .map(|f| crysirror_image::color::srgb8_to_linear((f * 255.).round() as u8)),
    )
}
impl Batch {
    fn quad(&mut self, corners: [Vec4; 4], color: Vec4) {
        let base = self.vertices.len() as u32;
        for (p, uv) in corners
            .into_iter()
            .zip([[0., 0.], [1., 0.], [1., 1.], [0., 1.]])
        {
            self.vertices
                .push(json!({"position":p,"uv":uv,"color":color}));
        }
        self.indices.extend([0, 1, 2, 0, 2, 3].map(|i| base + i));
    }
    fn line(&mut self, camera: &Camera, a: Vec3, b: Vec3, color: Vec4) {
        let (Some(a), Some(b)) = (camera.project(a), camera.project(b)) else {
            return;
        };
        let d = (b - a).truncate().truncate().normalize_or_zero().perp() * 0.5;
        let offset = d.extend(0.).extend(0.);
        self.quad([a + offset, b + offset, b - offset, a - offset], color);
    }
    fn publish(
        self,
        layers: &mut crate::scene::Layers,
        size: [u32; 2],
        order: i32,
        pass: i32,
        texture: Option<&str>,
        blend: &str,
    ) {
        if self.indices.is_empty() {
            return;
        }
        let mut id = 0x71000000 + pass as u32;
        while layers.contains_key(&id) {
            id += 4;
        }
        let mut part = json!({"texture":texture});
        part["vertices"] = Value::Array(self.vertices);
        part["indices"] = Value::Array(self.indices.into_iter().map(Value::from).collect());
        let mut layer = json!({"id":id,"blend":blend,"rect":[0,0,size[0],size[1]],"order":[order,pass-5],"paint":{"kind":"projected_mesh","frame":{"size":size}}});
        layer["paint"]["frame"]["parts"] = Value::Array(vec![part]);
        layers.insert(id, layer);
    }
}
impl Weather {
    pub(crate) fn draw(
        &mut self,
        layers: &mut crate::scene::Layers,
        paths: &BTreeMap<u32, (String, [u32; 2])>,
        size: [u32; 2],
    ) -> Result<()> {
        let [angle, near, far] = self.projection;
        let half = Vec2::new(size[0] as f32, size[1] as f32) * 0.5;
        let camera = Camera {
            // Host pixel centres are D3D11's. Only projected D3D9 effects
            // need the shift; viewport height for the focal length is unchanged.
            half: if self.d3d11 {
                half
            } else {
                half + Vec2::splat(0.5)
            },
            focal: half.y / (angle.to_radians() * 0.5).tan(),
            near,
            far,
        };
        let mut rings = Batch::default();
        let mut streaks = Batch::default();
        let view = |p| self.view.transform_point3(p);
        let rgb = linear(self.effect_ambient());
        for d in &self.rain {
            if d.life == 0 {
                let axis = rotation(d.angles) * Vec3::Y * (0.5 * d.scale);
                streaks.line(
                    &camera,
                    view(d.p + axis),
                    view(d.p - axis),
                    rgb.extend(((10. - d.p.y) * PI / 10.).sin().max(0.) * 0.5),
                );
            } else {
                let point = |i: usize| {
                    let (s, c) = (TAU * i as f32 / 16.).sin_cos();
                    view(d.p + Vec3::new(c, 0., s) * d.scale)
                };
                let color = rgb.extend(1. - d.age as f32 / d.life as f32);
                for i in 0..16 {
                    rings.line(&camera, point(i), point(i + 1), color);
                }
            }
        }
        // Rain is native line geometry, unchanged by triangle culling
        // even though we expand it into screen-space quads.
        let blend = self.effect.blend();
        rings.publish(layers, size, self.order[0], 0, None, blend);
        streaks.publish(layers, size, self.order[1], 1, None, blend);
        // Snow uses the view copied at device setup, initially identity.
        let mut snow = Batch::default();
        self.snow.flakes.sort_by(|a, b| b.z.total_cmp(&a.z));
        if let Some((path, _)) = paths.get(&self.snow.texture) {
            // Both triangles of the projected billboard are clockwise.
            for f in self
                .snow
                .flakes
                .iter()
                .filter(|_| !matches!(self.cull, Cull::Clockwise))
            {
                let Some(p) = camera.project(f.truncate()) else {
                    continue;
                };
                let h = f.w * camera.focal / f.z;
                let color = Vec3::ONE.extend(if self.snow.fade { fade(f.y) } else { 1. });
                snow.quad(
                    [[-h, -h], [h, -h], [h, h], [-h, h]].map(|[x, y]| p + Vec4::new(x, y, 0., 0.)),
                    color,
                );
            }
            snow.publish(layers, size, self.order[1], 2, Some(path), blend);
        }
        if self.d3d11 {
            return self.draw_cmo_leaves(layers, size);
        }
        let tint = Vec4::from_array(self.effect.leaf.map(f32::from)) / 255.;
        let mut leaves = Batch::default();
        for leaf in &self.leaves {
            let Some(mesh) = self.meshes.get(&leaf.file) else {
                return Ok(());
            };
            ensure!(mesh.colors.is_empty(), "CMO leaf on legacy AGE display");
            let rot = rotation(leaf.angles);
            let mut projected = mesh
                .vertices
                .iter()
                .map(|&(p, _, _)| {
                    let v = view(leaf.p + rot * p * leaf.scale);
                    (camera.project(v), None::<u32>)
                })
                .collect::<Vec<_>>();
            for &[i, j, k] in &mesh.triangles {
                let (Some(a), Some(b), Some(c)) = (projected[i].0, projected[j].0, projected[k].0)
                else {
                    continue;
                };
                if !self.visible([a, b, c].map(|p| [p.x, p.y])) {
                    continue;
                }
                for (index, position) in [(i, a), (j, b), (k, c)] {
                    let id = projected[index].1.get_or_insert_with(|| {
                        let (_, normal, mat) = mesh.vertices[index];
                        let (diffuse, emissive) = mesh.materials[mat];
                        let n = (rot * normal) / leaf.scale;
                        let light = self.lights.values().fold(self.ambient, |rgb, l| {
                            rgb + l.rgb * (-n.dot(l.direction)).max(0.)
                        });
                        // SYS4443 0x4747d0 modulates the lit .X leaf in
                        // byte colour space, before the host's sRGB decode.
                        let lit =
                            (emissive + light * diffuse.truncate()).clamp(Vec3::ZERO, Vec3::ONE);
                        let color = linear(lit * tint.truncate())
                            .extend((diffuse.w * tint.w * fade(leaf.p.y)).clamp(0., 1.));
                        let id = leaves.vertices.len() as u32;
                        leaves
                            .vertices
                            .push(json!({"position":position,"color":color,"uv":[0.,0.]}));
                        id
                    });
                    leaves.indices.push(*id);
                }
            }
        }
        leaves.publish(layers, size, self.order[1], 3, None, blend);
        Ok(())
    }
}

#[cfg(test)]
#[path = "age_weather_tests.rs"]
mod tests;
