// SPDX-License-Identifier: MPL-2.0
//! SYS4443 gfx_model_compose_world (48CF50), draw (49E0E0). Models have
//! their own handle map. A mesh slot owns its clock; handles don't own it.
use super::*;
use crate::age::live::Target;
use crate::scene::Layers;
use crysirror_core::service::HostServices;
use crysirror_scene::projected_mesh::{MeshFrame, MeshImage, MeshProgram, Part, Vertex};
use glam::Mat3;

#[derive(Default, Serialize, Deserialize)]
pub(crate) struct Models {
    records: BTreeMap<i32, Model>,
    delta: u32,
}

#[derive(Serialize, Deserialize)]
struct Model {
    slot: Option<u32>,
    mode: i32,
    color: [u8; 4],
    pivot: Vec3,
    scale: Vec3,
    translation: Vec3,
    axes: Mat4,
    #[serde(default)]
    rotation: Vec4,
    #[serde(default)]
    targets: [Option<Target>; 3],
    #[serde(default)]
    elapsed: Option<u64>,
    control: i32,
}
impl Default for Model {
    fn default() -> Self {
        Self {
            slot: None,
            mode: 0,
            color: [255; 4],
            pivot: Vec3::ZERO,
            scale: Vec3::ONE,
            translation: Vec3::ZERO,
            axes: Mat4::IDENTITY,
            rotation: Vec4::ZERO,
            targets: [None; 3],
            elapsed: None,
            control: 0,
        }
    }
}
impl Model {
    fn pending(&self) -> bool {
        self.targets.iter().any(Option::is_some)
    }
    fn base(&self) -> [Vec4; 3] {
        [
            self.scale.extend(0.),
            self.rotation,
            self.translation.extend(0.),
        ]
    }
    fn set(&mut self, channel: usize, value: Vec4) {
        match channel {
            0 => self.scale = value.truncate(),
            1 => self.rotation = value,
            2 => self.translation = value.truncate(),
            _ => unreachable!(),
        }
    }
    fn sample(&mut self, dt: u32, force: bool) {
        if !self.pending() {
            return;
        }
        // One clock at +18 for all three independent destination channels.
        let elapsed = self.elapsed.map_or(0, |n| n.saturating_add(u64::from(dt)));
        self.elapsed = Some(elapsed);
        for (i, base) in self.base().into_iter().enumerate() {
            if let Some(t) = self.targets[i] {
                let (value, done) = t.at(base, elapsed, force);
                if done {
                    self.set(i, value);
                    self.targets[i] = None;
                }
            }
        }
        if !self.pending() {
            self.elapsed = None;
            self.control &= !1;
        }
    }
    // D3DX row-vector order transposed to glam. The replaceable rotation
    // follows scaling, whereas the accumulated 33e axes precede scaling.
    fn world(&self) -> Mat4 {
        let mut shown = self.base();
        if let Some(elapsed) = self.elapsed {
            for (value, track) in shown.iter_mut().zip(self.targets) {
                if let Some(t) = track {
                    *value = t.at(*value, elapsed, false).0;
                }
            }
        }
        let [scale, angle, translation] = shown;
        let rotation = angle
            .truncate()
            .try_normalize()
            .map_or(Mat4::IDENTITY, |axis| {
                Mat4::from_axis_angle(axis, angle.w.to_radians())
            });
        Mat4::from_translation(self.pivot + translation.truncate())
            * rotation
            * Mat4::from_scale(scale.truncate())
            * self.axes
            * Mat4::from_translation(-self.pivot)
    }
    fn mesh<'a>(&self, w: &'a Weather) -> Option<&'a Mesh> {
        w.meshes.get(w.slots.get(&self.slot?)?)
    }
}

impl Models {
    pub(crate) fn valid(&self) -> bool {
        self.records.len() <= 65536
            && self.records.values().all(|m| {
                m.world().is_finite() && m.targets.iter().flatten().all(|t| t.value.is_finite())
            })
    }
    pub(crate) fn is_empty(&self) -> bool {
        !self.records.values().any(|m| m.slot.is_some())
    }
    fn record(&mut self, id: i32) -> Result<&mut Model> {
        ensure!(
            self.records.len() < 65536 || self.records.contains_key(&id),
            "AGE model handle budget"
        );
        Ok(self.records.entry(id).or_default())
    }
    pub(crate) fn clear(&mut self) {
        self.records.clear();
    }
    pub(crate) fn erase(&mut self, first: i32, count: i32) {
        let end = i64::from(first) + i64::from(count);
        self.records
            .retain(|&k, _| k < first || i64::from(k) >= end);
    }
    pub(crate) fn detach(&mut self, id: i32, flags: i32) -> Result<()> {
        self.record(id)?.control = flags;
        Ok(())
    }
    pub(crate) fn restart(&mut self) {
        for m in self.records.values_mut().filter(|m| m.pending()) {
            m.elapsed = None;
        }
    }
    pub(crate) fn force(&mut self, flags: u32) {
        if flags & 2 == 0 {
            for m in self.records.values_mut() {
                if m.control & 1 == 0 || flags & 4 != 0 {
                    m.sample(0, true);
                }
            }
        }
    }
    pub(crate) fn running(&self, w: &Weather) -> bool {
        self.records
            .values()
            .any(|m| m.control & 1 == 0 && m.pending() && m.mesh(w).is_some())
    }
    pub(super) fn tick(&mut self, w: &Weather, dt: u32) -> bool {
        self.delta = dt;
        dt != 0
            && self.records.values().any(|m| {
                m.mesh(w)
                    .is_some_and(|mesh| m.pending() || mesh.animation.active())
            })
    }
}

impl Script {
    pub(in crate::age) fn model_op(&self, s: &mut State, op: u32, a: [Arg; 11]) -> Result<Output> {
        ensure!(
            self.bytes.starts_with(b"SYS4") && &self.bytes[..7] >= b"SYS4443".as_slice(),
            "AGE model command predates SYS4443"
        );
        let n = |i: usize| self.num(s, a[i]);
        let f = |i: usize| -> Result<f32> {
            let v = self.float(s, a[i])? as f32;
            ensure!(v.is_finite(), "nonfinite AGE model operand");
            Ok(v)
        };
        let id = n(0)?;
        match op {
            0x330 => {
                let slot = n(1)? as u32;
                s.age.models.record(id)?.slot = Some(slot);
            }
            0x332 => {
                let mode = n(1)?;
                let color = s.age.effect_color(id, n(2)?, n(3)?);
                let m = s.age.models.record(id)?;
                m.mode = mode;
                m.color = color;
            }
            0x334 => {
                let m = s.age.models.record(id)?;
                m.scale = Vec3::ONE;
                m.rotation = Vec4::ZERO;
                m.axes = Mat4::IDENTITY;
                m.translation = Vec3::ZERO;
            }
            0x335..=0x33a => {
                let timed = op >= 0x338;
                let channel = ((op - 0x335) % 3) as usize;
                let i = if timed { 3 } else { 1 };
                let mut value = Vec4::new(f(i)?, f(i + 1)?, f(i + 2)?, 0.);
                if channel == 0 {
                    value /= 100.;
                } else if channel == 1 {
                    value.w = f(i + 3)?;
                }
                if timed {
                    let target = Target {
                        value,
                        delay: n(1)? as u32,
                        duration: n(2)? as u32,
                    };
                    let m = s.age.models.record(id)?;
                    if m.slot.is_some() {
                        m.elapsed = None;
                        m.targets[channel] = Some(target);
                    }
                } else {
                    s.age.models.record(id)?.set(channel, value);
                }
            }
            0x33b => {
                let pivot = Vec3::new(f(1)?, f(2)?, f(3)?);
                s.age.models.record(id)?.pivot = pivot;
            }
            0x33e => {
                let axis = Vec3::new(f(1)?, f(2)?, f(3)?);
                let rotation = Mat4::from_axis_angle(
                    axis.try_normalize().context("null AGE rotation axis")?,
                    f(4)?.to_radians(),
                );
                let m = s.age.models.record(id)?;
                m.axes = rotation * m.axes;
            }
            _ => unreachable!(),
        }
        s.scene.dirty = true;
        Ok(Output::Continue)
    }
}

// As for AGE polygons, multiply and interpolate material channels in
// gamma space. A missing material sampler is opaque white.
const SHADER: &str = "uniform sampler2D surface0;\nvarying vec2 texCoord;\nvarying vec4 diffuse;\nvoid main(){gl_FragColor=texture2D(surface0,texCoord)*diffuse;}";
impl Weather {
    pub(crate) fn sync_textures(
        &mut self,
        h: &mut dyn HostServices,
        client: ClientId,
        retire: &mut Vec<String>,
    ) -> Result<()> {
        let mut needed = BTreeMap::new();
        for m in self.meshes.values() {
            for (&file, image) in &m.images {
                needed.insert(file, image);
            }
        }
        self.texture_paths.retain(|id, path| {
            if needed.contains_key(id) {
                true
            } else {
                retire.push(path.clone());
                false
            }
        });
        for (file, image) in needed {
            if self.texture_paths.contains_key(&file) {
                continue;
            }
            let [w, height] = image.size;
            let path =
                h.upload_rgba_lease(client, 0x8000_0000 | file, w, height, image.rgba.clone())?;
            self.texture_paths.insert(file, path.relative().to_string());
        }
        Ok(())
    }

    fn project_model(
        &self,
        model: &Model,
        mesh: &Mesh,
        clock: u64,
        size: [u32; 2],
    ) -> Result<MeshFrame> {
        let [w, h] = size.map(|x| x as f32);
        let tint = Vec4::from_array(model.color.map(f32::from)) / 255.;
        let bones = mesh.animation.pose(clock, model.world())?;
        let mut frame = MeshFrame {
            size: [w, h],
            parts: vec![],
        };
        self.append_mesh(&mut frame, mesh, &bones, tint, self.ambient)?;
        self.project_frame(frame)
    }

    // 4.82J leaf_particle_draw_model (49c800) and update (49d860).
    // Keep all parts in one depth buffer, in source order. The colour's
    // alpha is replaced by the height fade, not multiplied by it.
    pub(super) fn draw_cmo_leaves(&self, layers: &mut Layers, size: [u32; 2]) -> Result<()> {
        if self.leaves.is_empty() {
            return Ok(());
        }
        let mut frame = MeshFrame {
            size: size.map(|v| v as f32),
            parts: vec![],
        };
        let tint = Vec4::from_array(self.effect.leaf.map(f32::from)) / 255.;
        for leaf in &self.leaves {
            let mesh = self
                .meshes
                .get(&leaf.file)
                .context("missing AGE leaf mesh")?;
            ensure!(!mesh.colors.is_empty(), "legacy leaf on CMO display");
            let rot = Quat::from_euler(EulerRot::YXZ, leaf.angles.y, leaf.angles.x, leaf.angles.z);
            let world = Mat4::from_scale_rotation_translation(Vec3::splat(leaf.scale), rot, leaf.p);
            self.append_mesh(
                &mut frame,
                mesh,
                &[world],
                tint.truncate().extend(fade(leaf.p.y)),
                self.effect_ambient(),
            )?;
        }
        let frame = self.project_frame(frame)?;
        if !frame.parts.is_empty() {
            let mut id = 0x7100_0003u32;
            while layers.contains_key(&id) {
                id += 4;
            }
            layers.insert(
                id,
                json!({"id":id,"blend":self.effect.blend(),"rect":[0,0,size[0],size[1]],
                "order":[self.order[1],-2],"paint":{"kind":"projected_mesh","frame":frame}}),
            );
        }
        Ok(())
    }

    fn append_mesh(
        &self,
        frame: &mut MeshFrame,
        mesh: &Mesh,
        bones: &[Mat4],
        tint: Vec4,
        ambient: Vec3,
    ) -> Result<()> {
        ensure!(
            frame.parts.len() + mesh.groups.len() <= 65536,
            "AGE mesh part budget"
        );
        let cmo = !mesh.colors.is_empty();
        for group in &mesh.groups {
            let world = *bones
                .get(group.frame)
                .context("missing AGE mesh transform")?;
            let matrix = Mat3::from_mat4(world);
            let normals = if matrix.determinant() == 0. {
                Mat3::ZERO
            } else {
                matrix.inverse().transpose()
            };
            let mut part = Part {
                vertices: vec![],
                indices: vec![],
                texture: None,
                blend: None,
                add: [0.; 3],
                linear: true,
                program: Some(MeshProgram {
                    glsl: SHADER.to_owned(),
                    varyings: vec!["texCoord".into(), "diffuse".into()],
                    params: vec![],
                    images: vec![MeshImage {
                        asset: mesh
                            .texture_ids
                            .get(&group.material)
                            .map(|file| {
                                self.texture_paths
                                    .get(file)
                                    .cloned()
                                    .context("unpublished AGE model texture")
                            })
                            .transpose()?,
                        linear: true,
                        repeat: true,
                    }],
                }),
                depth_test: true,
                depth_write: true,
            };
            let (diffuse, emissive) = mesh.materials[group.material];
            let mut ids = BTreeMap::new();
            for triangle in &mesh.triangles[group.faces.clone()] {
                for &i in triangle {
                    let id = ids.entry(i).or_insert_with(|| {
                        let (p, n, uv) = mesh.local[i];
                        // Fixed function D3D9 lighting does not renormalize
                        // the inverse transpose after a non-uniform scale.
                        let n = normals * n;
                        let n = if cmo { n.normalize_or_zero() } else { n };
                        let light = self
                            .lights
                            .values()
                            .fold(ambient, |c, l| c + l.rgb * (-n.dot(l.direction)).max(0.));
                        let color = if cmo {
                            // BasicEffect premultiplies the diffuse and emissive terms.
                            // Keep values above one until the texture has been sampled.
                            let vertex = Vec4::from_array(mesh.colors[i].map(f32::from)) / 255.;
                            (emissive + light * tint.truncate()).extend(1.) * tint.w * vertex
                        } else {
                            ((emissive + light * diffuse.truncate()).extend(diffuse.w) * tint)
                                .clamp(Vec4::ZERO, Vec4::ONE)
                        };
                        let id = part.vertices.len() as u32;
                        part.vertices.push(Vertex {
                            position: world.transform_point3(p).extend(1.).to_array(),
                            uv: uv.to_array(),
                            // The shader already multiplies the texel by diffuse.
                            // LayerVertex.color is a second, linear-space multiplier.
                            color: [1.; 4],
                            varyings: vec![[uv.x, uv.y, 0., 0.], color.to_array()],
                        });
                        id
                    });
                    part.indices.push(*id);
                }
            }
            frame.parts.push(part);
        }
        Ok(())
    }

    fn project_frame(&self, frame: MeshFrame) -> Result<MeshFrame> {
        let [w, h] = frame.size;
        let [angle, near, far] = self.projection;
        let projection = Mat4::perspective_lh(angle.to_radians(), w / h, near, far);
        // Let the shared projector clip in homogeneous space first. Native
        // culling uses screen-space winding after the Y-axis inversion.
        let mut projected = frame.project_homogeneous(projection * self.view, false)?;
        for part in &mut projected.parts {
            let mut n = 0;
            for i in (0..part.indices.len()).step_by(3) {
                let tri = [part.indices[i], part.indices[i + 1], part.indices[i + 2]];
                if self.visible(tri.map(|k| {
                    let [x, y, _, _] = part.vertices[k as usize].position;
                    [x, y]
                })) {
                    part.indices[n..n + 3].copy_from_slice(&tri);
                    n += 3;
                }
            }
            part.indices.truncate(n);
        }
        projected.parts.retain(|p| !p.indices.is_empty());
        Ok(projected)
    }
}
impl Display {
    pub(crate) fn draw_models(&mut self, layers: &mut Layers, size: [u32; 2]) -> Result<()> {
        let mut key = 0x7200_0000u32;
        let w = &mut self.weather;
        let dt = std::mem::take(&mut self.models.delta);
        let mut faces = 0usize;
        for (&id, model) in &mut self.models.records {
            let Some(slot) = model.slot else { continue };
            let Some(mesh) = w.slots.get(&slot).and_then(|f| w.meshes.get(f)) else {
                continue;
            };
            faces += mesh.groups.iter().map(|g| g.faces.len()).sum::<usize>();
            ensure!(faces <= 262144, "AGE drawn model triangle budget");
            let time = w.clocks.entry(slot).or_default();
            *time = time.saturating_add(u64::from(dt));
            let now = *time;
            model.sample(dt, false);
            let frame = w.project_model(model, mesh, now, size)?;
            if frame.parts.is_empty() {
                continue;
            }
            while layers.contains_key(&key) {
                key += 1;
            }
            let blend = Effect {
                mode: model.mode,
                leaf: model.color,
            }
            .blend();
            layers.insert(key,json!({"id":key,"order":[id,-3],"rect":[0,0,size[0],size[1]],"blend":blend,"paint":{"kind":"projected_mesh","frame":frame}}));
            key += 1;
        }
        Ok(())
    }
}

#[cfg(test)]
#[path = "age_model_tests.rs"]
mod tests;
