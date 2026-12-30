// SPDX-License-Identifier: MPL-2.0
//! Unity 2018.1 UIElementsModule, before the YogaValue/Config ABI.
//! CSS lengths are raw points (NaN = undefined); callback identity is
//! the node pointer, not a managed YogaNode object.
use super::*;

#[cfg(test)]
mod tests;

pub(super) const NATIVE: &str = "UnityEngine.CSSLayout.Native";

#[derive(Default)]
pub(super) struct Legacy {
    config: Option<ConfigId>,
    contexts: HashMap<NodeId, isize>,
}

fn config(s: &mut State) -> R<ConfigId> {
    if let Some(id) = s.css.config {
        return Ok(id);
    }
    let id = s.tree.new_config();
    // Pixel rounding is opt-in in CSSLayout, unlike Yoga's default.
    s.tree.config_mut(id).map_err(flex_err)?.point_scale_factor = 0.;
    s.css.config = Some(id);
    Ok(id)
}

fn node(v: &Value) -> R<NodeId> {
    let n = node_of(v)?;
    if node_ptr(n) != *v {
        return Err(host("invalid CSSLayout node"));
    }
    Ok(n)
}

pub(super) fn install(vm: &mut Runtime, e: &Shared) {
    if !matches!(e.managed_type_if_loaded(vm, NATIVE), Ok(Some(_))) {
        return;
    }
    styles(vm, e);
    on(vm, e, NATIVE, &["CSSNodePrint"], 2, true, |e, vm, a| {
        use crysirror_dotnet::clr::value::{FieldHandle, ManagedByRef};
        let (n, options) = (node(&a[0])?, a[1].as_i32()?);
        let message = tree(e, |t| t.print(n, options))?;
        // CSSNode.Print temporarily installs a StringBuilder delegate.
        let ty = e.managed_type(vm, "UnityEngine.CSSLayout.CSSLogger")?;
        let asm = vm.assembly(ty.assembly)?;
        let token = asm
            .type_def(ty.token)?
            .fields
            .iter()
            .copied()
            .find(|&t| asm.field(t).is_ok_and(|f| f.name == "Logger"))
            .ok_or_else(|| host("CSSLogger.Logger is missing"))?;
        let field = FieldHandle::new(ty.assembly, token, ty);
        let logger = vm.read_byref(&ManagedByRef::Static(field.into()))?;
        if let Value::Object(d) = logger {
            let text = Value::Object(vm.string(&message)?);
            vm.call_delegate(d, &[Value::I32(2), text])?;
        } else {
            log::info!("CSSLayout node:\n{message}");
        }
        Ok(None)
    });
    on(vm, e, NATIVE, &["CSSNodeNew"], 0, true, |e, _, _| {
        with(e, |s| {
            let id = config(s)?;
            let n = s.tree.new_node(id).map_err(flex_err)?;
            s.css.contexts.insert(n, 0);
            Ok(Some(node_ptr(n)))
        })
    });
    on(
        vm,
        e,
        NATIVE,
        &["CSSNodeGetInstanceCount"],
        0,
        true,
        |e, _, _| Ok(Some(Value::I32(state(e)?.css.contexts.len() as i32))),
    );
    on(
        vm,
        e,
        NATIVE,
        &["CSSNodeInit", "CSSNodeResetInternal"],
        1,
        true,
        |e, _, a| {
            with(e, |s| {
                let n = node(&a[0])?;
                s.tree.reset_node(n).map_err(flex_err)?;
                clear_owner(e, s, n)?;
                s.css.contexts.insert(n, 0);
                Ok(None)
            })
        },
    );
    on(
        vm,
        e,
        NATIVE,
        &["CSSNodeFreeInternal"],
        1,
        true,
        |e, _, a| {
            with(e, |s| {
                let n = node(&a[0])?;
                s.tree.free_node(n).map_err(flex_err)?;
                clear_owner(e, s, n)?;
                s.css.contexts.remove(&n);
                Ok(None)
            })
        },
    );
    // Context is an opaque IntPtr, including when queried by the measure
    // delegate while the layout tree has been moved outside the lock.
    for (name, set) in [("CSSNodeGetContext", false), ("CSSNodeSetContext", true)] {
        on(
            vm,
            e,
            NATIVE,
            &[name],
            1 + usize::from(set),
            true,
            move |e, _, a| {
                let mut s = state(e)?;
                let slot = s
                    .css
                    .contexts
                    .get_mut(&node(&a[0])?)
                    .ok_or_else(|| host("invalid CSSLayout context"))?;
                if set {
                    *slot = a[1].as_native_int()?;
                    Ok(None)
                } else {
                    Ok(Some(Value::NativeInt(*slot)))
                }
            },
        );
    }
    for (name, enable) in [("RegisterWrapper", true), ("UnegisterWrapper", false)] {
        on(
            vm,
            e,
            "UnityEngine.CSSLayoutCallbacks",
            &[name],
            1,
            true,
            move |e, _, a| {
                with(e, |s| {
                    let n = node(&a[0])?;
                    s.tree.set_measure(n, enable).map_err(flex_err)?;
                    s.tree.invalidate(n).map_err(flex_err)?;
                    clear_owner(e, s, n)?;
                    if enable {
                        s.managed.insert(n, Owner::Css);
                    }
                    Ok(None)
                })
            },
        );
    }
    for (name, set) in [
        ("CSSLayoutSetExperimentalFeatureEnabled", true),
        ("CSSLayoutIsExperimentalFeatureEnabled", false),
    ] {
        on(
            vm,
            e,
            NATIVE,
            &[name],
            1 + usize::from(set),
            true,
            move |e, _, a| {
                with(e, |s| {
                    let id = config(s)?;
                    let cfg = s.tree.config_mut(id).map_err(flex_err)?;
                    let rounding = match a[0].as_i32()? {
                        0 => true,
                        1 => false,
                        _ => return Err(host("unknown CSS experimental feature")),
                    };
                    if !set {
                        return Ok(boolean(if rounding {
                            cfg.point_scale_factor != 0.
                        } else {
                            cfg.web_flex_basis
                        }));
                    }
                    let enabled = a[1].as_i32()? != 0;
                    if rounding {
                        cfg.point_scale_factor = if enabled { 1. } else { 0. };
                    } else {
                        cfg.web_flex_basis = enabled;
                    }
                    for &n in s.css.contexts.keys() {
                        s.tree.invalidate(n).map_err(flex_err)?;
                    }
                    Ok(None)
                })
            },
        );
    }
    on(
        vm,
        e,
        NATIVE,
        &["CSSValueIsUndefined"],
        1,
        true,
        |_, _, a| Ok(boolean(f32_arg(&a[0])?.is_nan())),
    );
    on(
        vm,
        e,
        NATIVE,
        &["CSSNodeInsertChild"],
        3,
        true,
        |e, _, a| {
            let (parent, child, index) =
                (node(&a[0])?, node(&a[1])?, a[2].as_i32()? as u32 as usize);
            tree(e, |t| {
                let mut p = Some(parent);
                while let Some(id) = p {
                    if id == child {
                        return Err(flex::Error::HasParent);
                    }
                    p = t.node(id)?.parent;
                }
                t.insert_child(parent, child, index)
            })?;
            Ok(None)
        },
    );
    on(
        vm,
        e,
        NATIVE,
        &["CSSNodeRemoveChild"],
        2,
        true,
        |e, _, a| {
            let (p, c) = (node(&a[0])?, node(&a[1])?);
            tree(e, |t| t.remove_child(p, c))?;
            Ok(None)
        },
    );
    on(vm, e, NATIVE, &["CSSNodeChildCount"], 1, true, |e, _, a| {
        let p = node(&a[0])?;
        Ok(Some(Value::I32(tree(e, |t| t.child_count(p))? as i32)))
    });
    on(vm, e, NATIVE, &["CSSNodeGetChild"], 2, true, |e, _, a| {
        let (p, i) = (node(&a[0])?, a[1].as_i32()? as u32 as usize);
        let child = tree(e, |t| Ok(t.node(p)?.children.get(i).copied()))?;
        Ok(Some(child.map_or(Value::NativeInt(0), node_ptr)))
    });
    on(
        vm,
        e,
        NATIVE,
        &["CSSNodeCalculateLayout"],
        4,
        true,
        |e, vm, a| {
            let d = enum_arg(&a[3], flex::Direction::from_i32, "direction")?;
            calculate(e, vm, node(&a[0])?, f32_arg(&a[1])?, f32_arg(&a[2])?, d)?;
            Ok(None)
        },
    );
    on(vm, e, NATIVE, &["CSSNodeCopyStyle"], 2, true, |e, _, a| {
        let (dst, src) = (node(&a[0])?, node(&a[1])?);
        tree(e, |t| t.copy_style(dst, src))?;
        Ok(None)
    });
    on(vm, e, NATIVE, &["CSSNodeMarkDirty"], 1, true, |e, _, a| {
        let n = node(&a[0])?;
        tree(e, |t| t.mark_dirty(n))?;
        Ok(None)
    });
    on(
        vm,
        e,
        NATIVE,
        &["CSSNodeSetHasNewLayout"],
        2,
        true,
        |e, _, a| {
            let (n, flag) = (node(&a[0])?, a[1].as_i32()? != 0);
            tree(e, |t| Ok(t.node_mut(n)?.has_new_layout = flag))?;
            Ok(None)
        },
    );
    for (name, dirty) in [("CSSNodeIsDirty", true), ("CSSNodeGetHasNewLayout", false)] {
        on(vm, e, NATIVE, &[name], 1, true, move |e, _, a| {
            let n = node(&a[0])?;
            Ok(boolean(tree(e, |t| {
                Ok(if dirty {
                    t.node(n)?.is_dirty
                } else {
                    t.node(n)?.has_new_layout
                })
            })?))
        });
    }
}

fn styles(vm: &mut Runtime, e: &Shared) {
    macro_rules! enumeration {
        ($name:literal, $field:ident, $ty:ident, $last:literal) => {{
            on(
                vm,
                e,
                NATIVE,
                &[concat!("CSSNodeStyleSet", $name)],
                2,
                true,
                |e, _, a| {
                    let n = node(&a[0])?;
                    // Later Yoga adds baseline, space-evenly and wrap-reverse.
                    let value = enum_arg(
                        &a[1],
                        |i| flex::$ty::from_i32(i).filter(|_| i <= $last),
                        $name,
                    )?;
                    tree(e, |t| t.update_style(n, |s| s.$field = value))?;
                    Ok(None)
                },
            );
            on(
                vm,
                e,
                NATIVE,
                &[concat!("CSSNodeStyleGet", $name)],
                1,
                true,
                |e, _, a| {
                    let n = node(&a[0])?;
                    Ok(Some(Value::I32(tree(e, |t| {
                        Ok(t.node(n)?.style.$field as i32)
                    })?)))
                },
            );
        }};
    }
    enumeration!("Direction", direction, Direction, 2);
    enumeration!("FlexDirection", flex_direction, FlexDirection, 3);
    enumeration!("JustifyContent", justify_content, Justify, 4);
    enumeration!("AlignContent", align_content, Align, 4);
    enumeration!("AlignItems", align_items, Align, 4);
    enumeration!("AlignSelf", align_self, Align, 4);
    enumeration!("PositionType", position_type, PositionType, 1);
    enumeration!("FlexWrap", flex_wrap, Wrap, 1);
    enumeration!("Overflow", overflow, Overflow, 2);
    on(
        vm,
        e,
        NATIVE,
        &["CSSNodeStyleSetFlex"],
        2,
        true,
        |e, _, a| {
            let (n, v) = (node(&a[0])?, f32_arg(&a[1])?);
            tree(e, |t| t.update_style(n, |s| s.flex = v))?;
            Ok(None)
        },
    );
    type Write = fn(&mut flex::Style, f32);
    type Read = fn(&Tree, NodeId) -> flex::Result<f32>;
    let scalar: [(&str, Write, Read); 10] = [
        ("FlexGrow", |s, v| s.flex_grow = v, Tree::style_flex_grow),
        (
            "FlexShrink",
            |s, v| s.flex_shrink = v,
            Tree::style_flex_shrink,
        ),
        (
            "AspectRatio",
            |s, v| s.aspect_ratio = v,
            |t, n| Ok(t.node(n)?.style.aspect_ratio),
        ),
        (
            "FlexBasis",
            |s, v| s.flex_basis = flex::Value::point(v),
            |t, n| Ok(t.node(n)?.style.flex_basis.value),
        ),
        (
            "Width",
            |s, v| s.dimensions[0] = flex::Value::point(v),
            |t, n| Ok(t.node(n)?.style.dimensions[0].value),
        ),
        (
            "Height",
            |s, v| s.dimensions[1] = flex::Value::point(v),
            |t, n| Ok(t.node(n)?.style.dimensions[1].value),
        ),
        (
            "MinWidth",
            |s, v| s.min_dimensions[0] = flex::Value::point(v),
            |t, n| Ok(t.node(n)?.style.min_dimensions[0].value),
        ),
        (
            "MinHeight",
            |s, v| s.min_dimensions[1] = flex::Value::point(v),
            |t, n| Ok(t.node(n)?.style.min_dimensions[1].value),
        ),
        (
            "MaxWidth",
            |s, v| s.max_dimensions[0] = flex::Value::point(v),
            |t, n| Ok(t.node(n)?.style.max_dimensions[0].value),
        ),
        (
            "MaxHeight",
            |s, v| s.max_dimensions[1] = flex::Value::point(v),
            |t, n| Ok(t.node(n)?.style.max_dimensions[1].value),
        ),
    ];
    for (name, set, get) in scalar {
        on(
            vm,
            e,
            NATIVE,
            &[&format!("CSSNodeStyleSet{name}")],
            2,
            true,
            move |e, _, a| {
                let (n, v) = (node(&a[0])?, f32_arg(&a[1])?);
                tree(e, |t| t.update_style(n, |s| set(s, v)))?;
                Ok(None)
            },
        );
        on(
            vm,
            e,
            NATIVE,
            &[&format!("CSSNodeStyleGet{name}")],
            1,
            true,
            move |e, _, a| {
                let n = node(&a[0])?;
                Ok(Some(Value::F32(tree(e, |t| get(t, n))?)))
            },
        );
    }
    type Edges = fn(&mut flex::Style) -> &mut [flex::Value; 9];
    let edge_groups: [(&str, Edges); 4] = [
        ("Margin", |s| &mut s.margin),
        ("Padding", |s| &mut s.padding),
        ("Position", |s| &mut s.position),
        ("Border", |s| &mut s.border),
    ];
    for (name, pick) in edge_groups {
        on(
            vm,
            e,
            NATIVE,
            &[&format!("CSSNodeStyleSet{name}")],
            3,
            true,
            move |e, _, a| {
                let (n, side, v) = (node(&a[0])?, edge(&a[1])? as usize, f32_arg(&a[2])?);
                tree(e, |t| {
                    t.update_style(n, |s| pick(s)[side] = flex::Value::point(v))
                })?;
                Ok(None)
            },
        );
        on(
            vm,
            e,
            NATIVE,
            &[&format!("CSSNodeStyleGet{name}")],
            2,
            true,
            move |e, _, a| {
                let (n, side) = (node(&a[0])?, edge(&a[1])? as usize);
                Ok(Some(Value::F32(tree(e, |t| {
                    Ok(pick(&mut t.node_mut(n)?.style)[side].value)
                })?)))
            },
        );
    }
    for (index, name) in ["Left", "Top", "Right", "Bottom", "Width", "Height"]
        .into_iter()
        .enumerate()
    {
        on(
            vm,
            e,
            NATIVE,
            &[&format!("CSSNodeLayoutGet{name}")],
            1,
            true,
            move |e, _, a| {
                let n = node(&a[0])?;
                Ok(Some(Value::F32(tree(e, |t| {
                    let l = &t.node(n)?.layout;
                    Ok(if index < 4 {
                        l.position[index]
                    } else {
                        l.dimensions[index - 4]
                    })
                })?)))
            },
        );
    }
    on(
        vm,
        e,
        NATIVE,
        &["CSSNodeLayoutGetDirection"],
        1,
        true,
        |e, _, a| {
            let n = node(&a[0])?;
            Ok(Some(Value::I32(tree(e, |t| {
                Ok(t.node(n)?.layout.direction as i32)
            })?)))
        },
    );
}
