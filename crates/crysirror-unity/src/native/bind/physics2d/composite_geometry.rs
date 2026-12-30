// SPDX-License-Identifier: MPL-2.0
//! CompositeCollider2D source outlines in the composite's local frame.
//! Retain the original manual cache until GenerateGeometry is explicitly
//! requested. Synchronous reads use live member transforms and operations.
use super::super::paths::{COMPOSITE, stored};
use super::*;
use crate::native::bind::props;
use clipper2_rust::{ClipType, Clipper64, FillRule, Paths64, Point64};

const GRID: f64 = 10_000_000.;

fn to_grid(p: Vec2) -> R<Point64> {
    let p = p.as_dvec2() * GRID;
    if !p.is_finite() || p.abs().max_element() >= (1u64 << 50) as f64 {
        return Err(host(
            "CompositeCollider2D coordinate outside clipping range",
        ));
    }
    Ok(Point64::new(p.x as i64, p.y as i64))
}

fn combine(layers: impl IntoIterator<Item = (i64, Vec<Vec<Vec2>>)>) -> R<Vec<Vec<Vec2>>> {
    let mut output = Paths64::new();
    for (i, (op, paths)) in layers.into_iter().enumerate() {
        let mut input = Paths64::new();
        for p in paths {
            let mut row = ccw(p).into_iter().map(to_grid).collect::<R<Vec<_>>>()?;
            row.dedup();
            if row.len() >= 3 {
                input.push(row);
            }
        }
        let mut clipper = Clipper64::new();
        clipper.set_preserve_collinear(false);
        let operation = match op {
            1 => ClipType::Union,
            2 => ClipType::Intersection,
            3 => ClipType::Difference,
            4 => ClipType::Xor,
            _ => return Err(host("unknown Collider2D composite operation")),
        };
        if input.is_empty() {
            if op == 2 {
                output.clear();
            }
            continue;
        }
        // The first member supplies the initial region, as in the shared
        // PhysicsComposer implementation. Each later member is a clip layer.
        let operation = if i == 0 {
            clipper.add_subject(&input);
            ClipType::Union
        } else {
            clipper.add_subject(&output);
            clipper.add_clip(&input);
            operation
        };
        if !clipper.execute(operation, FillRule::NonZero, &mut output, None)
            || clipper.error_code() != 0
        {
            return Err(host("CompositeCollider2D polygon clipping failed"));
        }
    }
    Ok(output
        .into_iter()
        .map(|path| {
            path.into_iter()
                .map(|p| Vec2::new((p.x as f64 / GRID) as f32, (p.y as f64 / GRID) as f32))
                .collect()
        })
        .collect())
}

fn outlines(p: &Prim) -> Vec<Vec<Vec2>> {
    match p {
        Prim::Poly(points) => vec![points.clone()],
        Prim::Capsule(a, b, r) => {
            // Tessellate in a translated frame: snapping absolute world
            // coordinates to the mesh grid can overflow at large offsets.
            let origin = (*a + *b) * 0.5;
            let shifted = Prim::Capsule(*a - origin, *b - origin, *r);
            let mut paths = mesh::outlines(&shifted);
            for point in paths.iter_mut().flatten() {
                *point += origin;
            }
            paths
        }
    }
}

pub(in super::super) fn paths(e: &Engine, id: i32, force: bool) -> R<Vec<Vec<Vec2>>> {
    let members = ids(e, id)?;
    let cols = source_shapes(e, true)?;
    generate(e, id, force, &members, &cols)
}

fn generate(
    e: &Engine,
    id: i32,
    force: bool,
    members: &[i32],
    cols: &[Collider2],
) -> R<Vec<Vec<Vec2>>> {
    let cached = stored(e, id, COMPOSITE)?;
    let manual = props::with_fields(e, id, |f, _| f.int("m_GenerationType") == Some(1))?;
    if manual && !force {
        return Ok(cached);
    }
    let w = e.world()?;
    let tr = w.transform_of(w.owner(id)?)?;
    let world = w.world_matrix(tr)?;
    let basis = glam::Mat2::from_cols(
        world.x_axis.truncate().truncate(),
        world.y_axis.truncate().truncate(),
    );
    if !basis.determinant().is_finite() || basis.determinant() == 0. {
        return Err(host("singular CompositeCollider2D local frame"));
    }
    let inv = basis.inverse();
    let origin = world.w_axis.truncate().truncate();
    let mut layers = Vec::new();
    for &member in members {
        let Some(c) = collider_shape(cols, member) else {
            continue;
        };
        let Kind::Component(component) = &w.obj(member)?.kind else {
            return Err(host("missing composite member fields"));
        };
        let f = &component.fields;
        let op = f
            .int("m_CompositeOperation")
            .or_else(|| f.bool("m_UsedByComposite").map(i64::from))
            .ok_or_else(|| host("missing composite operation"))?;
        let mut paths = c.prims.iter().flat_map(outlines).collect::<Vec<_>>();
        for p in paths.iter_mut().flatten() {
            *p = inv * (*p - origin);
        }
        layers.push((op, paths));
    }
    drop(w);
    let result = combine(layers)?;
    if result != cached {
        let encoded = result
            .iter()
            .map(|path| {
                managed::Value::Array(
                    path.iter()
                        .map(|p| managed::Value::Floats(p.to_array().to_vec()))
                        .collect(),
                )
            })
            .collect();
        auto::store(
            e,
            OWNER,
            Some(id),
            COMPOSITE,
            managed::Value::Array(encoded),
        )?;
    }
    Ok(result)
}

fn fixtures(
    paths: &[Vec<Vec2>],
    polygon: bool,
    radius: f32,
    delaunay: bool,
    to_world: impl Fn(Vec2) -> Vec2,
) -> R<Vec<Prim>> {
    let mut result = Vec::new();
    if paths.is_empty() {
        return Ok(result);
    }
    if polygon {
        if paths.len() == 1 && !delaunay {
            polygon_fixtures(
                paths[0].iter().copied().map(&to_world).collect(),
                &mut result,
            );
        } else {
            // A Delaunay request applies even to a single contour. For
            // multiple contours, triangulate together to preserve holes.
            use clipper2_rust::{TriangulateResult, triangulate_64};
            let regions = paths
                .iter()
                .map(|ring| ring.iter().copied().map(to_grid).collect::<R<Vec<_>>>())
                .collect::<R<Paths64>>()?;
            let mut triangles = Paths64::new();
            match triangulate_64(&regions, &mut triangles, delaunay) {
                TriangulateResult::Success => {}
                TriangulateResult::NoPolygons => return Ok(result),
                _ => return Err(host("CompositeCollider2D triangulation failed")),
            }
            for tri in triangles {
                let pts = tri
                    .into_iter()
                    .map(|p| {
                        to_world(Vec2::new(
                            (p.x as f64 / GRID) as f32,
                            (p.y as f64 / GRID) as f32,
                        ))
                    })
                    .collect();
                polygon_fixtures(pts, &mut result);
            }
        }
    }
    if !polygon || radius > 0. {
        for ring in paths.iter().filter(|p| p.len() >= 2) {
            for i in 0..ring.len() {
                let a = to_world(ring[i]);
                let b = to_world(ring[(i + 1) % ring.len()]);
                if a != b {
                    result.push(Prim::Capsule(a, b, radius));
                }
            }
        }
    }
    Ok(result)
}

pub(in crate::native::bind::physics2d) fn apply_composites(
    e: &Engine,
    cols: &mut Vec<Collider2>,
    include_unsimulated: bool,
) -> R<()> {
    let composites = {
        let w = e.world()?;
        w.physics_2d
            .iter()
            .copied()
            .filter(|id| {
                w.objects.get(id).is_some_and(|o| o.class == 66) && active_collider(&w, *id)
            })
            .collect::<Vec<_>>()
    };
    if composites.is_empty() {
        return Ok(());
    }
    let mut consumed = std::collections::BTreeSet::new();
    let mut resolved = Vec::new();
    for id in composites {
        let (body, layer, trigger, world, offset, radius, polygon, delaunay) = {
            let w = e.world()?;
            let Kind::Component(c) = &w.obj(id)?.kind else {
                return Err(host("expected composite component"));
            };
            let tr = w.transform_of(c.go)?;
            let Some(body) = owning_body(&w, tr)? else {
                continue;
            };
            if !include_unsimulated && !body_simulated(&w, body) {
                continue;
            }
            let f = &c.fields;
            let m = w.world_matrix(tr)?;
            let layer = w.go(c.go)?.layer.clamp(0, 31) as u32;
            let polygon = match f.int("m_GeometryType") {
                None | Some(0) => false,
                Some(1) => true,
                _ => return Err(host("unknown CompositeCollider2D geometry type")),
            };
            let scale = m
                .x_axis
                .truncate()
                .length()
                .max(m.y_axis.truncate().length());
            (
                body,
                layer,
                f.bool("m_IsTrigger").unwrap_or(false),
                m,
                v2(f, "m_Offset", Vec2::ZERO),
                f.float("m_EdgeRadius").unwrap_or(0.) as f32 * scale,
                polygon,
                f.bool("m_UseDelaunayMesh").unwrap_or(false),
            )
        };
        let members = ids(e, id)?;
        let paths = generate(e, id, false, &members, cols)?;
        let prims = fixtures(&paths, polygon, radius, delaunay, |p| {
            world.transform_point3((offset + p).extend(0.)).truncate()
        })?;
        consumed.extend(members);
        resolved.push(Collider2 {
            id,
            body: Some(body),
            layer,
            trigger,
            z: world.w_axis.z,
            prims,
        });
    }
    cols.retain(|c| !consumed.contains(&c.id));
    cols.extend(resolved);
    Ok(())
}

#[test]
fn ordered_boolean_layers_preserve_holes_and_local_areas() -> anyhow::Result<()> {
    let rect = |x: f32, w: f32, h: f32| {
        vec![
            Vec2::new(x, -h),
            Vec2::new(x + w, -h),
            Vec2::new(x + w, h),
            Vec2::new(x, h),
        ]
    };
    let ring = vec![rect(0., 4., 2.)];
    assert_eq!(fixtures(&ring, true, 0., false, |p| p)?.len(), 1);
    let split = fixtures(&ring, true, 0., true, |p| p)?;
    assert_eq!(split.len(), 2);
    assert!(
        split
            .iter()
            .all(|p| matches!(p, Prim::Poly(v) if v.len() == 3))
    );
    for (op, area) in [(1, 6.), (2, 2.), (3, 2.), (4, 4.)] {
        let paths = combine([(1, vec![rect(0., 2., 1.)]), (op, vec![rect(1., 2., 1.)])])?;
        assert_eq!(
            paths.iter().map(|p| twice_area(p)).sum::<f32>().abs() * 0.5,
            area
        );
    }
    let paths = combine([(1, vec![rect(0., 4., 2.)]), (3, vec![rect(1., 2., 1.)])])?;
    assert_eq!(paths.len(), 2);
    let filled = fixtures(&paths, true, 0., false, |p| p)?;
    assert!(filled.iter().any(|p| distance(Vec2::new(0.5, 0.), p) <= 0.));
    assert!(filled.iter().all(|p| distance(Vec2::new(2., 0.), p) > 0.));
    let boundary = fixtures(&paths, false, 0., false, |p| p)?;
    assert!(
        boundary
            .iter()
            .all(|p| distance(Vec2::new(0.5, 0.), p) > 0.)
    );
    assert!(
        boundary
            .iter()
            .any(|p| distance(Vec2::new(1., 0.), p) == 0.)
    );
    assert_eq!(paths.iter().map(|p| twice_area(p)).sum::<f32>().abs(), 24.);
    Ok(())
}
