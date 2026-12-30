// SPDX-License-Identifier: MPL-2.0
//! Mesh, texture and trail bakes select renderer rotation/scale and
//! translation independently. The legacy bool overload passes 0 or 1
//! to the options overload. Neither option changes the simulation space.
use super::*;
use crate::native::gfx::{MeshData, SubMesh};
use crysirror_vfx::Particle;
use glam::{Mat4, Quat, Vec3, Vec4};

pub(super) fn renderer_matrix(world: Mat4, options: i32) -> Mat4 {
    let mut out = if options & 1 != 0 {
        world
    } else {
        Mat4::IDENTITY
    };
    out.w_axis = if options & 2 != 0 {
        world.w_axis
    } else {
        Vec4::W
    };
    out
}

pub(super) struct Frame {
    pub renderer: Mat4,
    world: Mat4,
    normal: Mat4,
    engine: Mat4,
}

impl Frame {
    fn new(frame: &Published, world: Mat4, options: i32) -> R<Self> {
        let renderer = renderer_matrix(world, options);
        let world = renderer * world.inverse();
        let normal = world.inverse().transpose();
        let engine = world * space::to_world(frame);
        if !engine.is_finite() || !normal.is_finite() {
            return Err(host("invalid particle bake transform"));
        }
        Ok(Self {
            renderer,
            world,
            normal,
            engine,
        })
    }

    pub(super) fn capture(
        e: &Engine,
        vm: &mut Runtime,
        ps: i32,
        world: Mat4,
        options: i32,
    ) -> R<(Self, Vec<Particle>)> {
        collision::advance(e, vm, ps)?;
        let simulation = particle_io_frame(e, vm, ps)?;
        let fields = effective_fields(e, vm, ps)?;
        let mut rows = current::rows(e, ps, &simulation, &fields, true, true)?;
        let frame = Self::new(&simulation, world, options)?;
        for p in &mut rows {
            frame.convert(p);
        }
        Ok((frame, rows))
    }

    fn convert(&self, p: &mut Particle) {
        p.position = self.engine.transform_point3(p.position.into()).to_array();
        p.previous_position = self
            .engine
            .transform_point3(p.previous_position.into())
            .to_array();
        p.velocity = self.engine.transform_vector3(p.velocity.into()).to_array();
    }

    pub(super) fn billboard(&self, camera: Quat, rotation: f32) -> (Vec3, Vec3, Vec3) {
        let q = camera * Quat::from_rotation_z(-rotation);
        (
            self.world.transform_vector3(q * Vec3::X),
            self.world.transform_vector3(q * Vec3::Y),
            self.normal
                .transform_vector3(q * -Vec3::Z)
                .normalize_or_zero(),
        )
    }
}

fn quads(frame: &Frame, camera: Quat, rows: &[Particle]) -> MeshData {
    let mut data = MeshData::default();
    let mut indices = Vec::with_capacity(rows.len() * 6);
    for p in rows {
        let center = Vec3::from(p.position);
        let (right, up, normal) = frame.billboard(camera, p.rotation);
        let r = right * (p.size[0] * 0.5);
        let u = up * (p.size[1] * 0.5);
        let base = data.positions.len() as u32;
        for (corner, uv) in [
            (-r - u, Vec4::ZERO),
            (r - u, Vec4::X),
            (r + u, Vec4::X + Vec4::Y),
            (-r + u, Vec4::Y),
        ] {
            data.positions.push(center + corner);
            data.normals.push(normal);
            data.colors.push(p.color);
            data.uv[0].push(uv);
        }
        indices.extend([base, base + 2, base + 1, base, base + 3, base + 2]);
    }
    data.submeshes.push(SubMesh {
        topology: 0,
        indices,
        base_vertex: 0,
    });
    data.recalculate_bounds();
    data
}

pub(super) fn target(e: &Engine, a: &[Value]) -> R<(i32, i32, Mat4, Quat)> {
    let w = e.world()?;
    let go = w.owner(w.id(&a[0])?)?;
    let mesh = w.id(&a[1])?;
    let camera = w.id(&a[2])?;
    if w.obj(mesh)?.class != 43 || w.obj(camera)?.class != 20 {
        return Err(host("BakeMesh requires a mesh and camera"));
    }
    let ps = w
        .go(go)?
        .components
        .iter()
        .copied()
        .find(|&c| {
            w.obj(c)
                .is_ok_and(|o| o.class == crate::particles::PARTICLE_SYSTEM)
        })
        .ok_or_else(|| host("BakeMesh renderer has no ParticleSystem"))?;
    Ok((
        mesh,
        ps,
        w.world_matrix(w.transform_of(go)?)?,
        w.world_rotation(w.transform_of(w.owner(camera)?)?)?,
    ))
}

pub(super) fn mesh(e: &Engine, vm: &mut Runtime, a: &[Value]) -> R<Option<Value>> {
    let (mesh, ps, world, camera) = target(e, a)?;
    let (frame, rows) = Frame::capture(e, vm, ps, world, a[3].as_i32()?)?;
    let data = quads(&frame, camera, &rows);
    e.gfx()?.store_mesh(mesh, data);
    Ok(None)
}

#[test]
fn bake_flags_locate_the_same_world_point_from_world_and_anchored_rows() -> R<()> {
    let world = Mat4::from_scale_rotation_translation(
        Vec3::new(2., 3., 4.),
        Quat::from_rotation_z(std::f32::consts::FRAC_PI_2),
        Vec3::new(10., -2., 3.),
    );
    let anchor = Mat4::from_rotation_translation(Quat::from_rotation_x(0.2), Vec3::Y * 8.);
    let position = Vec3::new(1., 2., 3.);
    let velocity = Vec3::new(-1., 1., 2.);
    let rotated = world.transform_vector3(position);
    let rotated_velocity = world.transform_vector3(velocity);
    let translation = world.w_axis.truncate();
    for local in [true, false] {
        let frame = Published {
            system: Default::default(),
            engine: Mat4::from_rotation_translation(Quat::from_rotation_y(0.3), Vec3::Y),
            unity: anchor,
            local,
        };
        let simulation = if local {
            anchor.inverse() * world
        } else {
            world
        };
        let spec = &frame.system;
        let em = spec.emitters[0].compile(&spec.parameters).unwrap();
        let mut particle =
            crysirror_vfx::spawn_particle(&em, 1, Mat4::IDENTITY.to_cols_array_2d()).unwrap();
        particle.position =
            engine_point(&frame, simulation.transform_point3(position), true).to_array();
        particle.previous_position = particle.position;
        particle.velocity =
            engine_point(&frame, simulation.transform_vector3(velocity), false).to_array();
        for (bits, expected, speed) in [
            (0, position, velocity),
            (1, rotated, rotated_velocity),
            (2, position + translation, velocity),
            (3, rotated + translation, rotated_velocity),
        ] {
            let mut row = particle.clone();
            let output = Frame::new(&frame, world, bits)?;
            output.convert(&mut row);
            assert!(Vec3::from(row.position).abs_diff_eq(expected, 1e-5));
            assert_eq!(row.position, row.previous_position);
            assert!(Vec3::from(row.velocity).abs_diff_eq(speed, 1e-5));
        }
        assert!(Frame::new(&frame, Mat4::from_scale(Vec3::Y), 0).is_err());
    }
    Ok(())
}

#[test]
fn nonuniform_billboard_keeps_its_two_dimensions_and_camera_normal() -> R<()> {
    let frame = Published {
        system: Default::default(),
        engine: Mat4::IDENTITY,
        unity: Mat4::IDENTITY,
        local: false,
    };
    let world = Mat4::from_scale_rotation_translation(
        Vec3::new(3., 2., 0.5),
        Quat::from_rotation_y(0.4),
        Vec3::new(5., 0., 1.),
    );
    let spec = &frame.system;
    let em = spec.emitters[0].compile(&spec.parameters).unwrap();
    let mut particle =
        crysirror_vfx::spawn_particle(&em, 1, Mat4::IDENTITY.to_cols_array_2d()).unwrap();
    particle.position = [3., 1., 2.];
    particle.size = [2., 5.];
    particle.rotation = 0.4;
    let output = Frame::new(&frame, world, 0)?;
    output.convert(&mut particle);
    let camera = Quat::from_rotation_x(0.3);
    let mesh = quads(&output, camera, &[particle]);
    let points: Vec<_> = mesh
        .positions
        .iter()
        .map(|p| world.transform_point3(*p))
        .collect();
    assert_eq!(points.len(), 4);
    assert!(((points[0] + points[2]) * 0.5).abs_diff_eq(Vec3::new(-3., 1., 2.), 1e-5));
    assert!((points[0].distance(points[1]) - 2.).abs() < 1e-5);
    assert!((points[0].distance(points[3]) - 5.).abs() < 1e-5);
    let normal = world
        .inverse()
        .transpose()
        .transform_vector3(mesh.normals[0])
        .normalize();
    assert!(normal.abs_diff_eq(camera * -Vec3::Z, 1e-5));
    Ok(())
}
