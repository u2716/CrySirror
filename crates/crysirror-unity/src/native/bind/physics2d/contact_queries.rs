// SPDX-License-Identifier: MPL-2.0
//! Touching is a property of the last physics step. Moving transforms or
//! synchronizing actors between steps must not invent new contacts.
use super::*;

const COLLIDER: &str = "UnityEngine.Collider2D";
const FILTER: &str = "UnityEngine.ContactFilter2D";

// The unfiltered IsTouching(self, collider) and the old static
// INTERNAL_CALL_IsTouching(self, ref filter) have identical host arity.
// The generic spelling adapter cannot distinguish those operands.
pub(super) fn install_legacy(vm: &mut Runtime, e: &Shared) {
    for owner in [P2, COLLIDER, RB] {
        let Ok(Some(ty)) = e.managed_type_if_loaded(vm, owner) else {
            continue;
        };
        let Ok(receiver) = vm.find_type(ty.assembly, if owner == RB { RB } else { COLLIDER })
        else {
            continue;
        };
        let Ok(filter_ty) = vm.find_type(ty.assembly, FILTER) else {
            continue;
        };
        let name = "INTERNAL_CALL_IsTouching";
        let params = [
            TypeSig::Class(receiver.token),
            TypeSig::ByRef(Box::new(TypeSig::ValueType(filter_ty.token))),
        ];
        let Ok(method) = vm.find_method(ty.assembly, owner, name, params.len()) else {
            continue;
        };
        if !vm
            .assembly(ty.assembly)
            .and_then(|a| a.method(method.token))
            .is_ok_and(|m| crate::native::bind::matches_static_icall(m, &params, &TypeSig::Bool))
        {
            continue;
        }
        on(
            vm,
            e,
            owner,
            &[name],
            params.len(),
            true,
            move |e, vm, a| {
                let id = e.world()?.id(&a[0])?;
                let mine = if owner == RB {
                    body_colliders(e, id)?
                } else {
                    vec![id]
                };
                let f = filter(e, vm, &a[1])?;
                Ok(boolean(touch_any(e, &mine, None, Some(&f), None)?))
            },
        );
    }
}

struct ContactQuery<'a> {
    mine: &'a [i32],
    other: Option<i32>,
    filter: Option<&'a Filter>,
    mask: Option<i32>,
}

impl ContactQuery<'_> {
    fn side(&self, pair: &events::Event, cols: &[Collider2]) -> Option<usize> {
        let me = (0..2).find(|&i| self.mine.contains(&pair.collider(i)))?;
        let y = pair.collider(1 - me);
        if self.mine.contains(&y) || self.other.is_some_and(|id| id != y) {
            return None;
        }
        collider_shape(cols, pair.collider(me))?;
        let target = collider_shape(cols, y)?;
        if self
            .mask
            .is_some_and(|mask| mask & (1 << target.layer) == 0)
            || self
                .filter
                .is_some_and(|f| !f.accepts(target) || pair.sensor && !f.triggers)
        {
            return None;
        }
        // Trigger overlaps have no surface normal or impulse manifold.
        if !pair.sensor
            && self.filter.is_some_and(|f| {
                f.normal.is_some()
                    && !pair
                        .points
                        .iter()
                        .any(|p| f.accepts_normal(pair.normal(me, p)))
            })
        {
            return None;
        }
        Some(me)
    }

    fn visit(&self, e: &Engine, mut hit: impl FnMut(&events::Event, usize) -> R<bool>) -> R<bool> {
        clear_inactive_pairs(e)?;
        let Some(pairs) = sim(e)?.as_ref().map(|s| s.last_contacts.clone()) else {
            return Ok(false);
        };
        if pairs.is_empty() {
            return Ok(false);
        }
        let cols = colliders(e)?;
        for pair in pairs.iter() {
            let Some(me) = self.side(pair, &cols) else {
                continue;
            };
            if !contact_disabled(e, pair.collider(0), pair.collider(1))? && hit(pair, me)? {
                return Ok(true);
            }
        }
        Ok(false)
    }
}

pub(super) fn touch_any(
    e: &Engine,
    mine: &[i32],
    other: Option<i32>,
    filter: Option<&Filter>,
    mask: Option<i32>,
) -> R<bool> {
    ContactQuery {
        mine,
        other,
        filter,
        mask,
    }
    .visit(e, |_, _| Ok(true))
}

pub(super) fn contacts(
    e: &Engine,
    vm: &mut Runtime,
    mine: &[i32],
    other: Option<i32>,
    f: &Filter,
    colliders_only: bool,
) -> R<Vec<Value>> {
    let mut out = Vec::new();
    let mut seen = std::collections::BTreeSet::new();
    ContactQuery {
        mine,
        other,
        filter: Some(f),
        mask: None,
    }
    .visit(e, |pair, me| {
        if colliders_only {
            let id = pair.collider(1 - me);
            if seen.insert(id) {
                out.push(e.world()?.wrapper(id)?);
            }
        } else if !pair.sensor {
            for p in pair
                .points
                .iter()
                .filter(|p| f.accepts_normal(pair.normal(me, p)))
            {
                out.push(pair.point(e, vm, me, p)?);
            }
        }
        Ok(false)
    })?;
    Ok(out)
}

#[cfg(test)]
#[path = "contact_query_tests.rs"]
mod tests;
