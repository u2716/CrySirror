// SPDX-License-Identifier: MPL-2.0
//! IMGUI global state: GUI colours, enabled/changed/depth, control ids,
//! hot and keyboard control, the clip stack, the copy buffer and immediate
//! button/toggle hit tests from the frame's pointer state.
use super::{Engine, R, Shared, host, on};
use crate::native::bind::extras::{get_field, put_fields};
use crate::native::math::{bool_arg, boolean};
use crysirror_dotnet::clr::{Runtime, Value};
use glam::Vec2;

pub(crate) struct Gui {
    pub color: [f32; 4],
    pub background: [f32; 4],
    pub content: [f32; 4],
    pub enabled: bool,
    pub changed: bool,
    pub depth: i32,
    script_id: i32,
    pub hot: i32,
    pub keyboard: i32,
    pub(super) containers56: containers56::Containers,
    pub clips: Vec<[f32; 4]>,
    layers: window_order::Layers,
    pub(super) modal_window: Option<window_order::Key>,
    pub(super) current_window: Option<(i32, glam::Mat4)>,
    drag: Option<window_drag::Drag>,
    mouse_used: bool,
    pub(super) windows: std::collections::HashMap<window_order::Key, [f32; 4]>,
    pub(super) moved_windows: std::collections::HashMap<window_order::Key, [f32; 4]>,
    // Object, input and clipping matrices are independent of GUI.matrix.
    pub(super) transforms: Vec<ClipTransform>,
    /// Visible area when it differs from the clip offset (2.x and 3.x).
    pub(super) scissor: Option<[f32; 4]>,
    pub(super) legacy: super::legacy::State,
    controls: controls::Controls,
    tooltips: tooltips::Tooltips,
    pub(super) screen_point_offset: Vec2,
    pub(super) manual_srgb: bool,
    pub copy_buffer: String,
    pub frame: i32,
    /// `GUI.matrix` (GUIClip user matrix).
    pub matrix: glam::Mat4,
    pub absolute_pointer: Vec2,
    /// Inside an OnGUI pass, and whether that pass is a Repaint.
    pub in_gui: bool,
    pub repaint: bool,
    /// `GUI.blendMaterial`/`blitMaterial` was read for the next draw.
    pub gui_material: bool,
    /// Draws of the running Repaint pass, then of the last finished one.
    pub draws: Vec<super::draw::Draw>,
    pub presented: Vec<super::draw::Draw>,
    /// `GUI.depth` of each OnGUI script after its last pass.
    pub depths: std::collections::HashMap<i32, i32>,
}

#[derive(Clone, Copy)]
pub(super) struct ClipTransform {
    pub depth: usize,
    pub clip: glam::Mat4,
    pub object: glam::Mat4,
    pub rect: [f32; 4],
    pub offset: Vec2,
    input: glam::Mat4,
    render_offset: Vec2,
    physical: [f32; 4],
    kind: gui_clip::Kind,
}
impl Gui {
    pub(super) fn begin_pass(&mut self) {
        self.begin_script(0);
        self.containers56.begin_pass();
    }

    pub(super) fn begin_script(&mut self, id: i32) {
        self.script_id = id;
        self.controls.begin_script();
        self.layers.begin_script();
    }

    pub(super) fn pop_clip(&mut self) {
        self.clips.pop();
        self.transforms.retain(|t| t.depth <= self.clips.len());
    }
    pub(super) fn object_matrix(&self) -> glam::Mat4 {
        let offset = self
            .clips
            .last()
            .map_or(Vec2::ZERO, |c| Vec2::new(c[0], c[1]));
        let (m, d) = self.transforms.last().map_or((self.matrix, offset), |t| {
            (t.object * self.matrix, offset - t.offset - t.render_offset)
        });
        m * glam::Mat4::from_translation(d.extend(0.0))
    }
}

impl Default for Gui {
    fn default() -> Self {
        Self {
            color: [1.0; 4],
            background: [1.0; 4],
            content: [1.0; 4],
            enabled: true,
            changed: false,
            depth: 0,
            script_id: 0,
            hot: 0,
            keyboard: 0,
            containers56: Default::default(),
            clips: Vec::new(),
            layers: Default::default(),
            modal_window: None,
            current_window: None,
            drag: None,
            mouse_used: false,
            windows: Default::default(),
            moved_windows: Default::default(),
            transforms: Vec::new(),
            scissor: None,
            legacy: Default::default(),
            controls: Default::default(),
            tooltips: Default::default(),
            screen_point_offset: Vec2::ZERO,
            manual_srgb: false,
            copy_buffer: String::new(),
            frame: 0,
            matrix: glam::Mat4::IDENTITY,
            absolute_pointer: Vec2::ZERO,
            in_gui: false,
            repaint: false,
            gui_material: false,
            draws: Vec::new(),
            presented: Vec::new(),
            depths: Default::default(),
        }
    }
}

pub(crate) fn gui(e: &Engine) -> R<std::sync::MutexGuard<'_, Gui>> {
    // An engine may also receive GUI calls outside a bracketed OnGUI pass.
    let frame = e.clock()?.frame;
    let mut g = e.gui.try_lock().map_err(|_| host("IMGUI state lock"))?;
    if g.frame != frame {
        let consecutive = frame == g.frame.wrapping_add(1);
        g.tooltips.advance(consecutive);
        g.begin_pass();
        g.modal_window = None;
        g.mouse_used = false;
        g.frame = frame;
    }
    Ok(g)
}

/// Run outside a pass, including frames without any OnGUI receivers. A
/// disabled script still owns its controls. Only destruction retires them.
pub(super) fn retire_scripts(e: &Engine) -> R<()> {
    // Snapshot only IMGUI owners. Never hold the world while acquiring GUI
    // state or dropping managed roots. IDs here are object generations.
    let mut retired = {
        let g = gui(e)?;
        g.depths.keys().copied()
            .chain(g.windows.keys().map(|key| key.0))
            .chain(g.moved_windows.keys().map(|key| key.0))
            .chain(g.containers56.script_ids())
            .chain(g.legacy.script_ids())
            .filter(|&id| id != 0)
            .collect::<std::collections::HashSet<_>>()
    };
    if retired.is_empty() {
        return Ok(());
    }
    {
        let world = e.world()?;
        retired.retain(|id| !world.objects.contains_key(id));
    }
    if retired.is_empty() {
        return Ok(());
    }
    let live = |id| !retired.contains(&id);
    let mut g = gui(e)?;
    g.retain_script_controls(live, |_| true);
    g.legacy.retain_lists(live);
    g.depths.retain(|&id, _| live(id));
    g.retain_windows(|key| live(key.0));
    Ok(())
}

/// The current event already carries the pointer in the input matrix's
/// local space. The host snapshot is only needed before a native event exists.
pub(super) fn pointer_in(e: &Engine, rect: [f32; 4]) -> R<bool> {
    if let Some(mouse) = super::event::current_pointer(e)? {
        let [x, y, w, h] = rect;
        return Ok(mouse.x >= x && mouse.y >= y && mouse.x < x + w && mouse.y < y + h
            && gui_clip::enabled(e)?);
    }
    let h = crate::native::bind::core::screen_size(e).y;
    let mouse = e.input()?.mouse;
    Ok(super::draw::hit(&*gui(e)?, h, mouse, rect))
}

pub(super) fn begin_container56(e: &Engine, owner: i32) -> R<()> {
    let mut g = gui(e)?;
    g.containers56.begin(owner)?;
    g.color = [1.; 4];
    g.background = [1.; 4];
    g.content = [1.; 4];
    g.changed = false;
    g.enabled = true;
    g.depth = 1;
    Ok(())
}


/// GUI.DoControl consumes the down, captured drag, and release separately.
/// Layout and Repaint cannot repeat the frame's pointer transitions.
fn click(e: &Engine, id: i32, rect: [f32; 4]) -> R<bool> {
    use super::event;
    if event::current_pointer(e)?.is_none() {
        return Ok(false);
    }
    let kind = event::current_type(e)?;
    let inside = matches!(kind, 0 | 1) && pointer_in(e, rect)?;
    let mut g = gui(e)?;
    if !g.enabled || !g.accepts_event(kind) {
        return Ok(false);
    }
    let changed = match kind {
        0 if inside && g.hot == 0 => {
            g.hot = id;
            false
        }
        3 if g.hot == id => false,
        1 if g.hot == id => {
            g.hot = 0;
            inside
        }
        4 if g.keyboard == id && event::activates_control(e)? => true,
        _ => return Ok(false),
    };
    g.changed |= changed;
    drop(g);
    event::use_current(e)?;
    Ok(changed)
}

pub(super) fn install(vm: &mut Runtime, e: &Shared) {
    focus55::install(vm, e);
    const G: &str = "UnityEngine.GUI";
    for (names, which, set) in [
        (&["get_color_Injected", "INTERNAL_get_color"][..], 0usize, false),
        (&["get_backgroundColor_Injected", "INTERNAL_get_backgroundColor"][..], 1, false),
        (&["get_contentColor_Injected", "INTERNAL_get_contentColor"][..], 2, false),
        (&["set_color_Injected", "INTERNAL_set_color"][..], 0, true),
        (&["set_backgroundColor_Injected", "INTERNAL_set_backgroundColor"][..], 1, true),
        (&["set_contentColor_Injected", "INTERNAL_set_contentColor"][..], 2, true),
    ] {
        on(vm, e, G, names, 1, true, move |e, vm, a| {
            if set {
                let c = e.layouts.read(vm, "UnityEngine.Color", &a[0])?;
                let c = [c[0], c[1], c[2], c[3]];
                let mut g = gui(e)?;
                match which { 0 => g.color = c, 1 => g.background = c, _ => g.content = c }
            } else {
                let c = { let g = gui(e)?; [g.color, g.background, g.content][which] };
                e.layouts.put_color(vm, &a[0], c)?;
            }
            Ok(None)
        });
    }
    on(vm, e, G, &["get_enabled"], 0, true, |e, _, _| Ok(boolean(gui(e)?.enabled)));
    on(vm, e, G, &["set_enabled"], 1, true, |e, _, a| { gui(e)?.enabled = bool_arg(&a[0])?; Ok(None) });
    on(vm, e, G, &["get_changed"], 0, true, |e, _, _| Ok(boolean(gui(e)?.changed)));
    on(vm, e, G, &["set_changed"], 1, true, |e, _, a| { gui(e)?.changed = bool_arg(&a[0])?; Ok(None) });
    on(vm, e, G, &["set_depth"], 1, true, |e, _, a| { gui(e)?.depth = a[0].as_i32()?; Ok(None) });
    on(vm, e, G, &["get_usePageScrollbars"], 0, true, |_, _, _| Ok(boolean(true)));
    on(vm, e, G, &["get_depth"], 0, true, |e, _, _| Ok(Some(Value::I32(gui(e)?.depth))));
    // No material objects exist for the GUI shaders; reading one marks the
    // next DrawTexture as a GUI draw (unit colour), unlike Graphics.DrawTexture.
    for name in ["get_blendMaterial", "get_blitMaterial", "get_roundedRectMaterial", "get_roundedRectWithColorPerBorderMaterial"] {
        on(vm, e, G, &[name], 0, true, |e, _, _| {
            gui(e)?.gui_material = true;
            Ok(Some(Value::Null))
        });
    }
    on(vm, e, G, &["InternalRepaintEditorWindow"], 0, true, |_, _, _| Ok(None));
    for owner in [G, "UnityEngine.GUIUtility"] {
        on(vm, e, owner, &["GrabMouseControl"], 1, true, |e, _, a| { gui(e)?.hot = a[0].as_i32()?; Ok(None) });
        on(vm, e, owner, &["HasMouseControl"], 1, true, |e, _, a| Ok(boolean(gui(e)?.hot == a[0].as_i32()?)));
        on(vm, e, owner, &["ReleaseMouseControl"], 0, true, |e, _, _| { gui(e)?.hot = 0; Ok(None) });
    }
    window_order::install(vm, e);
    window_drag::install(vm, e);
    // Native controls: hit-test, then draw with the control's state in Repaint.
    on(vm, e, G, &["DoButton_Injected", "INTERNAL_CALL_DoButton"], 3, true, |e, vm, a| {
        let r = e.layouts.rect(vm, &a[0])?;
        let id = controls::allocate(e, 0, false)?;
        let clicked = click(e, id, r)?;
        let (hover, active, focus) = super::draw::control_flags(e, r, id)?;
        let style = a[2].as_native_int()?;
        super::draw::draw_style(e, vm, style, &a[1], super::draw::StyleDraw { rect: r, hover, active, on: false, focus })?;
        Ok(boolean(clicked))
    });
    on(vm, e, G, &["DoLabel_Injected", "INTERNAL_CALL_DoLabel"], 3, true, |e, vm, a| {
        let r = e.layouts.rect(vm, &a[0])?;
        let style = a[2].as_native_int()?;
        super::draw::draw_style(e, vm, style, &a[1], super::draw::StyleDraw { rect: r, hover: false, active: false, on: false, focus: false })?;
        Ok(None)
    });
    on(vm, e, G, &["DoToggle_Injected", "INTERNAL_CALL_DoToggle"], 5, true, |e, vm, a| {
        let r = e.layouts.rect(vm, &a[0])?;
        let id = a[1].as_i32()?;
        let value = bool_arg(&a[2])?;
        let next = if click(e, id, r)? { !value } else { value };
        let (hover, active, focus) = super::draw::control_flags(e, r, id)?;
        let style = a[4].as_native_int()?;
        super::draw::draw_style(e, vm, style, &a[3], super::draw::StyleDraw { rect: r, hover, active, on: value, focus })?;
        Ok(boolean(next))
    });
    gui_clip::install(vm, e);
    on(vm, e, "UnityEngine.GUISettings", &["Internal_GetCursorFlashSpeed"], 0, true, |_, _, _| Ok(Some(Value::F32(2.0))));

    const U: &str = "UnityEngine.GUIUtility";
    if e.build_target == Some(19)
        && crate::player_objects::original_windows_mono56(vm, &e.unity_version)
    {
        on(vm, e, U, &["Internal_BeginContainer"], 1, true, |e, _, a| {
            begin_container56(e, a[0].as_i32()?)?;
            Ok(None)
        });
        on(vm, e, U, &["Internal_EndContainer"], 0, true, |e, _, _| {
            gui(e)?.containers56.end()?;
            Ok(None)
        });
    } else {
        on(vm, e, U, &["Internal_EndContainer"], 0, true, |_, _, _| Ok(None));
    }
    controls::install(vm, e);
    on(vm, e, U, &["Internal_GetHotControl"], 0, true, |e, _, _| Ok(Some(Value::I32(gui(e)?.hot))));
    on(vm, e, U, &["Internal_SetHotControl"], 1, true, |e, _, a| { gui(e)?.hot = a[0].as_i32()?; Ok(None) });
    on(vm, e, U, &["Internal_GetKeyboardControl"], 0, true, |e, _, _| Ok(Some(Value::I32(gui(e)?.keyboard))));
    on(vm, e, U, &["Internal_SetKeyboardControl"], 1, true, |e, _, a| { gui(e)?.keyboard = a[0].as_i32()?; Ok(None) });
    // One while an OnGUI pass runs (GUI functions check it).
    on(vm, e, U, &["Internal_GetGUIDepth", "get_guiDepth"], 0, true, |e, _, _| {
        let gui = gui(e)?;
        Ok(Some(Value::I32(i32::from(gui.in_gui) + gui.containers56.depth())))
    });
    on(vm, e, U, &["get_pixelsPerPoint"], 0, true, |_, _, _| Ok(Some(Value::F32(1.0))));
    on(vm, e, U, &["GetMouseUsed", "get_mouseUsed"], 0, true, |e, _, _| Ok(boolean(gui(e)?.mouse_used)));
    on(vm, e, U, &["SetMouseUsed", "set_mouseUsed"], 1, true, |e, _, a| {
        gui(e)?.mouse_used = bool_arg(&a[0])?;
        Ok(None)
    });
    on(vm, e, U, &["get_systemCopyBuffer"], 0, true, |e, vm, _| {
        let t = gui(e)?.copy_buffer.clone();
        e.string(vm, &t)
    });
    on(vm, e, U, &["set_systemCopyBuffer"], 1, true, |e, vm, a| {
        let t = if a[0].is_null() { String::new() } else { crate::native::text(vm, &a[0])? };
        gui(e)?.copy_buffer = t;
        Ok(None)
    });
    device::install(vm, e);
    tooltips::install(vm, e);
    let _ = (get_field, put_fields);
}

mod containers56;
mod controls;
mod device;
mod focus55;
pub(super) mod gui_clip;
mod tooltips;
mod window_drag;
mod window_order;
