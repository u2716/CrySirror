// SPDX-License-Identifier: MPL-2.0
//! The generated wrapper takes List<RaycastHit2D> even when its injected
//! callee takes a BlittableListWrapper. Match the managed arguments here.
use super::*;
use crate::native::bind::generated_wrappers;
use crysirror_dotnet::clr::metadata::{Assembly, MethodDef};

#[derive(Clone, Copy)]
struct Layout {
    posed: bool,
    // Indices in the operands after direction and distance.
    filter: Option<usize>,
    siblings: Option<usize>,
    check: Option<usize>,
}

fn layout(asm: &Assembly, method: &MethodDef, body: bool) -> Option<Layout> {
    use TypeSig::{Bool, GenericInst, I4, R4, ValueType};
    let sig = &method.signature;
    if !sig.has_this || sig.return_type != I4 || sig.generic_arity != 0 {
        return None;
    }
    let [
        input @ ..,
        GenericInst {
            is_value_type: false,
            base,
            args,
        },
    ] = sig.params.as_slice()
    else {
        return None;
    };
    let [ValueType(hit)] = args.as_slice() else {
        return None;
    };
    if asm.type_name(*base).ok()? != "System.Collections.Generic.List`1"
        || asm.type_name(*hit).ok()? != HIT
    {
        return None;
    }
    let (posed, input) = match input {
        [ValueType(p), R4, ValueType(d), R4, rest @ ..]
            if p == d && asm.type_name(*p).ok()? == "UnityEngine.Vector2" =>
        {
            (true, rest)
        }
        [ValueType(d), R4, rest @ ..] if asm.type_name(*d).ok()? == "UnityEngine.Vector2" => {
            (false, rest)
        }
        _ => return None,
    };
    // The extra checkIgnoreColliders flag precedes the filter on the body
    // and follows ignoreSiblingColliders on the collider. A five-argument
    // Collider2D.CastList can also be the older filtered form.
    let (filter, siblings, check) = match (body, input) {
        (true, []) => (None, None, None),
        (true, [ValueType(_)]) => (Some(0), None, None),
        (true, [Bool]) => (None, None, Some(0)),
        (true, [Bool, ValueType(_)]) => (Some(1), None, Some(0)),
        (false, [Bool]) => (None, Some(0), None),
        (false, [ValueType(_), Bool]) => (Some(0), Some(1), None),
        (false, [Bool, Bool]) => (None, Some(0), Some(1)),
        (false, [ValueType(_), Bool, Bool]) => (Some(0), Some(1), Some(2)),
        _ => return None,
    };
    if let Some(i) = filter {
        let ValueType(token) = input[i] else {
            return None;
        };
        if asm.type_name(token).ok()? != "UnityEngine.ContactFilter2D" {
            return None;
        }
    }
    Some(Layout {
        posed,
        filter,
        siblings,
        check,
    })
}

pub(super) fn install(vm: &mut Runtime, e: &Shared) {
    for owner in [RB, C2] {
        let body = owner == RB;
        let Ok(Some(ty)) = e.managed_type_if_loaded(vm, owner) else {
            continue;
        };
        let Ok(asm) = vm.assembly(ty.assembly) else {
            continue;
        };
        let Ok(def) = asm.type_def(ty.token) else {
            continue;
        };
        let casts: Vec<_> = def
            .methods
            .iter()
            .filter_map(|token| {
                let m = asm.method(*token).ok()?;
                let posed = match m.name.as_str() {
                    "CastList_Internal"
                    | "CastFilteredList_Internal"
                    | "CastListFiltered_Internal" => false,
                    "CastFrom_Internal" | "CastFromFiltered_Internal" => true,
                    _ => return None,
                };
                let layout = layout(asm, m, body)?;
                if posed != layout.posed || (m.name.contains("Filtered") && layout.filter.is_none())
                {
                    return None;
                }
                generated_wrappers::injected(asm, &def.methods, m)?;
                Some((m.name.clone(), m.signature.params.len(), layout))
            })
            .collect();
        for (name, arity, layout) in casts {
            on(vm, e, owner, &[&name], arity, false, move |e, vm, a| {
                let (mine, now) = subject(e, &a[0], body)?;
                let mut cols = colliders(e)?;
                let input = if layout.posed {
                    cols = posed(cols, &mine, now, pose(e, vm, &a[1..])?);
                    &a[3..]
                } else {
                    &a[1..]
                };
                let dir = e.layouts.vec2(vm, &input[0])?;
                let max = f32_arg(&input[1])?;
                let flags = &input[2..];
                let f = match layout.filter {
                    Some(i) => filter(e, vm, &flags[i])?,
                    None => {
                        let mut f = default_filter(e)?;
                        // Collider2D.Cast's unfiltered array overload builds
                        // this mask in managed code. The list overload sends
                        // only the sibling flag and delegates the same work.
                        if !body && let Some(c) = collider_shape(&cols, mine[0]) {
                            f.mask = Some(layer_filter(&auto::static_fields(e, P2)?.0, c.layer));
                        }
                        f
                    }
                };
                let siblings = match layout.siblings {
                    Some(i) => bool_arg(&flags[i])?,
                    None => true,
                };
                let hits = if let Some(i) = layout.check
                    && bool_arg(&flags[i])?
                {
                    checked_cast(e, &cols, &mine, &f, dir, max, siblings)?
                } else {
                    self_cast(&cols, &mine, &f, dir, max, siblings)
                };
                hits_out(e, vm, Out::List, hits, input.last())
            });
        }
    }
}
