// SPDX-License-Identifier: MPL-2.0
//! Camera.layerCullDistances and layerCullSpherical. The built-in pass,
//! public properties and SRP culling payload all use the same camera fields.
use super::{
    C, Engine, Mat4, R, Runtime, Shared, Value, Vec3, View, culling, culling_2017, host, on, props,
};
use crate::{
    managed::{Fields, Value as Field},
    native::math::{bool_arg, boolean},
};

pub(super) fn distances(f: &Fields) -> R<[f32; 32]> {
    let field =
        props::field(f, "crysirror.layerCullDistances").or_else(|| f.get("m_LayerCullDistances"));
    let invalid = || host("Camera.layerCullDistances requires 32 scalar distances");
    match field {
        // Zero means that the layer inherits the camera far plane.
        None => Ok([0.; 32]),
        Some(Field::Floats(v)) => v.as_slice().try_into().map_err(|_| invalid()),
        Some(Field::Array(items)) if items.len() == 32 => {
            let mut result = [0.; 32];
            for (slot, item) in result.iter_mut().zip(items) {
                *slot = props::num(Some(item)).ok_or_else(invalid)? as f32;
            }
            Ok(result)
        }
        Some(Field::Struct(_)) => props::floats(field, 32)
            .and_then(|v| v.try_into().ok())
            .ok_or_else(invalid),
        _ => Err(invalid()),
    }
}

pub(super) fn spherical(f: &Fields) -> bool {
    props::num(
        props::field(f, "crysirror.layerCullSpherical").or_else(|| f.get("m_LayerCullSpherical")),
    )
    .is_some_and(|n| n != 0.)
}

pub(super) fn install(vm: &mut Runtime, e: &Shared) {
    on(
        vm,
        e,
        C,
        &["get_layerCullDistances", "GetLayerCullDistances"],
        0,
        false,
        |e, vm, a| {
            let id = e.world()?.id(&a[0])?;
            let d = props::with_fields(e, id, |f, _| distances(f))??;
            let ty = vm.builtin("System.Single");
            Ok(Some(Value::Object(
                vm.new_array(ty, d.into_iter().map(Value::F32).collect())?,
            )))
        },
    );
    on(
        vm,
        e,
        C,
        &["set_layerCullDistances", "SetLayerCullDistances"],
        1,
        false,
        |e, vm, a| {
            let id = e.world()?.id(&a[0])?;
            culling_2017::set_layer_values(e, vm, id, &a[1])?;
            Ok(None)
        },
    );
    on(
        vm,
        e,
        C,
        &["get_layerCullSpherical"],
        0,
        false,
        |e, _, a| {
            let id = e.world()?.id(&a[0])?;
            Ok(boolean(props::with_fields(e, id, |f, _| spherical(f))?))
        },
    );
    on(
        vm,
        e,
        C,
        &["set_layerCullSpherical"],
        1,
        false,
        |e, _, a| {
            let id = e.world()?.id(&a[0])?;
            let value = bool_arg(&a[1])?;
            props::update_fields(e, id, |f| {
                props::set_field(f, "crysirror.layerCullSpherical", Field::Bool(value))
            })?;
            Ok(None)
        },
    );
}

enum Metric {
    Forward { normal: Vec3, origin: f32 },
    Radius { center: Vec3 },
}

pub(crate) struct LayerCulling {
    distances: [f32; 32],
    metric: Metric,
}

impl LayerCulling {
    pub(crate) fn read(e: &Engine, id: i32, view: &View) -> R<Self> {
        let (distances, spherical, plane) = props::with_fields(e, id, |f, _| {
            let plane = if props::field(f, "crysirror.worldToCamera").is_some() {
                let clip = culling(f, view);
                let far = clip.row(3) - clip.row(2);
                let size = far.truncate().length();
                props::num(f.get("far clip plane"))
                    .filter(|_| size.is_finite() && size > 0.)
                    .map(|d| Metric::Forward {
                        normal: -far.truncate() / size,
                        origin: far.w / size - d as f32,
                    })
            } else {
                None
            };
            (distances(f), spherical(f), plane)
        })?;
        let distances = distances?;
        let metric = if spherical {
            let w = e.world()?;
            let center = w.world_position(w.transform_of(w.owner(id)?)?)?;
            Metric::Radius { center }
        } else if let Some(plane) = plane {
            plane
        } else {
            let row = view.world_to_camera.row(2);
            let size = row.truncate().length();
            Metric::Forward {
                normal: -row.truncate() / size,
                origin: row.w / size,
            }
        };
        Ok(Self { distances, metric })
    }

    /// Reject only a box wholly beyond the configured layer limit. The
    /// regular clip test still owns the other planes and the far plane.
    pub(crate) fn outside(&self, layer: i32, model: Mat4, (center, extent): (Vec3, Vec3)) -> bool {
        let Some(&d) = self.distances.get(layer as usize) else {
            return false;
        };
        if d == 0. || !extent.is_finite() || extent.min_element() < 0. {
            return false;
        }
        let center = model.transform_point3(center);
        let extent = model.x_axis.truncate().abs() * extent.x
            + model.y_axis.truncate().abs() * extent.y
            + model.z_axis.truncate().abs() * extent.z;
        match self.metric {
            Metric::Forward { normal, origin } => {
                normal.dot(center) - normal.abs().dot(extent) > origin + d
            }
            Metric::Radius { center: eye } => {
                let nearest = ((center - eye).abs() - extent).max(Vec3::ZERO);
                nearest.length_squared() > d * d
            }
        }
    }
}
