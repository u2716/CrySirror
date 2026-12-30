// SPDX-License-Identifier: MPL-2.0
//! HDRP HDProbe stores its baked/custom cube on HDAdditionalReflectionData,
//! not in the accompanying built-in ReflectionProbe. See HDProbe.influenceToWorld,
//! LightLoop.GetEnvLightData and HDUtils.ComputeWeightedLinearFadeDistance.
use super::{
    BTreeMap, Engine, Kind, Result, Runtime, Transform, Vec3, VfsPath, WorldBatch, json, radiance,
};
use crate::{
    gltf::{mirror_point, mirror_quat},
    native::bind::extras::get_field,
};
use anyhow::ensure;
use crysirror_dotnet::clr::{ObjectRef, Value};
use crysirror_scene::components::{ReflectionInfluence, ReflectionProbeSpec};

#[derive(Default)]
pub(super) struct Index {
    revision: Option<u64>,
    ids: Vec<i32>,
}

pub(super) type Published = BTreeMap<i32, Retained>;
pub(super) struct Retained {
    pub image: radiance::Published,
    transform: Transform,
    spec: ReflectionProbeSpec,
}

pub(super) struct Capture {
    pub id: i32,
    cube: i32,
    transform: Transform,
    spec: ReflectionProbeSpec,
}

fn field(vm: &mut Runtime, v: &Value, key: &str) -> Result<Value> {
    Ok(match v {
        Value::Object(object) => vm.get_field(*object, key)?,
        _ => get_field(vm, v, key)?,
    })
}

fn vector(e: &Engine, vm: &mut Runtime, v: &Value, key: &str) -> Result<Vec3> {
    let value = field(vm, v, key)?;
    Ok(e.layouts.vec3(vm, &value)?)
}

fn distance_weight(weight: f32, distance: f32, limit: f32) -> f32 {
    if limit <= 0. || !distance.is_finite() {
        return 0.;
    }
    weight.clamp(0., 1.) * ((limit - distance) / (limit * 0.1)).clamp(0., 1.)
}

impl Index {
    pub(super) fn read(
        &mut self,
        e: &Engine,
        vm: &mut Runtime,
        camera: i32,
        layers: bool,
        gain: f32,
    ) -> Result<(Vec<Capture>, Vec<String>)> {
        let w = e.world()?;
        if self.revision != Some(w.membership) {
            self.ids.clear();
            for &id in &w.order {
                if let Some(obj) = w.objects.get(&id)
                    && matches!(obj.kind, Kind::Script(_))
                    && vm.type_name(&obj.ty)?
                        == "UnityEngine.Rendering.HighDefinition.HDAdditionalReflectionData"
                {
                    self.ids.push(id);
                }
            }
            self.revision = Some(w.membership);
        }
        let eye = w.world_position(w.transform_of(w.owner(camera)?)?)?;
        let mut out = Vec::new();
        let mut errors = Vec::new();
        for &id in &self.ids {
            let Some(obj) = w.objects.get(&id) else {
                continue;
            };
            let Kind::Script(s) = &obj.kind else { continue };
            let Some(go) = s.go else { continue };
            if s.destroying || !s.enabled || !w.active_in_hierarchy(go) {
                continue;
            }
            let tr = w.transform_of(go)?;
            let pos = w.world_position(tr)?;
            let rot = w.world_rotation(tr)?;
            let mut read = || {
                Capture::read(
                    e,
                    vm,
                    id,
                    obj.wrapper.object(),
                    pos,
                    rot,
                    eye,
                    layers,
                    gain,
                    |v| w.try_id(v),
                )
            };
            match read() {
                Ok(Some(capture)) => out.push(capture),
                Ok(None) => {}
                Err(err) => errors.push(format!("HDRP reflection {id}: {err:#}")),
            }
        }
        Ok((out, errors))
    }
}

impl Capture {
    fn read(
        e: &Engine,
        vm: &mut Runtime,
        id: i32,
        object: ObjectRef,
        pos: Vec3,
        rot: glam::Quat,
        eye: Vec3,
        layers: bool,
        gain: f32,
        lookup: impl Fn(&Value) -> Option<i32>,
    ) -> Result<Option<Self>> {
        let settings = vm.get_field(object, "m_ProbeSettings")?;
        let texture = match field(vm, &settings, "mode")?.as_i32()? {
            0 => "m_BakedTexture",
            2 => "m_CustomTexture",
            1 => return Ok(None), // explicit real-time requests use bind::probes
            other => anyhow::bail!("unknown probe mode {other}"),
        };
        let tex = vm.get_field(object, texture)?;
        if tex.is_null() {
            return Ok(None);
        }
        let cube = lookup(&tex).ok_or_else(|| anyhow::anyhow!("missing {texture} object"))?;
        let lighting = field(vm, &settings, "lighting")?;
        let weight = distance_weight(
            field(vm, &lighting, "weight")?.as_f32()?,
            pos.distance(eye),
            field(vm, &lighting, "fadeDistance")?.as_f32()?,
        );
        if weight <= 0. {
            return Ok(None);
        }
        let rendering_mask = if layers {
            field(vm, &lighting, "lightLayer")?.as_i32()? as u32 & 0xff
        } else {
            u32::MAX
        };
        if rendering_mask == 0 {
            return Ok(None);
        }
        let intensity = field(vm, &lighting, "multiplier")?.as_f32()?
            * gain
            * field(vm, &lighting, "rangeCompressionFactor")?
                .as_f32()?
                .max(1e-6);
        ensure!(
            intensity.is_finite() && intensity >= 0.,
            "invalid probe multiplier"
        );
        let influence = field(vm, &settings, "influence")?;
        let shape = field(vm, &influence, "m_Shape")?.as_i32()?;
        let (extent, positive, negative) = match shape {
            0 => {
                let extent = vector(e, vm, &influence, "m_BoxSize")? * 0.5;
                let mut pos = vector(e, vm, &influence, "m_BoxBlendDistancePositive")?;
                let mut neg = vector(e, vm, &influence, "m_BoxBlendDistanceNegative")?;
                // The Unity -> glTF basis change reverses the local X faces.
                std::mem::swap(&mut pos.x, &mut neg.x);
                (extent, pos, neg)
            }
            1 => {
                let r = field(vm, &influence, "m_SphereRadius")?.as_f32()?;
                let fade = Vec3::splat(field(vm, &influence, "m_SphereBlendDistance")?.as_f32()?);
                (Vec3::splat(r), fade, fade)
            }
            other => anyhow::bail!("unknown influence shape {other}"),
        };
        let proxy = field(vm, &settings, "proxySettings")?;
        ensure!(
            vm.get_field(object, "m_ProxyVolume")?.is_null(),
            "separate proxy volume"
        );
        let parallax = field(vm, &proxy, "useInfluenceVolumeAsProxyVolume")?.as_i32()? != 0;
        let offset = rot * vector(e, vm, &proxy, "capturePositionProxySpace")?;
        let transform = Transform {
            translation: mirror_point(pos.to_array()),
            ..Default::default()
        };
        let spec = ReflectionProbeSpec {
            extent: extent.to_array(),
            intensity,
            blend_distance: 0.,
            revision: 0,
            source: None,
            parallax,
            influence: Some(ReflectionInfluence {
                rotation: mirror_quat(rot.normalize().to_array()),
                capture_offset: mirror_point(offset.to_array()),
                blend_positive: positive.to_array(),
                blend_negative: negative.to_array(),
                rendering_mask,
                weight,
                sphere: shape == 1,
            }),
        };
        Ok(Some(Self {
            id,
            cube,
            transform,
            spec,
        }))
    }

    pub(super) fn publish(
        mut self,
        e: &Engine,
        old: Option<&Retained>,
        upload: impl FnOnce(u32, u32, u32, &[[f32; 3]]) -> Result<VfsPath>,
    ) -> Result<Retained> {
        // Keep scene intensity inside the renderer's supported range.
        let scale = if self.spec.intensity > 16. {
            (self.spec.intensity / 16.).log2().ceil().exp2()
        } else {
            1.
        };
        self.spec.intensity /= scale;
        self.spec.validate()?;
        let image = radiance::Published::acquire(
            e,
            self.cube,
            self.id as u32,
            scale,
            old.map(|p| &p.image),
            upload,
        )?;
        self.spec.source = Some(image.path.relative().to_owned());
        Ok(Retained {
            image,
            transform: self.transform,
            spec: self.spec,
        })
    }
}

pub(super) fn diff(
    old: &Published,
    new: &Published,
    ops: &mut WorldBatch,
    released: &mut Vec<VfsPath>,
) {
    for (&key, item) in new {
        let id = key as u32;
        match old.get(&key){
            None=>ops.push(json!({"op":"spawn","entity":{"id":id,"name":format!("reflection-{id}"),"transform":item.transform,"reflection_probe":item.spec}})),
            Some(prev)=>{
                if prev.transform!=item.transform{ops.push(json!({"op":"set_transform","id":id,"transform":item.transform}));}
                if prev.spec!=item.spec{ops.push(json!({"op":"set_reflection_probe","id":id,"probe":item.spec}));}
            }
        }
    }
    for (&id, item) in old {
        if !new.contains_key(&id) {
            ops.push(json!({"op":"despawn","id":id as u32}));
        }
        if new.get(&id).is_none_or(|p| p.image.path != item.image.path) {
            released.push(item.image.path.clone());
        }
    }
}

#[test]
fn reflection_distance_uses_final_tenth_and_keeps_authored_weight() {
    for (d, w) in [(0., 0.6), (90., 0.6), (95., 0.3), (100., 0.), (110., 0.)] {
        assert!((distance_weight(0.6, d, 100.) - w).abs() < 1e-5);
    }
}
