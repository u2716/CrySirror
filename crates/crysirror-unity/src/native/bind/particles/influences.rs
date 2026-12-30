// SPDX-License-Identifier: MPL-2.0
//! ExternalForcesModule has one ordered vector of PPtr<ParticleSystemForceField>.
//! Older CIL passes the ParticleSystem itself, later calls pass ref module.
//! Compare resolved objects: scene PPtrs and script-assigned instance PPtrs
//! can designate the same force field.
use super::{effective_fields, on, owner, props};
use crate::managed::{Fields, Value as Field};
use crate::native::{Engine, R, Shared, host, math::boolean};
use crysirror_dotnet::clr::{Runtime, Value};

const EXT: &str = "UnityEngine.ParticleSystem+ExternalForcesModule";
const LIST: &str = "ExternalForcesModule.influenceList";

#[derive(Clone, Copy)]
enum Operation {
    Count,
    Get,
    Set,
    Add,
    Remove,
    RemoveAt,
    Clear,
    Affected,
}

fn index(value: &Value, count: usize) -> R<usize> {
    usize::try_from(value.as_i32()?)
        .ok()
        .filter(|&i| i < count)
        .ok_or_else(|| host("ExternalForcesModule influence index out of range"))
}

fn field_id(e: &Engine, value: &Value) -> R<i32> {
    let w = e.world()?;
    let id = w.id(value)?;
    if w.obj(id)?.class != 330 {
        return Err(host("expected a ParticleSystemForceField"));
    }
    Ok(id)
}

fn reference(id: i32) -> Field {
    Field::PPtr(crate::PPtr {
        file_id: props::INSTANCE_FILE,
        path_id: i64::from(id),
    })
}

fn resolve(e: &Engine, vm: &mut Runtime, file: Option<usize>, entry: &Field) -> R<Value> {
    let Field::PPtr(ptr) = entry else {
        return Err(host("invalid ExternalForcesModule influence entry"));
    };
    props::resolve_pointer(e, vm, file, Some(*ptr))
}

fn matches_filter(fields: &Fields, layer: i32, listed: impl FnOnce() -> R<bool>) -> R<bool> {
    let module = fields
        .fields("ExternalForcesModule")
        .ok_or_else(|| host("missing ExternalForcesModule"))?;
    let filter = module
        .int("influenceFilter")
        .ok_or_else(|| host("missing influenceFilter"))?;
    if filter == 1 {
        return listed();
    }
    if !matches!(filter, 0 | 2) {
        return Err(host("unknown ParticleSystemGameObjectFilter"));
    }
    let mask = match module.get("influenceMask") {
        Some(Field::Struct(bits)) => bits.int("m_Bits"),
        Some(Field::Int(mask)) => Some(*mask),
        _ => None,
    }
    .ok_or_else(|| host("missing influenceMask bits"))? as u32;
    let included = (0..32).contains(&layer) && mask & (1u32 << layer) != 0;
    Ok(included || (filter == 2 && listed()?))
}

fn invoke(e: &Engine, vm: &mut Runtime, args: &[Value], op: Operation) -> R<Option<Value>> {
    let id = owner(e, vm, &args[0], true)?.ok_or_else(|| host("missing external forces owner"))?;
    if e.world()?.obj(id)?.class != 198 {
        return Err(host("expected a ParticleSystem"));
    }
    let (entries, file) = props::with_fields(e, id, |f, file| {
        let list = match props::field(f, LIST) {
            Some(Field::Array(v)) => Ok(v.clone()),
            None => Ok(Vec::new()),
            _ => Err(host("invalid ExternalForcesModule influenceList")),
        };
        (list, file)
    })?;
    let mut list = entries?;
    match op {
        Operation::Count => return Ok(Some(Value::I32(list.len() as i32))),
        Operation::Get => {
            let i = index(&args[1], list.len())?;
            return Ok(Some(resolve(e, vm, file, &list[i])?));
        }
        Operation::Set => {
            let i = index(&args[1], list.len())?;
            list[i] = reference(field_id(e, &args[2])?);
        }
        Operation::RemoveAt => {
            list.remove(index(&args[1], list.len())?);
        }
        Operation::Clear => list.clear(),
        Operation::Add | Operation::Remove | Operation::Affected => {
            let field = field_id(e, &args[1])?;
            let find = |vm: &mut Runtime| -> R<Option<usize>> {
                for (i, entry) in list.iter().enumerate() {
                    let object = resolve(e, vm, file, entry)?;
                    if e.world()?.try_id(&object) == Some(field) {
                        return Ok(Some(i));
                    }
                }
                Ok(None)
            };
            if matches!(op, Operation::Affected) {
                let layer = {
                    let w = e.world()?;
                    w.go(w.owner(field)?)?.layer
                };
                let fields = effective_fields(e, vm, id)?;
                return Ok(boolean(matches_filter(&fields, layer, || {
                    Ok(find(vm)?.is_some())
                })?));
            }
            match (op, find(vm)?) {
                (Operation::Add, None) => list.push(reference(field)),
                (Operation::Remove, Some(i)) => {
                    list.remove(i);
                }
                _ => return Ok(None),
            }
        }
    }
    props::update_fields(e, id, |f| props::set_field(f, LIST, Field::Array(list)))?;
    Ok(None)
}

pub(super) fn install(vm: &mut Runtime, e: &Shared) {
    let Ok(ty) = e.managed_type(vm, EXT) else {
        return;
    };
    for (op, name, arity, is_static) in [
        (Operation::Affected, "IsAffectedBy_Internal", 2, true),
        (Operation::Affected, "IsAffectedBy_Injected", 2, true),
        (Operation::Count, "GetInfluenceCount", 1, true),
        (Operation::Count, "get_influenceCount_Injected", 1, true),
        (Operation::Count, "get_influenceCount", 0, false),
        (Operation::Add, "AddInfluence", 2, true),
        (Operation::Add, "AddInfluence_Injected", 2, true),
        (Operation::Remove, "RemoveInfluence", 2, true),
        (Operation::Remove, "RemoveInfluence_Injected", 2, true),
        (Operation::RemoveAt, "RemoveInfluenceAtIndex", 2, true),
        (
            Operation::RemoveAt,
            "RemoveInfluenceAtIndex_Injected",
            2,
            true,
        ),
        (Operation::RemoveAt, "RemoveInfluenceAtIndex", 1, false),
        (Operation::Clear, "RemoveAllInfluences_Injected", 1, true),
        (Operation::Clear, "RemoveAllInfluences", 0, false),
        (Operation::Set, "SetInfluence", 3, true),
        (Operation::Set, "SetInfluence_Injected", 3, true),
        (Operation::Get, "GetInfluence", 2, true),
        (Operation::Get, "GetInfluence_Injected", 2, true),
        (Operation::Get, "GetInfluence", 1, false),
    ] {
        if crate::native::bind::native_entries(vm, ty.assembly, EXT, name, arity)
            .iter()
            .any(|sig| sig.has_this != is_static)
        {
            on(vm, e, EXT, &[name], arity, is_static, move |e, vm, a| {
                invoke(e, vm, a, op)
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn layer_and_list_queries_short_circuit_and_preserve_high_mask_bit() {
        let mut fields = Fields::default();
        props::set_field(
            &mut fields,
            "ExternalForcesModule.influenceMask.m_Bits",
            Field::Int(1 << 31),
        );
        let filter = "ExternalForcesModule.influenceFilter";
        props::set_field(&mut fields, filter, Field::Int(0));
        assert!(matches_filter(&fields, 31, || unreachable!()).unwrap());
        assert!(!matches_filter(&fields, 30, || unreachable!()).unwrap());
        props::set_field(&mut fields, filter, Field::Int(1));
        assert!(!matches_filter(&fields, 31, || Ok(false)).unwrap());
        props::set_field(&mut fields, filter, Field::Int(2));
        assert!(matches_filter(&fields, 31, || unreachable!()).unwrap());
        assert!(matches_filter(&fields, 30, || Ok(true)).unwrap());
        assert!(!matches_filter(&fields, 30, || Ok(false)).unwrap());
        props::set_field(&mut fields, filter, Field::Int(3));
        assert!(matches_filter(&fields, 30, || unreachable!()).is_err());
    }

    #[test]
    #[ignore = "requires original Unity Mono modules with ExternalForcesModule"]
    fn original_external_forces_module_uses_one_ordered_list() -> anyhow::Result<()> {
        use crate::native::bind::{self, core};
        use anyhow::Context;
        use crysirror_dotnet::clr::value::ManagedByRef;

        let (e, mut vm, ps, id) = super::super::module_tests::system()?;
        let ty = e.managed_type(&mut vm, "UnityEngine.ParticleSystemForceField")?;
        let mut fields = vec![];
        for layer in [5, 31] {
            let go = core::create_game_object(&e, &mut vm, None, "Field", false)?;
            e.world()?.go_mut(go)?.layer = layer;
            let field = core::add_component(&e, &mut vm, go, &ty)?;
            fields.push(e.world()?.wrapper(field)?);
        }
        let ext = vm.find_type(ps.assembly, EXT)?;
        let getter = vm.find_method(ps.assembly, super::super::PS, "get_externalForces", 0)?;
        let receiver = e.world()?.wrapper(id)?;
        let module = vm.invoke(getter, &[receiver])?.context("externalForces")?;
        let boxed = vm.box_value(module, &ext)?.as_object()?;
        let _root = vm.root(boxed)?;
        let call = |vm: &mut Runtime, name: &str, args: &[Value]| -> R<Option<Value>> {
            let m = vm.find_method(ps.assembly, EXT, name, args.len())?;
            let mut operands = vec![Value::ByRef(ManagedByRef::Boxed(boxed))];
            operands.extend_from_slice(args);
            vm.invoke(m, &operands)
        };
        let affected = |vm: &mut Runtime, i: usize| {
            call(vm, "IsAffectedBy", &fields[i..=i])?
                .context("IsAffectedBy")?
                .as_i32()
                .map_err(anyhow::Error::from)
        };
        call(&mut vm, "set_influenceFilter", &[Value::I32(1)])?;
        call(&mut vm, "AddInfluence", &fields[..1])?;
        assert_eq!(
            call(&mut vm, "get_influenceCount", &[])?,
            Some(Value::I32(1))
        );
        assert_eq!((affected(&mut vm, 0)?, affected(&mut vm, 1)?), (1, 0));
        let at = Value::I32(0);
        call(&mut vm, "SetInfluence", &[at.clone(), fields[1].clone()])?;
        assert_eq!(
            call(&mut vm, "GetInfluence", std::slice::from_ref(&at))?,
            Some(fields[1].clone())
        );
        assert_eq!((affected(&mut vm, 0)?, affected(&mut vm, 1)?), (0, 1));
        for bad in [-1, 1] {
            assert!(
                call(
                    &mut vm,
                    "SetInfluence",
                    &[Value::I32(bad), fields[0].clone()]
                )
                .is_err()
            );
        }
        assert_eq!(affected(&mut vm, 1)?, 1);
        if vm
            .find_method(ps.assembly, EXT, "set_influenceMask", 1)
            .is_ok()
        {
            let mask = bind::physics::named(
                &e,
                &mut vm,
                "UnityEngine.LayerMask",
                &[("m_Mask", Value::I32(i32::MIN))],
            )?;
            call(&mut vm, "set_influenceMask", &[mask])?;
            call(&mut vm, "RemoveAllInfluences", &[])?;
            assert_eq!(
                call(&mut vm, "get_influenceCount", &[])?,
                Some(Value::I32(0))
            );
            call(&mut vm, "set_influenceFilter", &[Value::I32(0)])?;
            assert_eq!((affected(&mut vm, 0)?, affected(&mut vm, 1)?), (0, 1));
        }
        Ok(())
    }
}
