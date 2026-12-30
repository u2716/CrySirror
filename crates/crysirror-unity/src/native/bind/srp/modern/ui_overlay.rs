// SPDX-License-Identifier: MPL-2.0
//! The one-camera API returns a RendererList by value. Its generated call
//! receives the context by reference, the marshalled camera and an out list.
use super::{CTX, RendererList, Runtime, Shared, context, host, new_list, on};
use crate::native::{Engine, R, bind::matches_static_icall, render};
use crysirror_dotnet::clr::Value;
use crysirror_dotnet::clr::metadata::TypeSig;

const CREATE: &str = "CreateUIOverlayRendererList_Internal_Injected";

const DRAW: &str = "DrawUIOverlay_Internal_Injected";

// Direct draws predate RendererList. Those players take a Camera reference,
// while later wrappers marshal Camera to its cached receiver.
fn direct_draw(vm: &Runtime) -> bool {
    vm.assemblies().any(|(index, asm)| {
        if asm.name != "UnityEngine.CoreModule" {
            return false;
        }
        let (Ok(ctx), Ok(cam)) = (
            vm.find_type(index, CTX),
            vm.find_type(index, "UnityEngine.Camera"),
        ) else {
            return false;
        };
        let Ok(owner) = asm.type_def(ctx.token) else {
            return false;
        };
        let context = TypeSig::ByRef(Box::new(TypeSig::ValueType(ctx.token)));
        owner
            .methods
            .iter()
            .filter_map(|&t| asm.method(t).ok())
            .any(|m| {
                m.name == DRAW
                    && [TypeSig::Class(cam.token), TypeSig::I]
                        .into_iter()
                        .any(|camera| {
                            matches_static_icall(m, &[context.clone(), camera], &TypeSig::Void)
                        })
            })
    })
}

fn supported(vm: &Runtime) -> bool {
    vm.assemblies().any(|(index, asm)| {
        if asm.name != "UnityEngine.CoreModule" {
            return false;
        }
        let (Ok(ctx), Ok(list)) = (
            vm.find_type(index, CTX),
            vm.find_type(index, "UnityEngine.Rendering.RendererList"),
        ) else {
            return false;
        };
        let Ok(owner) = asm.type_def(ctx.token) else {
            return false;
        };
        let by_ref = |token| TypeSig::ByRef(Box::new(TypeSig::ValueType(token)));
        let args = [by_ref(ctx.token), TypeSig::I, by_ref(list.token)];
        owner
            .methods
            .iter()
            .filter_map(|&t| asm.method(t).ok())
            .any(|m| m.name == CREATE && matches_static_icall(m, &args, &TypeSig::Void))
    })
}

fn capture(e: &Engine, vm: &mut Runtime, a: &[Value]) -> R<render::OverlaySnapshot> {
    context::valid_2019(e, vm, &a[0])?;
    let cam = context::camera_id(e, &a[1])?;
    if !crate::native::bind::props::with_fields(e, cam, |f, _| render::screen_camera(f))? {
        return Err(host("UI overlay camera does not target the host display"));
    }
    render::overlay_snapshot(e, vm)
}

pub(super) fn install(vm: &mut Runtime, e: &Shared) {
    if supported(vm) {
        on(vm, e, CTX, &[CREATE], 3, true, |e, vm, a| {
            let groups = capture(e, vm, a)?;
            new_list(e, vm, &a[2], RendererList::UiOverlay(groups))
        });
    }
    if !direct_draw(vm) {
        return;
    }
    on(vm, e, CTX, &[DRAW], 2, true, |e, vm, a| {
        let groups = capture(e, vm, a)?;
        e.gfx()?
            .srp
            .pending_2019
            .push(context::Queued2019::UiOverlay(groups));
        Ok(None)
    });
}

#[cfg(test)]
mod tests;
