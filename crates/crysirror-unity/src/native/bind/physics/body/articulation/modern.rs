// SPDX-License-Identifier: MPL-2.0
//! Mono player articulation commands. Reuse the active solver and
//! its latest reduced-space cache; avoid resynchronising from Transform
//! when publishing in the opposite direction.
use super::*;

use crate::native::bind::matches_static_icall;

/// The two native forms take the same reduced-space references. The
/// generated static icall adds the component handle before those references.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Receiver {
    Instance,
    Handle,
}

pub(super) fn receiver(vm: &Runtime, e: &Engine, name: &str, arity: usize) -> Option<Receiver> {
    let ty = e.managed_type(vm, BODY).ok()?;
    let module = vm.assembly(ty.assembly).ok()?;
    let mut params = vec![TypeSig::I];
    if arity != 0 {
        let reduced = vm.find_type(ty.assembly, REDUCED).ok()?;
        params.resize(
            1 + arity,
            TypeSig::ByRef(Box::new(TypeSig::ValueType(reduced.token))),
        );
    }
    module
        .type_def(ty.token)
        .ok()?
        .methods
        .iter()
        .filter_map(|t| module.method(*t).ok())
        .find_map(|m| {
            if m.name != name {
                return None;
            }
            if matches_static_icall(m, &params, &TypeSig::Void) {
                return Some(Receiver::Handle);
            }
            let sig = &m.signature;
            (m.body.is_none()
                && m.flags & 0x2410 == 0
                && m.impl_flags == 0x1000
                && sig.has_this
                && !sig.explicit_this
                && sig.generic_arity == 0
                && sig.sentinel.is_none()
                && sig.calling_convention == 0
                && sig.params == params[1..]
                && sig.return_type == TypeSig::Void)
                .then_some(Receiver::Instance)
        })
}

/// Non-list commands preserve the original MarshalNotNull and return-value
/// wrappers. Decode the owning link only at the actual icall boundary.
pub(super) fn link_call(
    vm: &mut Runtime,
    e: &Shared,
    name: &str,
    arity: usize,
    f: impl Fn(&Engine, &mut Runtime, &[Value]) -> R<Option<Value>> + Send + Sync + 'static,
) {
    match receiver(vm, e, name, arity) {
        None => return,
        Some(Receiver::Instance) => return on(vm, e, BODY, &[name], arity, false, f),
        Some(Receiver::Handle) => {}
    }
    let Ok(ty) = e.managed_type(vm, BODY) else {
        return;
    };
    let engine = e.clone();
    vm.bind_named(BODY, name, arity + 1, true, move |vm, a| {
        let link = props::mono6::component_receiver(&engine, vm, &ty, ARTICULATION, &a[0])?;
        let mut values = a.to_vec();
        values[0] = link;
        f(&engine, vm, &values)
    });
}

pub(super) fn install(vm: &mut Runtime, e: &Shared) {
    let Ok(body) = e.managed_type(vm, BODY) else {
        return;
    };
    if vm
        .find_method(body.assembly, BODY, "GetDenseJacobianFields_Internal", 3)
        .is_ok()
    {
        // 6000.7 228ddd2..228deac: rows, cols, row-major list, size.
        // Keep the original public wrapper's allocation of matrixData.
        on(
            vm,
            e,
            BODY,
            &["GetDenseJacobianFields_Internal"],
            3,
            false,
            |e, vm, a| {
                let id = e.world()?.id(&a[0])?;
                let (fixed, nodes) = inverse::solver_tree(e, vm, id)?;
                let (rows, cols, matrix) = compute_jacobian(fixed, &nodes);
                let count = matrix.len();
                let list = a[3].as_object()?;
                vm.list_assign(list, matrix.into_iter().map(Value::F32).collect())?;
                put(vm, &a[1], Value::I32(rows as i32))?;
                put(vm, &a[2], Value::I32(cols as i32))?;
                Ok(Some(Value::I32(count as i32)))
            },
        );
    }
}
