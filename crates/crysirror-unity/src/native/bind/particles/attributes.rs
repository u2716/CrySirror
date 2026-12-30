// SPDX-License-Identifier: MPL-2.0
//! Unity data outside the shared billboard particle. Index by particle
//! identity, not by slot, since dead particles compact the live array.
use super::*;
use glam::Vec3;

#[derive(Clone, Copy, Default)]
pub(super) struct Attributes {
    pub axis: Option<Vec3>,
    pub mesh: Option<i32>,
    pub flags: Option<i32>,
    pub spin: Option<Vec3>,
    pub size_z: Option<f32>,
    pub rotation_xy: Option<glam::Vec2>,
    pub animated_velocity: Option<Vec3>,
    pub initial_velocity: Option<Vec3>,
    pub parent_seed: Option<i32>,
    pub accumulators: [Option<f32>; 2],
}

impl Attributes {
    pub fn read(e: &Engine, vm: &mut Runtime, value: &Value) -> R<Self> {
        let Value::Struct(row) = value else {
            return Err(host("expected ParticleSystem.Particle"));
        };
        let mut out = Self::default();
        for (field, v) in &row.fields {
            let name = vm
                .assembly(field.assembly)?
                .field(field.token)?
                .name
                .clone();
            match name.as_str() {
                "m_AxisOfRotation" => out.axis = Some(e.layouts.vec3(vm, v)?),
                "m_AnimatedVelocity" => out.animated_velocity = Some(e.layouts.vec3(vm, v)?),
                "m_InitialVelocity" => out.initial_velocity = Some(e.layouts.vec3(vm, v)?),
                "m_ParentRandomSeed" => out.parent_seed = Some(v.as_i32()?),
                "m_EmitAccumulator0" => out.accumulators[0] = Some(f32_arg(v)?),
                "m_EmitAccumulator1" => out.accumulators[1] = Some(f32_arg(v)?),
                "m_Rotation" if matches!(v, Value::Struct(_)) => {
                    out.rotation_xy = Some(e.layouts.vec3(vm, v)?.truncate())
                }
                "m_StartSize" if matches!(v, Value::Struct(_)) => {
                    out.size_z = Some(e.layouts.vec3(vm, v)?.z)
                }
                "m_MeshIndex" => out.mesh = Some(v.as_i32()?),
                "m_Flags" => out.flags = Some(v.as_i32()?),
                "m_AngularVelocity" => {
                    out.spin = Some(match v {
                        Value::F32(angle) => Vec3::Z * *angle,
                        _ => e.layouts.vec3(vm, v)?,
                    })
                }
                _ => {}
            }
        }
        Ok(out)
    }
}

pub(super) fn rows(e: &Engine, id: i32, live: &[crysirror_vfx::Particle]) -> R<Vec<Attributes>> {
    let mut state = e.particles()?;
    let Some(attrs) = state.attributes.get_mut(&id) else {
        return Ok(Vec::new());
    };
    let mut next = HashMap::with_capacity(live.len().min(attrs.len()));
    let rows = live
        .iter()
        .map(|p| {
            if let Some(data) = attrs.get(&p.id) {
                next.insert(p.id, *data);
                *data
            } else {
                Attributes::default()
            }
        })
        .collect();
    *attrs = next;
    Ok(rows)
}
