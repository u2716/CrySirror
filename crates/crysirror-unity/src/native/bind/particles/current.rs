// SPDX-License-Identifier: MPL-2.0
//! The original Particle instance methods pass the system and a reference
//! to the caller's particle copy to static methods on Particle. Later CIL
//! dispatches to instance methods on ParticleSystem with the same operands.
use super::super::physics::member;
use super::*;
use crate::native::{anyhow_err, math::deref};
use crate::particles::current::Sample;
use glam::Vec3;

const PARTICLE: &str = "UnityEngine.ParticleSystem+Particle";

pub(super) fn unpack_colors(fields: &mut Fields) {
    // Older ColorRGBA fields store one packed rgba word, including
    // gradient keys. Normalize those values before rendering or sampling.
    for (module, name) in [
        ("InitialModule", "startColor"),
        ("ColorModule", "gradient"),
        ("ColorBySpeedModule", "gradient"),
        ("TrailModule", "colorOverLifetime"),
        ("TrailModule", "colorOverTrail"),
    ] {
        let Some(managed::Value::Struct(module)) = fields
            .0
            .iter_mut()
            .find(|(key, _)| key == module)
            .map(|(_, v)| v)
        else {
            continue;
        };
        let Some(managed::Value::Struct(colors)) = module
            .0
            .iter_mut()
            .find(|(key, _)| key == name)
            .map(|(_, v)| v)
        else {
            continue;
        };
        for (key, v) in &mut colors.0 {
            if matches!(key.as_str(), "maxColor" | "minColor") {
                unpack(v);
            } else if matches!(key.as_str(), "minGradient" | "maxGradient")
                && let managed::Value::Struct(g) = v
            {
                for (k, entry) in &mut g.0 {
                    if k.starts_with("key") {
                        unpack(entry);
                    }
                }
            }
        }
    }
}

fn unpack(v: &mut managed::Value) {
    if let Some(c) = super::super::auto::packed_color("UnityEngine.Color", Some(v)) {
        *v = managed::Value::Floats(c.to_vec());
    }
}

#[derive(Clone, Copy)]
enum Kind {
    Size,
    Size3,
    Color,
}

pub(super) fn sample(e: &Engine, vm: &mut Runtime, seed: u32, v: &Value) -> R<Sample> {
    let lifetime = f32_arg(&member(vm, v, "m_StartLifetime")?)?;
    let remaining = f32_arg(&member(vm, v, "m_Lifetime")?)?;
    let age = if lifetime > 0. {
        (1. - remaining / lifetime).clamp(0., 1.)
    } else {
        0.
    };
    let velocity = member(vm, v, "m_Velocity")?;
    // Particle.totalVelocity adds the animated component before taking
    // the magnitude. The vectors can point in opposite directions.
    let animated = member(vm, v, "m_AnimatedVelocity")?;
    let speed = (e.layouts.vec3(vm, &velocity)? + e.layouts.vec3(vm, &animated)?).length();
    let random = member(vm, v, "m_RandomSeed")?.as_i32()? as u32;
    Ok(Sample {
        age,
        speed,
        seed,
        particle: u64::from(random),
    })
}

pub(super) fn emitter_seed(e: &Engine, id: i32) -> R<u32> {
    Ok(e.particles()?
        .published
        .get(&id)
        .and_then(|s| s.system.emitters.first())
        .map(|em| em.seed)
        .unwrap_or_else(|| (id as u32).wrapping_mul(0x9e37_79b9) | 1))
}

/// Manual events and per-particle trails use the parent values at the
/// sampling time, while GetParticles keeps its original birth attributes.
pub(super) fn apply(
    fields: &Fields,
    sample: Sample,
    color: bool,
    size: bool,
    p: &mut crysirror_vfx::Particle,
) -> R<()> {
    if color {
        p.color = sample.color(fields, p.color).map_err(anyhow_err)?;
    }
    if size {
        let value = sample
            .size(fields, Vec3::new(p.size[0], p.size[1], p.size[0]))
            .map_err(anyhow_err)?;
        p.size = [value.x, value.y];
    }
    Ok(())
}

pub(super) fn rows(
    e: &Engine,
    id: i32,
    frame: &Published,
    fields: &Fields,
    color: bool,
    size: bool,
) -> R<Vec<crysirror_vfx::Particle>> {
    let mut particles = live(e, id)?;
    let active = |name| fields.fields(name).and_then(|f| f.bool("enabled")) == Some(true);
    let color = color && (active("ColorModule") || active("ColorBySpeedModule"));
    let size = size && (active("SizeModule") || active("SizeBySpeedModule"));
    if !color && !size {
        return Ok(particles);
    }
    // The renderer mirror already contains sampled attributes.
    {
        let state = e.particles()?;
        if !state.explicit.contains_key(&id) && !state.scripted.contains_key(&id) {
            return Ok(particles);
        }
    }
    let seed = emitter_seed(e, id)?;
    let attrs = attributes::rows(e, id, &particles)?;
    for (i, p) in particles.iter_mut().enumerate() {
        let mut velocity = unity_point(frame, Vec3::from(p.velocity), false);
        if let Some(v) = attrs.get(i).and_then(|a| a.animated_velocity) {
            velocity += v;
        }
        let sample = Sample {
            age: if p.lifetime > 0. {
                (p.age / p.lifetime).clamp(0., 1.)
            } else {
                0.
            },
            speed: velocity.length(),
            seed,
            particle: u64::from(p.id as u32),
        };
        apply(fields, sample, color, size, p)?;
    }
    Ok(particles)
}

fn evaluate(e: &Engine, vm: &mut Runtime, a: &[Value], kind: Kind) -> R<Option<Value>> {
    let id = e.world()?.id(&a[0])?;
    let v = deref(vm, &a[1])?;
    let sample = sample(e, vm, emitter_seed(e, id)?, &v)?;
    let fields = effective_fields(e, vm, id)?;
    let result = match kind {
        Kind::Size | Kind::Size3 => {
            let start = match member(vm, &v, "m_StartSize")? {
                Value::F32(size) => Vec3::splat(size),
                size => e.layouts.vec3(vm, &size)?,
            };
            let current = sample.size(&fields, start).map_err(anyhow_err)?;
            if matches!(kind, Kind::Size) {
                Value::F32(current.x)
            } else {
                e.layouts.new_vec3(vm, current)?
            }
        }
        Kind::Color => {
            let color = member(vm, &v, "m_StartColor")?;
            let c = e.layouts.read(vm, "UnityEngine.Color32", &color)?;
            let linear = srgb(e)?;
            let start = std::array::from_fn(|i| {
                let component = c[i] / 255.;
                if linear && i < 3 {
                    crate::particles::srgb_to_linear(component)
                } else {
                    component
                }
            });
            let color = sample.color(&fields, start).map_err(anyhow_err)?;
            let bytes: [f32; 4] = std::array::from_fn(|i| {
                let c = color[i].clamp(0., 1.);
                let c = if !linear || i == 3 {
                    c
                } else if c <= 0.0031308 {
                    12.92 * c
                } else {
                    1.055 * c.powf(1. / 2.4) - 0.055
                };
                (c * 255.).round()
            });
            e.layouts.make(vm, "UnityEngine.Color32", &bytes)?
        }
    };
    if let Some(out) = a.get(2) {
        put(vm, out, result)?;
        Ok(None)
    } else {
        Ok(Some(result))
    }
}

pub(super) fn install(vm: &mut Runtime, e: &Shared) {
    for (owner, name, n, static_call, kind) in [
        (PARTICLE, "GetCurrentSize", 2, true, Kind::Size),
        (PARTICLE, "GetCurrentSize3D", 2, true, Kind::Size3),
        (PARTICLE, "GetCurrentColor", 2, true, Kind::Color),
        (
            PARTICLE,
            "INTERNAL_CALL_GetCurrentSize3D",
            3,
            true,
            Kind::Size3,
        ),
        (
            PARTICLE,
            "INTERNAL_CALL_GetCurrentColor",
            3,
            true,
            Kind::Color,
        ),
        (PS, "GetParticleCurrentSize", 1, false, Kind::Size),
        (
            PS,
            "INTERNAL_CALL_GetParticleCurrentSize3D",
            3,
            true,
            Kind::Size3,
        ),
        (
            PS,
            "INTERNAL_CALL_GetParticleCurrentColor",
            3,
            true,
            Kind::Color,
        ),
        (
            PS,
            "GetParticleCurrentSize3D_Injected",
            2,
            false,
            Kind::Size3,
        ),
        (
            PS,
            "GetParticleCurrentColor_Injected",
            2,
            false,
            Kind::Color,
        ),
    ] {
        on(vm, e, owner, &[name], n, static_call, move |e, vm, a| {
            evaluate(e, vm, a, kind)
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::managed::Value as Field;

    fn curve(scalar: f64) -> Field {
        Field::Struct(Fields(vec![
            ("minMaxState".into(), Field::Int(0)),
            ("scalar".into(), Field::Float(scalar)),
        ]))
    }

    #[test]
    fn scalar_separate_axis_and_speed_modules_compose() -> anyhow::Result<()> {
        let mut fields = Fields::default();
        for (path, value) in [
            ("SizeModule.enabled", Field::Bool(true)),
            ("SizeModule.separateAxes", Field::Bool(true)),
            ("SizeModule.curve", curve(2.)),
            ("SizeModule.y", curve(3.)),
            ("SizeModule.z", curve(4.)),
            ("SizeBySpeedModule.enabled", Field::Bool(true)),
            ("SizeBySpeedModule.range", Field::Floats(vec![2., 6.])),
            ("SizeBySpeedModule.curve", curve(0.5)),
        ] {
            props::set_field(&mut fields, path, value);
        }
        let sample = Sample {
            age: 0.25,
            speed: 4.,
            seed: 11,
            particle: 2,
        };
        assert_eq!(
            sample.size(&fields, Vec3::new(3., 4., 5.))?,
            Vec3::new(3., 6., 10.)
        );
        props::set_field(
            &mut fields,
            "SizeBySpeedModule.range",
            Field::Floats(vec![1., 1.]),
        );
        assert!(sample.size(&fields, Vec3::ONE).is_err());
        Ok(())
    }

    #[test]
    fn packed_gradient_preserves_independent_rgb_and_alpha_timing() -> anyhow::Result<()> {
        let mut fields = Fields::default();
        props::set_field(&mut fields, "ColorModule.enabled", Field::Bool(true));
        props::set_field(
            &mut fields,
            "ColorModule.gradient.minMaxState",
            Field::Int(1),
        );
        for (path, v) in [
            ("m_NumColorKeys", 2),
            ("m_NumAlphaKeys", 2),
            ("ctime0", 0),
            ("ctime1", 65535),
            ("atime0", 0),
            ("atime1", 32768),
            ("key0.rgba", 0xff0000ff),
            ("key1.rgba", 0x00ff0000),
        ] {
            props::set_field(
                &mut fields,
                &format!("ColorModule.gradient.maxGradient.{path}"),
                Field::Int(v),
            );
        }
        unpack_colors(&mut fields);
        let sample = Sample {
            age: 0.25,
            speed: 0.,
            seed: 11,
            particle: 2,
        };
        let c = sample.color(&fields, [0.5, 1., 1., 1.])?;
        for (x, y) in c.into_iter().zip([0.375, 0., 0.25, 0.5]) {
            assert!((x - y).abs() < 1e-4);
        }
        Ok(())
    }

    #[test]
    #[ignore = "requires original Mono Particle.GetCurrentSize and Particle.GetCurrentColor"]
    fn original_current_queries_use_the_caller_copy_even_with_the_same_seed() -> anyhow::Result<()>
    {
        use crysirror_dotnet::clr::value::ManagedByRef;
        let (e, mut vm, _, id) = super::super::module_tests::system()?;
        let ty = particle_layout(&e, &mut vm)?.ty;
        let object = e.world()?.wrapper(id)?;
        let getter = vm.find_method(ty.assembly, PARTICLE, "GetCurrentSize", 1)?;
        let tint = vm.find_method(ty.assembly, PARTICLE, "GetCurrentColor", 1)?;
        props::update_fields(&e, id, |f| {
            props::set_field(f, "SizeModule.enabled", Field::Bool(true));
            props::set_field(f, "SizeModule.curve", curve(0.25));
            props::set_field(f, "ColorModule.enabled", Field::Bool(true));
            props::set_field(f, "ColorModule.gradient.minMaxState", Field::Int(0));
            props::set_field(
                f,
                "ColorModule.gradient.maxColor",
                Field::Floats(vec![1., 1., 1., 0.5]),
            );
        })?;
        for (size, alpha) in [(4., 128.), (10., 254.)] {
            let Value::Struct(mut row) = vm.default_value(&ty)? else {
                unreachable!()
            };
            let initial = match member(&vm, &Value::Struct(row.clone()), "m_StartSize")? {
                Value::F32(_) => Value::F32(size),
                _ => e.layouts.new_vec3(&mut vm, Vec3::splat(size))?,
            };
            let color = e
                .layouts
                .make(&mut vm, "UnityEngine.Color32", &[128., 64., 32., alpha])?;
            for (k, v) in [
                ("m_StartSize", initial),
                ("m_StartColor", color),
                ("m_StartLifetime", Value::F32(4.)),
                ("m_Lifetime", Value::F32(2.)),
                ("m_RandomSeed", Value::I32(123)),
            ] {
                set_struct_field(&mut vm, &mut row, &ty, k, v)?;
            }
            let obj = vm.box_value(Value::Struct(row), &ty)?.as_object()?;
            let _held = vm.root(obj)?;
            let args = [Value::ByRef(ManagedByRef::Boxed(obj)), object.clone()];
            assert_eq!(
                vm.invoke(getter.clone(), &args)?,
                Some(Value::F32(size * 0.25))
            );
            let color = vm.invoke(tint.clone(), &args)?.unwrap();
            assert_eq!(
                e.layouts.read(&mut vm, "UnityEngine.Color32", &color)?,
                [128., 64., 32., alpha * 0.5]
            );
        }
        Ok(())
    }
}
