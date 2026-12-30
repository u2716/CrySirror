// SPDX-License-Identifier: MPL-2.0
//! AudioEchoFilter attached to an AudioSource's GameObject. The channel
//! mixer stores one bounded feedback delay, with a complementary dry mix.
use super::{Engine, Result, props};
use crate::native::{
    Shared,
    bind::props::mono6::{component_receiver, matches_call},
    host,
    world::Kind,
};
use crysirror_core::service::StereoEchoSpec;
use crysirror_dotnet::clr::{Runtime, Value, metadata::TypeSig, runtime::MethodKey};

const OWNER: &str = "UnityEngine.AudioEchoFilter";
const ECHO: i32 = 168;
const PROPERTIES: [(&str, &str, f32); 4] = [
    ("delay", "m_Delay", 500.),
    ("decayRatio", "m_DecayRatio", 0.5),
    ("wetMix", "m_WetMix", 1.),
    ("dryMix", "m_DryMix", 1.),
];

/// Invoked only after the paired original CoreModule and AudioModule checks.
pub(in crate::native::bind::audio) fn install(vm: &mut Runtime, e: &Shared, asm: usize) {
    let Ok(ty) = vm.find_type(asm, OWNER) else { return };
    for (property, field, default) in PROPERTIES {
        for setter in [false, true] {
            let name = format!("{}_{property}_Injected", if setter { "set" } else { "get" });
            let (params, ret) = if setter {
                (vec![TypeSig::I, TypeSig::R4], TypeSig::Void)
            } else {
                (vec![TypeSig::I], TypeSig::R4)
            };
            let Ok(m) = vm.find_method(asm, OWNER, &name, params.len()) else { continue };
            let Ok(d) = vm.assembly(asm).and_then(|a| a.method(m.token)) else { continue };
            if d.owner != ty.token || !matches_call(d, &params, &ret)
                || vm.has_any_binding(OWNER, &name, params.len(), true)
            {
                continue;
            }
            let mut parameter_types = vec!["System.IntPtr".into()];
            if setter {
                parameter_types.push("System.Single".into());
            }
            let (e, ty) = (e.clone(), ty.clone());
            vm.bind(MethodKey { type_name: OWNER.into(), name, is_static: true, parameter_types },
                move |vm, args| {
                    if args.len() != params.len() {
                        return Err(host("wrong AudioEchoFilter native arity"));
                    }
                    let target = component_receiver(&e, vm, &ty, ECHO, &args[0])?;
                    let id = e.world()?.id(&target)?;
                    if setter {
                        let value = crate::managed::Value::Float(f64::from(args[1].as_f32()?));
                        props::update_fields(&e, id, |f| props::set_field(f, field, value))?;
                        Ok(None)
                    } else {
                        Ok(Some(Value::F32(props::get_num(&e, id, field, f64::from(default))? as f32)))
                    }
                });
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
pub(super) struct Echo {
    // A replaced component with identical parameters starts with empty lines.
    _owner: i32,
    pub(super) spec: StereoEchoSpec,
}

pub(super) fn resolve(e: &Engine, source: i32, gain: &mut f32) -> Result<Option<Echo>> {
    let w = e.world()?;
    if w.component_ids(ECHO).is_empty() {
        return Ok(None);
    }
    let Kind::Component(src) = &w.obj(source)?.kind else { return Ok(None) };
    if src.fields.bool("BypassEffects") == Some(true) {
        return Ok(None);
    }
    let mut effects = w.go(src.go)?.components.iter().filter_map(|&id| {
        let obj = w.objects.get(&id)?;
        let Kind::Component(c) = &obj.kind else { return None };
        (obj.class == ECHO && c.enabled).then_some((id, &c.fields))
    });
    let Some((id, fields)) = effects.next() else { return Ok(None) };
    if effects.next().is_some() {
        e.warn("AudioEchoFilter: serial echo chains require more than one host delay line");
        return Ok(None);
    }
    let [delay, feedback, wet, dry] = PROPERTIES.map(|(_, key, default)| {
        props::num(fields.get(key)).map_or(default, |n| n as f32)
    });
    if !(10.0..=2000.).contains(&delay) {
        e.warn("AudioEchoFilter: current mixer supports only 10 to 2000 ms of Unity echo delay");
        return Ok(None);
    }
    if [wet, dry, feedback].iter().any(|n| !(0.0..=1.).contains(n)) {
        e.warn("AudioEchoFilter: invalid dry/wet or decay ratio");
        return Ok(None);
    }
    // Unity's independent gains are dry*x + wet*delayed. The mixer applies
    // voice gain after feedback, so factoring out dry+wet leaves the delayed
    // signal circulating at exactly the requested decay ratio.
    let sum = dry + wet;
    if *gain * sum > 4. {
        e.warn("AudioEchoFilter: combined voice gain exceeds host mixer range");
        return Ok(None);
    }
    *gain *= sum;
    Ok(Some(Echo {
        _owner: id,
        spec: StereoEchoSpec {
            wet: if sum > 0. { wet / sum } else { 0. },
            feedback,
            delay_ms: [delay; 2],
            cross_feedback: false,
        },
    }))
}
