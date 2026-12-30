// SPDX-License-Identifier: MPL-2.0
//! PhysicMaterial references on Collider and PhysicsManager have distinct
//! serialized file origins. A simulation sync only needs one read per asset.
use super::*;
use crate::{PPtr, managed::Fields};

type Reference = (Option<usize>, Option<PPtr>);

#[derive(Clone, Copy, Debug, PartialEq)]
struct Surface {
    friction: f32,
    restitution: f32,
}

impl Surface {
    fn read(fields: &Fields) -> R<Self> {
        // Class 134 uses unprefixed fields in PhysicMaterial, with an
        // m_-prefixed spelling in the newer PhysicsMaterial layout.
        let scalar = |key: &str, prefixed: &str| {
            let Some(crate::managed::Value::Float(v)) =
                fields.get(prefixed).or_else(|| fields.get(key))
            else {
                return Err(host(format!("malformed PhysicMaterial.{key}")));
            };
            Ok(*v as f32)
        };
        let friction = scalar("dynamicFriction", "m_DynamicFriction")?;
        let restitution = scalar("bounciness", "m_Bounciness")?;
        if !friction.is_finite() || friction < 0. || !(0.0..=1.0).contains(&restitution) {
            return Err(host("invalid PhysicMaterial contact coefficients"));
        }
        Ok(Self {
            friction,
            restitution,
        })
    }
}

pub(super) struct Materials {
    project: Reference,
    resolved: BTreeMap<(Option<usize>, PPtr), Option<Surface>>,
}

impl Materials {
    pub(super) fn new(settings: &Fields, file: Option<usize>) -> Self {
        Self {
            project: (file, settings.pptr("m_DefaultMaterial")),
            resolved: BTreeMap::new(),
        }
    }

    fn resolve(
        &mut self,
        e: &Engine,
        vm: &mut Runtime,
        (file, ptr): Reference,
    ) -> R<Option<Surface>> {
        let Some(ptr) = ptr.filter(|p| !p.is_null()) else {
            return Ok(None);
        };
        let key = (file, ptr);
        if let Some(cached) = self.resolved.get(&key) {
            return Ok(*cached);
        }
        let value = props::resolve_pointer(e, vm, file, Some(ptr))?;
        let surface = if value.is_null() {
            None
        } else {
            let w = e.world()?;
            let obj = w.obj(w.id(&value)?)?;
            let Kind::Asset(asset) = &obj.kind else {
                return Err(host("collider material is not an asset"));
            };
            if obj.class != 134 {
                return Err(host("collider material is not a PhysicMaterial"));
            }
            let fields = asset
                .fields
                .as_ref()
                .ok_or_else(|| host("missing PhysicMaterial fields"))?;
            Some(Surface::read(fields)?)
        };
        self.resolved.insert(key, surface);
        Ok(surface)
    }

    pub(super) fn apply(
        &mut self,
        e: &Engine,
        vm: &mut Runtime,
        reference: Reference,
        collider: &mut ColliderDesc,
    ) -> R<()> {
        let surface = match self.resolve(e, vm, reference)? {
            Some(surface) => Some(surface),
            None => self.resolve(e, vm, self.project)?,
        };
        if let Some(surface) = surface {
            // The shared contact model exposes one sliding coefficient
            // and restitution. Static friction and pair combine rules are
            // distinct material properties that it cannot express yet.
            collider.friction = surface.friction;
            collider.restitution = surface.restitution;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        managed::Value as Field,
        native::bind::{
            core::{add_component, create_game_object},
            physics::fixtures,
        },
    };
    use crysirror_dotnet::clr::Value;

    #[test]
    fn contact_fields_follow_the_class_layout_and_reject_invalid_values() {
        for (dynamic, bounce) in [
            ("dynamicFriction", "bounciness"),
            ("m_DynamicFriction", "m_Bounciness"),
        ] {
            let mut fields = Fields(vec![
                (dynamic.into(), Field::Float(0.25)),
                ("staticFriction".into(), Field::Float(0.875)),
                ("dynamicFriction2".into(), Field::Float(0.5)),
                (bounce.into(), Field::Float(0.75)),
            ]);
            assert_eq!(
                Surface::read(&fields).unwrap(),
                Surface {
                    friction: 0.25,
                    restitution: 0.75
                }
            );
            for value in [f64::NAN, -0.125, 1.125] {
                assert!(fields.set(bounce, Field::Float(value)));
                assert!(Surface::read(&fields).is_err());
            }
            assert!(fields.set(bounce, Field::Float(1.)));
            assert!(fields.set(dynamic, Field::Float(-0.25)));
            assert!(Surface::read(&fields).is_err());
            assert!(fields.set(dynamic, Field::Int(1)));
            assert!(Surface::read(&fields).is_err());
        }
    }

    #[test]
    #[ignore = "original Mono PhysicsModule with PhysicMaterial"]
    fn original_shared_material_overrides_project_and_drives_rebound() -> anyhow::Result<()> {
        const PM: &str = "UnityEngine.PhysicMaterial";
        let (e, mut vm, ph) = fixtures::scene()?;
        let material = vm.find_type(ph, PM)?;
        let ctor = vm.find_method(ph, PM, ".ctor", 0)?;
        let friction = vm.find_method(ph, PM, "set_dynamicFriction", 1)?;
        let bounce = vm.find_method(ph, PM, "set_bounciness", 1)?;
        let assign = vm.find_method(ph, "UnityEngine.Collider", "set_sharedMaterial", 1)?;
        let create = |vm: &mut Runtime, f, b| -> R<Value> {
            let obj = Value::Object(vm.new_object(&material)?);
            vm.invoke(ctor.clone(), std::slice::from_ref(&obj))?;
            vm.invoke(friction.clone(), &[obj.clone(), Value::F32(f)])?;
            vm.invoke(bounce.clone(), &[obj.clone(), Value::F32(b)])?;
            Ok(obj)
        };
        let project = create(&mut vm, 0.125, 1.)?;
        let custom = create(&mut vm, 0.75, 0.25)?;
        let id = e.world()?.id(&project)?;
        auto::store(
            &e,
            "UnityEngine.Physics",
            None,
            "m_DefaultMaterial",
            Field::PPtr(PPtr {
                file_id: props::INSTANCE_FILE,
                path_id: i64::from(id),
            }),
        )?;
        let sphere = vm.find_type(ph, "UnityEngine.SphereCollider")?;
        let rigidbody = vm.find_type(ph, OWNER)?;
        let a = create_game_object(&e, &mut vm, None, "dynamic", false)?;
        let b = create_game_object(&e, &mut vm, None, "fixed", false)?;
        let body = add_component(&e, &mut vm, a, &rigidbody)?;
        let first = add_component(&e, &mut vm, a, &sphere)?;
        let second = add_component(&e, &mut vm, b, &sphere)?;
        for collider in [first, second] {
            props::update_fields(&e, collider, |f| {
                props::set_field(f, "m_Radius", Field::Float(0.5))
            })?;
        }
        {
            let mut w = e.world()?;
            let tr = w.transform_of(b)?;
            w.set_world_position(tr, Vec3::X)?;
        }
        let target = e.world()?.wrapper(first)?;
        let inspect = |vm: &mut Runtime, id| -> R<(f32, f32)> {
            let mut slot = lock(&e)?;
            let sim = prepare(&mut slot, &e, vm, 0.02)?;
            let shape = &sim.bodies[&id].colliders[0];
            Ok((shape.friction, shape.restitution))
        };
        vm.invoke(assign.clone(), &[target.clone(), custom.clone()])?;
        assert_eq!(inspect(&mut vm, body)?, (0.75, 0.25));
        assert_eq!(inspect(&mut vm, second)?, (0.125, 1.));
        vm.invoke(bounce, &[custom, Value::F32(0.5)])?;
        assert_eq!(inspect(&mut vm, body)?, (0.75, 0.5));
        vm.invoke(assign, &[target, Value::Null])?;
        assert_eq!(inspect(&mut vm, body)?, (0.125, 1.));
        let launch = vm.find_method(ph, OWNER, "set_velocity", 1)?;
        let velocity = e.layouts.new_vec3(&mut vm, Vec3::X * 6.)?;
        let receiver = e.world()?.wrapper(body)?;
        vm.invoke(launch, &[receiver, velocity])?;
        simulate(&e, &mut vm, 0.02)?;
        let slot = lock(&e)?;
        let sim = slot.as_ref().unwrap();
        let post = sim.world.state(sim.bodies[&body].handle)?;
        assert!(
            post.linear_velocity.x < -4.,
            "expected elastic rebound, got {post:?}"
        );
        Ok(())
    }
}
