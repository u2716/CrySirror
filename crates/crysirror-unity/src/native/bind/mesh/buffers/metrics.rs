// SPDX-License-Identifier: MPL-2.0
//! Texture streaming caches two scalar metrics per Mesh, not one per UV
//! stream. Reading a metric does not trigger recalculation.
use super::*;
use crate::native::math::f32_arg;

const EPS: f32 = 0.001;

fn mean_and_deviation(values: &[f32], upper: bool) -> (f32, f32) {
    if values.is_empty() {
        return (0., 0.);
    }
    let mean = values.iter().sum::<f32>() / values.len() as f32;
    let mut sum = 0.;
    let mut count = 0;
    for &v in values {
        if (upper && v > mean) || (!upper && v < mean) {
            sum += (v - mean) * (v - mean);
            count += 1;
        }
    }
    (mean, if count > 0 { (sum / count as f32).sqrt() } else { 0. })
}

// 6000.7 Linux 0x2ec4520–0x2ec46da rejects short and sliver triangles
// using all three side lengths and the three angles from the cosine rule.
fn usable([p, q, r]: [Vec3; 3]) -> bool {
    let [a, b, c] = [q.distance(r), r.distance(p), p.distance(q)];
    if a < EPS || b < EPS || c < EPS {
        return false;
    }
    for (x, y, opposite) in [(b, c, a), (a, b, c), (a, c, b)] {
        let cosine = (x * x + y * y - opposite * opposite) / (2. * x * y);
        if cosine.acos() < 5_f32.to_radians() {
            return false;
        }
    }
    true
}

fn triangles(m: &MeshData, mut f: impl FnMut([usize; 3], [Vec3; 3])) -> R<()> {
    for (i, sub) in m.submeshes.iter().enumerate() {
        if matches!(sub.topology, 3..=5) {
            continue;
        }
        let indices = m.lod_indices(i, 0).ok_or_else(|| host("invalid Mesh metric LOD"))?;
        for face in super::super::modern_index_queries::faces(sub, indices)? {
            let mut ids = [0; 3];
            for (id, index) in ids.iter_mut().zip(face) {
                *id = index.checked_add(sub.base_vertex)
                    .filter(|&v| (v as usize) < m.positions.len())
                    .ok_or_else(|| host("Mesh metric vertex index out of bounds"))? as usize;
            }
            f(ids, ids.map(|j| m.positions[j]));
        }
    }
    Ok(())
}

fn measure(m: &MeshData, channel: usize, uv_threshold: f32) -> R<f32> {
    let uv = &m.uv[channel];
    if uv.is_empty() {
        return Ok(1.);
    }
    if uv.len() != m.positions.len() {
        return Err(host("Mesh UV count does not match positions"));
    }
    // 0x2ec41eb–0x2ec44d2. First pass uses the lower semideviation
    // of all object-space triangle areas. The 0.1 comparison is double.
    let mut values = Vec::new();
    triangles(m, |_, [p, q, r]| {
        values.push(0.5 * (q - p).cross(r - p).length());
    })?;
    let (mean, lower) = mean_and_deviation(&values, false);
    let cutoff = if f64::from(lower) < 0.1 { EPS } else { (mean - lower).max(EPS) };
    // Reuse the area buffer. A rejected triangle consumes no ratio slot.
    let mut written = 0;
    let mut cursor = 0;
    triangles(m, |ids, points| {
        let area = values[cursor];
        cursor += 1;
        if area < cutoff || !usable(points) {
            return;
        }
        let [a, b, c] = ids.map(|id| uv[id].truncate().truncate());
        let uv_area = 0.5 * (b - a).perp_dot(c - a).abs();
        if uv_area < uv_threshold {
            return;
        }
        let ratio = area / uv_area;
        if ratio > EPS {
            values[written] = ratio;
            written += 1;
        }
    })?;
    // 0x2ec47ea–0x2ec4b0f. This is the mean plus upper semideviation
    // of the individual ratios, not the ratio of aggregate surface areas.
    let (mean, upper) = mean_and_deviation(&values[..written], true);
    let result = mean + upper;
    Ok(if result > EPS { result } else { 1. })
}

pub(super) fn install(vm: &mut Runtime, e: &Shared) {
    // 2019.4 Win64 0x6fb53c and 6000.7 Linux 0x2ec4b6e read a cached
    // float for channels 0 and 1 only. A new mesh starts with [1, 1].
    original(vm, e, &["GetUVDistributionMetric"], 1, |e, _, a| {
        let id = e.world()?.id(&a[0])?;
        let ch = a[1].as_i32()?;
        if !(0..2).contains(&ch) {
            e.warn("Invalid uvSetIndex for GetMeshMetric");
            return Ok(Some(Value::F32(1.)));
        }
        drop(mesh(e, id)?);
        let metrics = e.gfx()?.mesh_buffers.get(&id).and_then(|b| b.uv_metrics);
        Ok(Some(Value::F32(metrics.unwrap_or([1.; 2])[ch as usize])))
    });
    for (name, all) in [
        ("RecalculateUVDistributionMetricImpl", false),
        ("RecalculateUVDistributionMetricsImpl", true),
    ] {
        let arity = if all { 1 } else { 2 };
        original(vm, e, &[name], arity, move |e, _, a| {
            let id = e.world()?.id(&a[0])?;
            let threshold = f32_arg(&a[arity])?;
            let m = mesh(e, id)?;
            if m.script_access_disabled {
                e.warn("Cannot recalculate UV distribution on an unreadable Mesh");
                return Ok(None);
            }
            let mut metrics = e.gfx()?.mesh_buffers.get(&id)
                .and_then(|b| b.uv_metrics).unwrap_or([1.; 2]);
            if all {
                // 0x2d07dd0 calls the single-channel routine twice.
                metrics = [measure(&m, 0, threshold)?, measure(&m, 1, threshold)?];
            } else {
                let ch = a[1].as_i32()?;
                if !(0..2).contains(&ch) {
                    e.warn("Invalid uvSetIndex for RecalculateMeshMetric");
                    return Ok(None);
                }
                metrics[ch as usize] = measure(&m, ch as usize, threshold)?;
            }
            e.gfx()?.mesh_buffers.entry(id).or_default().uv_metrics = Some(metrics);
            Ok(None)
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mesh_uv_metric_uses_one_sided_deviations_and_checked_faces() -> anyhow::Result<()> {
        let (mean, spread) = mean_and_deviation(&[1., 4., 9., 16.], true);
        assert_eq!(mean, 7.5);
        assert_eq!(spread, 37.25_f32.sqrt());
        let mut m = MeshData {
            positions: vec![Vec3::ZERO, Vec3::ZERO, Vec3::X, Vec3::X + Vec3::Y, Vec3::Y],
            submeshes: vec![SubMesh {
                topology: 2, base_vertex: 1, indices: vec![0, 1, 2, 3],
            }],
            ..Default::default()
        };
        m.uv[0] = m.positions.iter().map(|p| (*p * 0.5).extend(0.)).collect();
        assert_eq!(measure(&m, 0, 0.125)?, 4.);
        assert_eq!(measure(&m, 0, 0.126)?, 1.);
        assert_eq!(measure(&m, 1, 0.001)?, 1.);
        m.submeshes[0].indices[2] = u32::MAX;
        assert!(measure(&m, 0, 0.001).is_err());
        assert!(!usable([Vec3::ZERO, Vec3::X, Vec3::X + 0.01 * Vec3::Y]));
        assert!(usable([Vec3::ZERO, Vec3::X, Vec3::X + 0.1 * Vec3::Y]));
        Ok(())
    }

    #[test]
    #[ignore = "requires original Mono Mesh UV distribution APIs"]
    fn original_mesh_uv_distribution_metrics_cache_both_sets_and_filter_faces() -> anyhow::Result<()> {
        use crate::native::bind::mesh::index_topology_tests;
        const M: &str = "UnityEngine.Mesh";
        let (mut vm, e, asm) = index_topology_tests::framework()?;
        let owner = vm.find_type(asm, M)?;
        let obj = Value::Object(vm.new_object(&owner)?);
        let _root = vm.root(obj.as_object()?)?;
        let ctor = vm.find_method(asm, M, ".ctor", 0)?;
        vm.invoke(ctor, std::slice::from_ref(&obj))?;
        let id = e.world()?.id(&obj)?;
        let get = vm.find_method(asm, M, "GetUVDistributionMetric", 1)?;
        let calc = vm.find_method(asm, M, "RecalculateUVDistributionMetric", 2)?;
        let all = vm.find_method(asm, M, "RecalculateUVDistributionMetrics", 1)?;
        let read = |vm: &mut Runtime, ch| vm.invoke(get.clone(), &[obj.clone(), Value::I32(ch)]);
        assert_eq!(read(&mut vm, 0)?, Some(Value::F32(1.)));
        let vector = vm.find_type(asm, "UnityEngine.Vector3")?;
        let points = [Vec3::ZERO, Vec3::X, Vec3::Y].repeat(2).into_iter()
            .map(|p| e.layouts.new_vec3(&mut vm, p)).collect::<R<Vec<_>>>()?;
        let vertices = Value::Object(vm.new_array(vector, points)?);
        let set_vertices = vm.find_method(asm, M, "set_vertices", 1)?;
        vm.invoke(set_vertices, &[obj.clone(), vertices])?;
        let int = vm.builtin("System.Int32");
        let indices = Value::Object(vm.new_array(int, (0..6).map(Value::I32).collect())?);
        let set_indices = vm.find_method(asm, M, "set_triangles", 1)?;
        vm.invoke(set_indices, &[obj.clone(), indices])?;
        let vector = vm.find_type(asm, "UnityEngine.Vector2")?;
        let write = |vm: &mut Runtime, name, x, y| -> R<()> {
            let mut values = Vec::new();
            for side in [x, y] {
                for pair in [[0., 0.], [side, 0.], [0., side]] {
                    values.push(e.layouts.make(vm, "UnityEngine.Vector2", &pair)?);
                }
            }
            let vertices = Value::Object(vm.new_array(vector.clone(), values)?);
            let method = vm.find_method(asm, M, name, 1)?;
            vm.invoke(method, &[obj.clone(), vertices])?;
            Ok(())
        };
        write(&mut vm, "set_uv", 1., 0.5)?;
        write(&mut vm, "set_uv2", 0.25, 0.25)?;
        let revision = mesh(&e, id)?.revision;
        let threshold = Value::F32(0.001);
        vm.invoke(calc.clone(), &[obj.clone(), Value::I32(0), threshold.clone()])?;
        // Areas .5 and .5, UV areas .5 and .125: ratios 1 and 4.
        // Upper semideviation is 1.5. The aggregate area ratio would be 1.6.
        assert_eq!(read(&mut vm, 0)?, Some(Value::F32(4.)));
        assert_eq!(read(&mut vm, 1)?, Some(Value::F32(1.)));
        vm.invoke(all, &[obj.clone(), threshold])?;
        assert_eq!(read(&mut vm, 1)?, Some(Value::F32(16.)));
        vm.invoke(calc.clone(), &[obj.clone(), Value::I32(0), Value::F32(0.25)])?;
        assert_eq!(read(&mut vm, 0)?, Some(Value::F32(1.)));
        assert_eq!(read(&mut vm, 1)?, Some(Value::F32(16.)));
        assert_eq!(read(&mut vm, -1)?, Some(Value::F32(1.)));
        assert_eq!(read(&mut vm, 2)?, Some(Value::F32(1.)));
        assert_eq!(mesh(&e, id)?.revision, revision);
        write(&mut vm, "set_uv2", 1., 1.)?;
        assert_eq!(read(&mut vm, 1)?, Some(Value::F32(16.)));
        vm.invoke(calc, &[obj.clone(), Value::I32(1), Value::F32(0.001)])?;
        assert_eq!(read(&mut vm, 1)?, Some(Value::F32(1.)));
        Ok(())
    }
}
