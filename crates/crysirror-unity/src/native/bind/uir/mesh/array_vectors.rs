// SPDX-License-Identifier: MPL-2.0
//! VectorImage backgrounds before the span-based MeshBuilder ABI.
use super::*;
use crysirror_dotnet::clr::metadata::TypeSig;

const STRETCH: &str = "MakeVectorGraphicsStretchBackground_Injected";
const SLICED: &str = "MakeVectorGraphics9SliceBackground_Injected";
const VERTEX: &str = "UnityEngine.UIElements.Vertex";
const PAGE: &str = "UnityEngine.UIElements.MeshBuilderNative+NativeColorPage";
const OUTPUT: &str = "UnityEngine.UIElements.MeshWriteDataInterface";

fn compatible(vm: &Runtime) -> Option<()> {
    use TypeSig::*;
    let (_, a) = vm
        .assemblies()
        .find(|(_, a)| a.name == "UnityEngine.UIElementsModule")?;
    let owner = a.type_def(a.type_def_by_name(BUILDER)?).ok()?;
    let by_ref = |t| ByRef(Box::new(t));
    let external = |name: &str| {
        a.type_refs
            .iter()
            .find(|r| a.type_name(r.token).is_ok_and(|s| s == name))
            .map(|r| ValueType(r.token))
    };
    let page = by_ref(ValueType(a.type_def_by_name(PAGE)?));
    let output = by_ref(ValueType(a.type_def_by_name(OUTPUT)?));
    let rect = by_ref(external("UnityEngine.Rect")?);
    let tint = by_ref(external("UnityEngine.Color")?);
    let vertex = a.type_def_by_name(VERTEX)?;
    for (name, mut tail) in [
        (
            STRETCH,
            vec![
                rect.clone(),
                external("UnityEngine.ScaleMode")?,
                tint.clone(),
                page.clone(),
                I4,
                by_ref(I4),
                by_ref(I4),
                output.clone(),
            ],
        ),
        (
            SLICED,
            vec![
                by_ref(external("UnityEngine.Vector4")?),
                tint,
                page,
                I4,
                output,
            ],
        ),
    ] {
        let mut params = vec![
            SzArray(Box::new(ValueType(vertex))),
            SzArray(Box::new(U2)),
            R4,
            R4,
            rect.clone(),
        ];
        params.append(&mut tail);
        owner
            .methods
            .iter()
            .filter_map(|&t| a.method(t).ok())
            .find(|m| {
                m.name == name && crate::native::bind::matches_static_icall(m, &params, &Void)
            })?;
    }
    let color = external("UnityEngine.Color32")?;
    for (name, ty) in [
        ("tint", color.clone()),
        ("settingIndex", color.clone()),
        ("flags", color),
        ("position", external("UnityEngine.Vector3")?),
        ("uv", external("UnityEngine.Vector2")?),
        ("circle", external("UnityEngine.Vector4")?),
    ] {
        a.type_def(vertex)
            .ok()?
            .fields
            .iter()
            .filter_map(|&t| a.field(t).ok())
            .find(|f| f.name == name && f.ty == ty && f.flags & 0x10 == 0)?;
    }
    Some(())
}

// UIRStylePainter.MakeVectorGraphics IL_007c..0095 packs the gradient
// in R:G. DrawVectorImage IL_010c..0124 adds the offset before packing.
fn remap(v: &mut Point, offset: i32, page: Option<Entry>) {
    let index = u16::from_be_bytes([v.setting[0], v.setting[1]]);
    v.setting[..2].copy_from_slice(&index.wrapping_add(offset as u16).to_be_bytes());
    v.page = page;
}

#[derive(Clone, Copy)]
struct Axis {
    start: f32,
    near: f32,
    middle: f32,
    border_scale: f32,
    middle_scale: f32,
    extra: f32,
}

impl Axis {
    // Managed MeshBuilder.MakeVectorGraphics9SliceBackground, then
    // ScaleSplittedTriangles: clamp L,T first, and R,B to the remainder.
    fn new(size: f32, near: f32, far: f32, start: f32, extent: f32) -> Self {
        let near = near.max(0.).min(size);
        let far = far.max(0.).min(size - near);
        let middle = size - (near + far);
        let borders = size - middle;
        let (border_scale, middle_scale, extra) = if extent < borders {
            (extent / borders, 0., 0.)
        } else if middle < 0.001 {
            (1., 1., extent - borders)
        } else {
            (1., (extent - borders) / middle, 0.)
        };
        Self {
            start,
            near,
            middle,
            border_scale,
            middle_scale,
            extra,
        }
    }

    fn map(self, p: f32) -> f32 {
        let end = self.near + self.middle;
        let lead = self.near * self.border_scale;
        if p < self.near {
            self.start + p * self.border_scale
        } else if p < end {
            self.start + (p - self.near) * self.middle_scale + lead + self.extra
        } else {
            self.start
                + (p - end) * self.border_scale
                + (lead + self.middle * self.middle_scale)
                + self.extra
        }
    }
}

fn sliced(points: &[Point], indices: &[u32], size: Vec2, target: [f32; 4], margins: Vec4) -> Mesh {
    let x = Axis::new(size.x, margins.x, margins.z, target[0], target[2]);
    let y = Axis::new(size.y, margins.y, margins.w, target[1], target[3]);
    let mut mesh = Mesh::default();
    // Split in source space. Transforming just the three original vertices
    // would interpolate UVs linearly through fixed-width borders.
    for t in indices.chunks_exact(3) {
        let tri = [0, 1, 2].map(|i| points[t[i] as usize]);
        let xs = [0., x.near, x.near + x.middle, size.x];
        let ys = [0., y.near, y.near + y.middle, size.y];
        for row in ys.windows(2).filter(|p| p[1] > p[0]) {
            for col in xs.windows(2).filter(|p| p[1] > p[0]) {
                let mut polygon = cut_rect(tri.to_vec(), [col[0], row[0], col[1], row[1]]);
                for v in &mut polygon {
                    v.p = Vec2::new(x.map(v.p.x), y.map(v.p.y));
                }
                mesh.polygon(polygon);
                if mesh.points.len() > 0xffff {
                    return mesh;
                }
            }
        }
    }
    mesh
}

pub(super) fn install(vm: &mut Runtime, e: &Shared) {
    if compatible(vm).is_none() {
        return;
    }
    for (name, arity, stretch_mode) in [(STRETCH, 13, true), (SLICED, 10, false)] {
        let e = e.clone();
        vm.bind_named(BUILDER, name, arity, true, move |vm, a| {
            let color = if stretch_mode { 7 } else { 6 };
            let tint = e.layouts.color(vm, &a[color])?.into();
            let raw = deref(vm, &a[color + 1])?;
            let page = color_page(&e, vm, &raw)?;
            let offset = a[color + 2].as_i32()?;
            let (mut points, indices) = vector_mesh(&e, vm, &a[0], &a[1], tint)?;
            if indices.len() % 3 != 0 {
                return Err(host("incomplete vector image triangle"));
            }
            for v in &mut points {
                remap(v, offset, page);
            }
            let target = e.layouts.rect(vm, &a[4])?;
            let size = Vec2::new(f32_arg(&a[2])?, f32_arg(&a[3])?);
            let mesh = if !size.is_finite()
                || size.min_element() <= 0.
                || target[2] <= 0.
                || target[3] <= 0.
            {
                Mesh::default()
            } else if stretch_mode {
                let uv = e.layouts.rect(vm, &a[5])?;
                if stretch(&mut points, size, target, uv, a[6].as_i32()?) {
                    let bounds = [
                        target[0],
                        target[1],
                        target[0] + target[2],
                        target[1] + target[3],
                    ];
                    let mut mesh = Mesh::default();
                    for t in indices.chunks_exact(3) {
                        mesh.polygon(cut_rect(
                            t.iter().map(|&i| points[i as usize]).collect(),
                            bounds,
                        ));
                        if mesh.points.len() > 0xffff {
                            break;
                        }
                    }
                    mesh
                } else {
                    Mesh { points, indices }
                }
            } else {
                sliced(&points, &indices, size, target, e.layouts.vec4(vm, &a[5])?)
            };
            mesh.publish(&e, vm, 0., &a[arity - 1])?;
            if stretch_mode {
                let result = deref(vm, &a[12])?;
                for (out, field) in [(&a[10], "vertexCount"), (&a[11], "indexCount")] {
                    let count = member(vm, &result, field)?;
                    put(vm, out, count)?;
                }
            }
            Ok(None)
        });
    }
}

#[test]
fn sliced_vector_interpolates_uv_before_scaling_and_shrinks_borders() {
    let mut corners = quad(Vec2::ZERO, Vec2::splat(10.), Vec4::ONE);
    for v in &mut corners {
        v.uv = v.p * 0.1;
        v.setting = [0, 255, 0, 0];
        remap(v, 2, None);
    }
    let mesh = sliced(
        &corners,
        &[0, 1, 2, 0, 2, 3],
        Vec2::splat(10.),
        [5., 8., 20., 4.],
        Vec4::new(2., 3., 3., 5.),
    );
    let area = mesh
        .triangles()
        .map(|[a, b, c]| (b.p - a.p).perp_dot(c.p - a.p) * 0.5)
        .sum::<f32>();
    assert!((area - 80.).abs() < 1e-4);
    assert!(mesh.points.iter().all(|v| v.setting == [1, 1, 0, 0]));
    for (u, x) in [(0., 5.), (0.2, 7.), (0.7, 22.), (1., 25.)] {
        assert!(
            mesh.points
                .iter()
                .any(|v| (v.uv.x - u).abs() < 1e-5 && (v.p.x - x).abs() < 1e-5)
        );
    }
    assert!(mesh.points.iter().any(|v| (v.p.y - 9.5).abs() < 1e-5));
}

#[test]
#[ignore = "requires original Managed UIElements with Vertex[] background methods"]
fn original_array_vector_mesh_output_and_counts() -> anyhow::Result<()> {
    use crate::native::{bind, session};
    use crysirror_dotnet::clr::value::ManagedByRef;
    use std::{env, fs, path::PathBuf};
    let dir = PathBuf::from(env::var("UNITY_FRAMEWORK_DIR")?);
    let version = env::var("UNITY_FRAMEWORK_VERSION")?;
    let mut vm = Runtime::with_game_config(Default::default());
    for module in [
        "mscorlib",
        "netstandard",
        "UnityEngine.SharedInternalsModule",
        "UnityEngine.CoreModule",
        "UnityEngine.IMGUIModule",
        "UnityEngine.TextRenderingModule",
    ] {
        let p = dir.join(format!("{module}.dll"));
        if p.is_file() {
            vm.load_assembly(&fs::read(p)?)?;
        }
    }
    let asm = vm.load_assembly(&fs::read(dir.join("UnityEngine.UIElementsModule.dll"))?)?;
    let e = session::empty_engine_for_target(&version, [160, 120], Some(19));
    assert!(compatible(&vm).is_some());
    bind::install(&mut vm, &e);
    let mut vertices = vec![];
    for [x, y] in [[0., 0.], [10., 0.], [10., 10.], [0., 10.]] {
        let p = e.layouts.new_vec3(&mut vm, Vec3::new(x, y, 0.))?;
        let uv = e.layouts.new_vec2(&mut vm, Vec2::new(x, y) * 0.1)?;
        let color = e.layouts.make(&mut vm, "UnityEngine.Color32", &[255.; 4])?;
        let index = e
            .layouts
            .make(&mut vm, "UnityEngine.Color32", &[0., 255., 0., 0.])?;
        vertices.push(named(
            &e,
            &mut vm,
            VERTEX,
            &[
                ("position", p),
                ("uv", uv),
                ("tint", color),
                ("settingIndex", index),
            ],
        )?);
    }
    let ty = vm.find_type(asm, VERTEX)?;
    assert_eq!(vm.unmanaged_size(&ty)?, Some(64));
    let vertices = Value::Object(vm.new_array(ty, vertices)?);
    let u16_ty = vm.builtin("System.UInt16");
    let indices = Value::Object(vm.new_array(u16_ty, [0, 1, 2, 0, 2, 3].map(Value::I32).to_vec())?);
    let int = vm.builtin("System.Int32");
    let counts = vm.new_array(int, vec![Value::I32(-1); 2])?;
    let count = |index| ManagedByRef::ArrayElement {
        array: counts,
        index,
    };
    let rect = e.layouts.new_rect(&mut vm, [5., 8., 20., 10.])?;
    let uv = e.layouts.new_rect(&mut vm, [0., 0., 1., 1.])?;
    let tint = e.layouts.new_color(&mut vm, [1., 0., 1., 1.])?;
    let page = vm.find_type(asm, PAGE)?;
    let page = vm.default_value(&page)?;
    let mesh = vm
        .invoke_static(
            asm,
            BUILDER,
            "MakeVectorGraphicsStretchBackground",
            &[
                vertices.clone(),
                indices.clone(),
                Value::F32(10.),
                Value::F32(10.),
                rect.clone(),
                uv,
                Value::I32(1),
                tint.clone(),
                page.clone(),
                Value::I32(2),
                Value::ByRef(count(0)),
                Value::ByRef(count(1)),
            ],
        )?
        .unwrap();
    let n = member(&vm, &mesh, "vertexCount")?.as_i32()?;
    let m = member(&vm, &mesh, "indexCount")?.as_i32()?;
    assert_eq!(vm.read_byref(&count(0))?, Value::I32(n));
    assert_eq!(vm.read_byref(&count(1))?, Value::I32(m));
    assert!(n > 4 && m > 6 && m % 3 == 0);
    let ptr = member(&vm, &mesh, "vertices")?.as_native_int()? as usize;
    for v in vm.read_native(ptr, n as usize * 64)?.chunks_exact(64) {
        let y = f32::from_le_bytes(v[4..8].try_into().unwrap());
        assert!((8.0..=18.0).contains(&y));
        assert_eq!(&v[12..16], &[255, 0, 255, 255]);
        assert_eq!(&v[40..44], &[1, 1, 0, 0]);
    }
    let slice = e
        .layouts
        .make(&mut vm, "UnityEngine.Vector4", &[2., 2., 3., 3.])?;
    let mesh = vm
        .invoke_static(
            asm,
            BUILDER,
            "MakeVectorGraphics9SliceBackground",
            &[
                vertices,
                indices,
                Value::F32(10.),
                Value::F32(10.),
                rect,
                slice,
                tint,
                page,
                Value::I32(1),
            ],
        )?
        .unwrap();
    let ptr = member(&vm, &mesh, "vertices")?.as_native_int()? as usize;
    let count = member(&vm, &mesh, "vertexCount")?.as_i32()?;
    assert!(count > 4);
    let data = vm.read_native(ptr, count as usize * 64)?;
    assert!(data.chunks_exact(64).all(|v| v[40..44] == [1, 0, 0, 0]));
    assert!(data.chunks_exact(64).any(|v| {
        let x = f32::from_le_bytes(v[..4].try_into().unwrap());
        let u = f32::from_le_bytes(v[16..20].try_into().unwrap());
        (x - 22.).abs() < 1e-5 && (u - 0.7).abs() < 1e-5
    }));
    Ok(())
}
