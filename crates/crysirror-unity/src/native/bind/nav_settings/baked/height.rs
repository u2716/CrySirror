// SPDX-License-Identifier: MPL-2.0
//! NavMeshData height triangles are separate from the DNAV walkable surface.
//! UnityPlayer Linux x64 0xde99b0 -> 0xe45a70: after the distance test,
//! take the highest clipped triangle strictly below the climb ceiling.
//! The search box extends one cell in each horizontal direction.
use super::{Fields, R, Vec3, host};
use crate::managed::Value;
use std::sync::Arc;

pub(super) struct Heights {
    cell: f32,
    climb: f32,
    vertices: Vec<Vec3>,
    triangles: Vec<[u32; 3]>,
    nodes: Vec<Node>,
}

struct Node {
    low: Vec3,
    high: Vec3,
    start: usize,
    end: usize,
    skip: usize,
}

pub(super) fn vertex(v: &Value) -> Option<Vec3> {
    let p = match v {
        Value::Floats(a) if a.len() == 3 => Vec3::from_slice(a),
        Value::Struct(f) => Vec3::new(
            f.float("x")? as f32,
            f.float("y")? as f32,
            f.float("z")? as f32,
        ),
        _ => return None,
    };
    p.is_finite().then_some(p)
}

impl Heights {
    pub(super) fn read(f: &Fields) -> R<Option<Arc<Self>>> {
        let meshes = match f.get("m_HeightMeshes") {
            None => return Ok(None),
            Some(Value::Array(a)) if a.is_empty() => return Ok(None),
            Some(Value::Array(a)) => a,
            _ => return Err(host("NavMeshData.m_HeightMeshes array")),
        };
        let settings = f
            .fields("m_NavMeshBuildSettings")
            .ok_or_else(|| host("NavMeshData height settings"))?;
        let parameter = |name| {
            settings
                .float(name)
                .map(|v| v as f32)
                .filter(|v| v.is_finite() && *v >= 0.)
                .ok_or_else(|| host(format!("NavMeshData invalid {name}")))
        };
        let mut data = Self {
            cell: parameter("cellSize")?.max(0.001),
            climb: parameter("agentClimb")?,
            vertices: vec![],
            triangles: vec![],
            nodes: vec![],
        };
        for mesh in meshes {
            let Value::Struct(mesh) = mesh else {
                return Err(host("NavMeshData height mesh"));
            };
            let vertices = mesh
                .array("m_Vertices")
                .ok_or_else(|| host("HeightMeshData.m_Vertices"))?;
            let indices = mesh
                .array("m_Indices")
                .ok_or_else(|| host("HeightMeshData.m_Indices"))?;
            if indices.len() % 3 != 0 {
                return Err(host("HeightMeshData incomplete triangle"));
            }
            let base = data.vertices.len();
            for v in vertices {
                data.vertices
                    .push(vertex(v).ok_or_else(|| host("HeightMeshData invalid vertex"))?);
            }
            for triangle in indices.chunks_exact(3) {
                let mut ids = [0; 3];
                for (dst, src) in ids.iter_mut().zip(triangle) {
                    let Value::Int(i) = src else {
                        return Err(host("HeightMeshData non-integer index"));
                    };
                    *dst = usize::try_from(*i)
                        .ok()
                        .filter(|&i| i < vertices.len())
                        .and_then(|i| u32::try_from(base + i).ok())
                        .ok_or_else(|| host("HeightMeshData index out of bounds"))?;
                }
                data.triangles.push(ids);
            }
        }
        if data.triangles.is_empty() {
            return Ok(None);
        }
        // Rebuild a balanced, stackless index. Serialized m_Nodes is an
        // acceleration structure and isn't required for small meshes.
        data.build(0, data.triangles.len());
        Ok(Some(Arc::new(data)))
    }

    fn build(&mut self, start: usize, end: usize) {
        let mut low = Vec3::splat(f32::INFINITY);
        let mut high = -low;
        let vertices = &self.vertices;
        let triangles = &mut self.triangles[start..end];
        for &id in triangles.iter().flatten() {
            let p = vertices[id as usize];
            low = low.min(p);
            high = high.max(p);
        }
        let node = self.nodes.len();
        self.nodes.push(Node {
            low,
            high,
            start,
            end,
            skip: 0,
        });
        if triangles.len() > 8 {
            let axis = if high.x - low.x >= high.z - low.z {
                0
            } else {
                2
            };
            let key = |t: &[u32; 3]| t.iter().map(|&i| vertices[i as usize][axis]).sum::<f32>();
            let mid = triangles.len() / 2;
            triangles.select_nth_unstable_by(mid, |a, b| key(a).total_cmp(&key(b)));
            self.build(start, start + mid);
            self.build(start + mid, end);
        }
        self.nodes[node].skip = self.nodes.len();
    }

    #[cfg(test)]
    fn adjust(&self, p: Vec3) -> Vec3 {
        p.with_y(self.sample(p).unwrap_or(p.y))
    }

    pub(super) fn sample(&self, p: Vec3) -> Option<f32> {
        let lo = p - Vec3::splat(self.cell);
        let hi = p + Vec3::splat(self.cell);
        let ceiling = p.y + self.climb;
        let mut best = f32::NEG_INFINITY;
        let mut index = 0;
        while let Some(node) = self.nodes.get(index) {
            if node.high.x < lo.x
                || node.low.x > hi.x
                || node.high.z < lo.z
                || node.low.z > hi.z
                || node.high.y <= best
                || node.low.y >= ceiling
            {
                index = node.skip;
                continue;
            }
            index += 1;
            if node.skip != index {
                continue;
            }
            for triangle in &self.triangles[node.start..node.end] {
                let y = clipped_max(triangle.map(|i| self.vertices[i as usize]), lo, hi);
                if y > best && y < ceiling {
                    best = y;
                }
            }
        }
        best.is_finite().then_some(best)
    }
}

// Sutherland-Hodgman. A convex triangle gains at most one vertex per
// plane. Strict crossings keep an endpoint on the plane from duplicating.
fn clipped_max(t: [Vec3; 3], lo: Vec3, hi: Vec3) -> f32 {
    let mut a = [Vec3::ZERO; 7];
    let mut b = a;
    a[..3].copy_from_slice(&t);
    let mut count = 3;
    for (axis, bound, sign) in [(0, lo.x, 1.), (0, hi.x, -1.), (2, lo.z, 1.), (2, hi.z, -1.)] {
        let mut last = a[count - 1];
        let mut d = (last[axis] - bound) * sign;
        let mut n = 0;
        for &next in &a[..count] {
            let e = (next[axis] - bound) * sign;
            if (d < 0. && e > 0.) || (d > 0. && e < 0.) {
                b[n] = last.lerp(next, d / (d - e));
                n += 1;
            }
            if e >= 0. {
                b[n] = next;
                n += 1;
            }
            last = next;
            d = e;
        }
        if n == 0 {
            return f32::NEG_INFINITY;
        }
        count = n;
        std::mem::swap(&mut a, &mut b);
    }
    a[..count]
        .iter()
        .map(|p| p.y)
        .fold(f32::NEG_INFINITY, f32::max)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mesh(x: f32, y: f32, incline: f32) -> Value {
        let v = |px: f32, pz: f32| Value::Floats(vec![x + px, y + px * incline, pz]);
        Value::Struct(Fields(vec![
            (
                "m_Vertices".into(),
                Value::Array(vec![v(0., 0.), v(1., 0.), v(1., 1.), v(0., 1.)]),
            ),
            (
                "m_Indices".into(),
                Value::Array([0, 1, 2, 0, 2, 3].map(Value::Int).to_vec()),
            ),
        ]))
    }
    fn fields(meshes: Vec<Value>) -> Fields {
        Fields(vec![
            (
                "m_NavMeshBuildSettings".into(),
                Value::Struct(Fields(vec![
                    ("cellSize".into(), Value::Float(0.125)),
                    ("agentClimb".into(), Value::Float(0.5)),
                ])),
            ),
            ("m_HeightMeshes".into(), Value::Array(meshes)),
        ])
    }

    #[test]
    fn height_uses_clipped_maximum_then_strict_ceiling_across_meshes() {
        let q = Vec3::new(0.5, 0., 0.5);
        let mut meshes: Vec<_> = (1..40).map(|x| mesh(x as f32, 0.45, 0.)).collect();
        meshes.extend([
            mesh(0., -3., 0.),
            mesh(0., 0., 0.5),
            mesh(0., 0.5, 0.),
            mesh(0., 0., 1.),
        ]);
        let h = Heights::read(&fields(meshes)).unwrap().unwrap();
        assert_eq!(h.adjust(q), q.with_y(0.3125));
        assert_eq!(h.adjust(q.with_y(-1.)), q.with_y(-3.));
        assert_eq!(h.adjust(q.with_y(-4.)), q.with_y(-4.));
        assert_eq!(h.adjust(q.with_z(1.25)), q.with_z(1.25));
        assert_eq!(h.adjust(q.with_x(38.)), q.with_x(38.).with_y(0.45));
        let tri = [
            Vec3::new(-2., 0., 0.),
            Vec3::new(2., 0., 0.),
            Vec3::new(0., 2., 2.),
        ];
        assert_eq!(
            clipped_max(tri, Vec3::splat(-0.125), Vec3::splat(0.125)),
            0.125
        );
    }

    #[test]
    fn invalid_height_indices_never_address_a_different_mesh() {
        for indices in [vec![0, 1], vec![0, -1, 2], vec![0, 1, 4]] {
            let Value::Struct(mut f) = mesh(0., 0., 0.) else {
                unreachable!()
            };
            f.set(
                "m_Indices",
                Value::Array(indices.into_iter().map(Value::Int).collect()),
            );
            assert!(
                Heights::read(&fields(vec![
                    mesh(0., 0., 0.),
                    Value::Struct(f),
                    mesh(1., 0., 0.)
                ]))
                .is_err()
            );
        }
        assert!(Heights::read(&fields(vec![mesh(0., f32::NAN, 0.)])).is_err());
    }

    #[test]
    #[ignore = "requires installed UnityEngine.AIModule"]
    fn original_sample_position_keeps_dnav_distance_on_rotated_height_mesh() -> anyhow::Result<()> {
        use super::super::{Baked, NAV, Registered, data, movement, trace};
        use crate::native::{bind, session};
        use crysirror_dotnet::clr::{
            MethodHandle, Runtime, Value as Managed, metadata::TypeSig, value::ManagedByRef,
        };
        use std::{env, fs, path::PathBuf};
        let dir = PathBuf::from(env::var("UNITY_FRAMEWORK_DIR")?);
        let version = env::var("UNITY_FRAMEWORK_VERSION")?;
        let mut vm = Runtime::with_game_config(Default::default());
        for name in [
            "mscorlib",
            "netstandard",
            "UnityEngine.ScriptingModule",
            "UnityEngine.CoreModule",
        ] {
            let file = dir.join(format!("{name}.dll"));
            if file.is_file() {
                vm.load_assembly(&fs::read(file)?)?;
            }
        }
        let ai = vm.load_assembly(&fs::read(dir.join("UnityEngine.AIModule.dll"))?)?;
        let e = session::empty_engine_for_target(&version, [800, 600], Some(24));
        bind::install(&mut vm, &e);
        let mut f = fields(vec![mesh(0., 0., 0.5)]);
        let rotation = glam::Quat::from_rotation_z(0.65);
        let position = Vec3::new(3., 5., -1.);
        let world = |p| position + rotation * p;
        f.0.extend([
            (
                "m_Position".into(),
                Value::Floats(position.to_array().to_vec()),
            ),
            (
                "m_Rotation".into(),
                Value::Floats(rotation.to_array().to_vec()),
            ),
            ("m_AgentTypeID".into(), Value::Int(0)),
            (
                "m_NavMeshTiles".into(),
                Value::Array(vec![crate::navmesh::tests::rectangle(0, 0, 0)]),
            ),
        ]);
        let baked = Baked::read(&f, None, None)?;
        data(&e)?.baked.entries.insert(
            1,
            Registered {
                asset: 1,
                owner: 19,
                baked,
            },
        );
        let nav = e.managed_type(&vm, NAV)?;
        let asm = vm.assembly(ai)?;
        let token = *asm
            .type_def(nav.token)?
            .methods
            .iter()
            .find(|&&t| {
                asm.method(t).is_ok_and(|m| {
                    m.name == "SamplePosition" && m.signature.params.last() == Some(&TypeSig::I4)
                })
            })
            .unwrap();
        let hit = "UnityEngine.AI.NavMeshHit";
        let ty = e.managed_type(&vm, hit)?;
        let raw = vm.default_value(&ty)?;
        let obj = vm.box_value(raw, &ty)?.as_object()?;
        let _root = vm.root(obj)?;
        let out = Managed::ByRef(ManagedByRef::Boxed(obj));
        let start = world(Vec3::new(0.5, 0.0625, 0.5));
        let query = e.layouts.new_vec3(&mut vm, start)?;
        for (radius, success) in [(0.05, 0), (0.08, 1)] {
            let args = [
                query.clone(),
                out.clone(),
                Managed::F32(radius),
                Managed::I32(-1),
            ];
            assert_eq!(
                vm.invoke(MethodHandle::new(ai, token), &args)?,
                Some(Managed::I32(success))
            );
        }
        let get = vm.find_method(ai, hit, "get_distance", 0)?;
        assert!(
            matches!(vm.invoke(get,&[out.clone()])?,Some(Managed::F32(d)) if (d-0.0625).abs()<1e-5)
        );
        let get = vm.find_method(ai, hit, "get_position", 0)?;
        let value = vm.invoke(get, &[out])?.unwrap();
        let sampled = e.layouts.vec3(&mut vm, &value)?;
        assert!(
            sampled.distance(world(Vec3::new(0.5, 0.3125, 0.5))) < 1e-5,
            "{sampled:?}"
        );
        let target = world(Vec3::new(0.75, 0., 0.5));
        let moved = movement(&e, sampled, target, 1., 0, !0)?.unwrap();
        assert!(moved.end.distance(world(Vec3::new(0.75, 0.4375, 0.5))) < 1e-5);
        assert!(
            trace(&e, sampled, target, 1., Some(0), !0)?
                .unwrap()
                .end
                .distance(target)
                < 1e-5
        );
        Ok(())
    }
}
