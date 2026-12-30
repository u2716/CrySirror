// SPDX-License-Identifier: MPL-2.0
//! Compact MSC 0.15 (40E620, dialog 101) suspends the caller until OK/Cancel.
//! Keep edits private across page changes, including each speaker's volume.
use super::*;
use crysirror_core::service::EngineQuery;
use serde_json::Value;
const ROOT: u32 = 1000;
const TAB: u32 = 1010;
const OK: u32 = 1020;
const CANCEL: u32 = 1021;
const FONT: u32 = 1022;
const ACTOR: u32 = 1023;
const FIELD: u32 = 1100;

pub(super) struct Options {
    page: usize,
    previews: [bool; 4],
    swatch: [u8; 4],
    values: BTreeMap<(i32, i32), i32>,
    fonts: Vec<String>,
    actors: Vec<(i32, String, bool)>,
}
fn send(h: &mut dyn HostServices, client: ClientId, commands: Vec<Value>) -> Result<()> {
    h.submit_engine(client, 1, &serde_json::to_vec(&json!({"ui":commands}))?)?;
    Ok(())
}
fn limit(field: i32) -> i32 {
    match field {
        0..=2 | 9 | 11 | 13 | 15 | 17 => 10,
        19 | 22 | 23 => 2,
        20 => 100,
        _ => 1,
    }
}
impl Options {
    fn new(vm: &Vm, mut fonts: Vec<String>) -> Self {
        let current = vm.stage.fonts.first().map_or("default", String::as_str);
        if !fonts.iter().any(|f| f == "default") {
            fonts.push("default".into())
        }
        fonts.sort_by_key(|alias| alias != current);
        let actors = vm
            .strings
            .range((3, 1)..=(3, 64))
            .filter_map(|(&(_, index), s)| {
                let name = s.iter().find(|v| !v.is_empty())?;
                Some((index, name.clone(), s.get(2).is_some_and(|v| !v.is_empty())))
            })
            .collect();
        Self {
            page: 0,
            swatch: vm
                .stage
                .colors
                .get(&vm.preview_color.max(1))
                .copied()
                .unwrap_or([0, 0, 0, 255]),
            previews: std::array::from_fn(|i| {
                vm.strings
                    .get(&(4, i as i32))
                    .is_some_and(|s| s.first().is_some_and(|v| !v.is_empty()))
            }),
            values: vm.settings.clone(),
            fonts,
            actors,
        }
    }
    fn key(&self, field: i32) -> (i32, i32) {
        (
            field,
            if matches!(field, 16 | 17) {
                self.actors.first().map_or(0, |v| v.0)
            } else {
                0
            },
        )
    }
    // Compact dialog 101, control 1056 uses the first RGB triplet from
    // the selected 1.8 palette entry and the uncommitted slider position.
    fn preview_color(&self) -> [u8; 4] {
        let alpha = 100
            - self
                .values
                .get(&(20, 0))
                .copied()
                .unwrap_or_default()
                .clamp(0, 100);
        let mut color = self.swatch;
        for c in &mut color[..3] {
            *c = (i32::from(*c) * alpha / 100) as u8;
        }
        color
    }
    fn swatch_command(&self) -> Value {
        json!({"op":"put","widget":{"id":1305,"parent":ROOT,"rect":[30,524,315,42],"kind":"panel","color":self.preview_color()}})
    }
    fn show(&self, h: &mut dyn HostServices, client: ClientId, focus: Option<u32>) -> Result<()> {
        let mut ui = Vec::new();
        if focus.is_some() {
            ui.push(json!({"op":"remove","id":ROOT}));
        }
        ui.push(json!({"op":"put","widget":{"id":ROOT,"rect":[0,0,800,600],"kind":"panel","z":10000,"modal":true,"color":[28,32,44,255]}}));
        ui.push(json!({"op":"show_panel_window","id":ROOT,"title":"Options"}));
        let mut put = |id: u32, kind: &str, rect: [i32; 4], label: &str, field: Option<i32>| {
            let mut w = json!({"id":id,"parent":ROOT,"kind":kind,"rect":rect,"text":label,"text_size":18,"font":"default"});
            if let Some(f) = field {
                let n = self.values.get(&self.key(f)).copied().unwrap_or(0);
                w["value"] = json!(n.clamp(0, limit(f)) as f64 / limit(f) as f64);
            }
            if id == TAB + self.page as u32 {
                w["color"] = json!([78, 108, 164, 255]);
            }
            ui.push(json!({"op":"put","widget":w}));
        };
        for (i, name) in ["Text", "Audio", "System"].iter().enumerate() {
            put(
                TAB + i as u32,
                "button",
                [30 + 250 * i as i32, 22, 230, 44],
                name,
                None,
            );
        }
        let rows: &[(i32, &str)] = match self.page {
            0 => &[
                (0, "Text delay"),
                (1, "Auto text delay"),
                (2, "Auto page delay"),
                (4, "Skip read text only"),
                (5, "Keep skipping after choices"),
                (6, "Hold left button to skip"),
                (7, "Color read text"),
            ],
            1 => &[
                (8, "Master"),
                (10, "Voice"),
                (12, "Effects"),
                (14, "Music"),
                (16, "Speaker"),
            ],
            _ => &[
                (18, "Full screen"),
                (19, "Effects  Normal / Fast / Off"),
                (20, "Window transparency"),
                (21, "Run in background"),
                (22, "Right   Menu / Hide / Skip"),
                (23, "Middle   Menu / Hide / Skip"),
                (24, "Single message history"),
                (25, "Cut voice on click"),
            ],
        };
        for (i, &(field, name)) in rows.iter().enumerate() {
            if field == 16 && self.actors.is_empty() {
                continue;
            }
            let y = 86 + if self.page == 1 { 65 } else { 52 } * i as i32;
            let toggle = limit(field) == 1;
            let id = FIELD + field as u32;
            put(
                id,
                if toggle { "toggle" } else { "label" },
                [30, y, 315, 42],
                name,
                toggle.then_some(field),
            );
            if !toggle || self.page == 1 {
                let slider = field + i32::from(toggle);
                put(
                    FIELD + 100 + slider as u32,
                    "slider",
                    [355, y, if self.page == 1 { 285 } else { 405 }, 42],
                    "",
                    Some(slider),
                );
            }
            if self.page == 1
                && (self.previews.get(i).copied().unwrap_or(false)
                    || (i == 4 && self.actors.first().is_some_and(|actor| actor.2)))
            {
                put(1300 + i as u32, "button", [655, y, 105, 42], "Test", None);
            }
        }
        if self.page == 0 {
            put(
                FONT,
                "button",
                [30, 460, 730, 44],
                &format!("Font    {}", self.fonts[0]),
                None,
            );
        } else if self.page == 1
            && let Some((_, name, _)) = self.actors.first()
        {
            put(ACTOR, "button", [30, 421, 730, 44], name, None);
        }
        put(OK, "button", [405, 524, 170, 48], "OK", None);
        put(CANCEL, "button", [590, 524, 170, 48], "Cancel", None);
        if self.page == 2 {
            ui.push(self.swatch_command());
        }
        ui.push(json!({"op":"focus","id":focus.unwrap_or(TAB)}));
        send(h, client, ui)
    }
    fn preview(&self, row: i32) -> (u8, Args) {
        let level = |id| {
            if self.values.get(&self.key(id)) == Some(&0) {
                -1
            } else {
                self.values
                    .get(&self.key(id + 1))
                    .copied()
                    .unwrap_or(10)
                    .clamp(0, 10)
            }
        };
        let master = level(8);
        if row == 4 {
            (
                12,
                [self.key(16).1, master, level(10), level(16), 0, 0, 0, 0],
            )
        } else {
            (
                11,
                [
                    row,
                    master,
                    if row == 0 { 10 } else { level(8 + 2 * row) },
                    0,
                    0,
                    0,
                    0,
                    0,
                ],
            )
        }
    }
    fn change(&mut self, id: u32, value: f64) {
        let field = match id {
            1104..=1107 | 1108 | 1110 | 1112 | 1114 | 1116 | 1118 | 1121 | 1124 | 1125 => {
                id - FIELD
            }
            1200..=1202 | 1209 | 1211 | 1213 | 1215 | 1217 | 1219 | 1220 | 1222 | 1223 => {
                id - FIELD - 100
            }
            _ => return,
        } as i32;
        let key = self.key(field);
        if matches!(field, 16 | 17) && key.1 == 0 {
            return;
        }
        self.values.insert(
            key,
            (value.clamp(0., 1.) * f64::from(limit(field))).round() as i32,
        );
    }
}
impl Vm {
    pub(super) fn refresh_options(&mut self) {
        self.stage.transparency = self
            .settings
            .get(&(20, 0))
            .copied()
            .unwrap_or(0)
            .clamp(0, 100);
    }
    pub(super) fn open_options(
        &mut self,
        h: &mut dyn HostServices,
        client: ClientId,
    ) -> Result<()> {
        let form = Options::new(self, h.font_library(client)?.aliases()?);
        form.show(h, client, None)?;
        self.options = Some(form);
        self.wait = Wait::Panel;
        Ok(())
    }
    pub(super) fn poll_options(
        &mut self,
        h: &mut dyn HostServices,
        client: ClientId,
        config: &Config,
        audio: &mut PreparedAudioChannels,
    ) -> Result<bool> {
        let events: Vec<Value> =
            serde_json::from_slice(&h.query_engine(client, EngineQuery::UiSubtreeEvents(ROOT))?)?;
        let form = self.options.as_mut().context("missing compact dialog")?;
        let previous_swatch = form.preview_color();
        let mut focus = None;
        let mut apply = None;
        let mut preview = None;
        for e in events {
            let Some(id) = e["widget"]["id"].as_u64().map(|id| id as u32) else {
                continue;
            };
            match (e["kind"].as_str(), id) {
                (Some("change"), _) => {
                    if let Some(v) = e["value"].as_f64() {
                        form.change(id, v)
                    }
                }
                (Some("activate"), TAB..=1012) => {
                    form.page = (id - TAB) as usize;
                    focus = Some(id);
                }
                (Some("activate"), ACTOR) if !form.actors.is_empty() => {
                    form.actors.rotate_left(1);
                    focus = Some(id);
                }
                (Some("activate"), 1300..=1304) if form.page == 1 => {
                    preview = Some(form.preview((id - 1300) as i32));
                }
                (Some("activate"), FONT) => {
                    form.fonts.rotate_left(1);
                    focus = Some(id);
                }
                (Some("cancel"), ROOT) | (Some("activate"), OK | CANCEL) => {
                    apply = Some(id == OK);
                    break;
                }
                _ => {}
            }
        }
        let Some(keep) = apply else {
            if focus.is_some() {
                form.show(h, client, focus)?;
            } else if form.page == 2 && previous_swatch != form.preview_color() {
                // Keep capture on the slider while the mouse is down.
                send(h, client, vec![form.swatch_command()])?;
            }
            if let Some((n, args)) = preview {
                let key = if n == 12 { (3, args[0]) } else { (4, args[0]) };
                if self
                    .strings
                    .get(&key)
                    .and_then(|v| v.get(if n == 12 { 2 } else { 0 }))
                    .is_some_and(|s| !s.is_empty())
                {
                    self.sound(n, args, String::new(), config, audio, h)?;
                }
            }
            return Ok(false);
        };
        let mut close = vec![json!({"op":"remove","id":ROOT})];
        if keep && form.values.get(&(18, 0)) != self.settings.get(&(18, 0)) {
            close.push(json!({"op":"set_fullscreen","enabled":form.values[&(18,0)]!=0}));
        }
        if self.audio_paths.contains_key(&10) {
            self.sound(13, [0; 8], String::new(), config, audio, h)?;
        }
        send(h, client, close)?;
        if matches!(self.wait, Wait::Panel) {
            self.wait = Wait::Run;
        }
        let form = self.options.take().unwrap();
        if keep {
            self.settings = form.values;
            self.stage.fonts = form.fonts;
            self.remember_font();
            self.save.dirty = true;
        }
        Ok(keep)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn system_swatch_uses_selected_palette_and_pending_transparency() {
        let mut v = Vm::default();
        v.stage.colors.insert(7, [200, 100, 80, 255]);
        v.preview_color = 7;
        let mut form = Options::new(&v, vec![]);
        assert_eq!(form.preview_color(), [200, 100, 80, 255]);
        form.change(1220, 0.25);
        assert_eq!(form.preview_color(), [150, 75, 60, 255]);
        assert!(v.settings.is_empty());
    }
    #[test]
    fn drafts_keep_each_speaker_and_do_not_mutate_the_vm() {
        let mut vm = Vm::default();
        vm.save.compact = true;
        vm.system_in(vec![0; 266980]);
        for i in [1, 64] {
            vm.strings.insert(
                (3, i),
                vec![format!("actor{i}"), String::new(), "sample.ogg".into()],
            );
        }
        let mut draft = Options::new(&vm, vec![]);
        draft.change(1217, 0.2);
        draft.actors.rotate_left(1);
        draft.change(1217, 0.7);
        draft.change(1211, 0.6);
        draft.change(1209, 0.8);
        assert_eq!(draft.preview(4), (12, [64, 8, 6, 7, 0, 0, 0, 0]));
        draft.change(1116, 0.);
        assert_eq!(draft.preview(4).1[3], -1);
        assert_eq!(draft.values[&(17, 1)], 2);
        assert_eq!(vm.settings[&(17, 64)], 10);
        assert_eq!(vm.settings[&(16, 64)], 1);
    }
    #[test]
    fn compact_mouse_mapping_and_voice_cut_follow_settings() -> Result<()> {
        let mut vm = Vm::default();
        vm.state = 2;
        vm.wait = Wait::Message;
        vm.save.compact = true;
        vm.settings.insert((22, 0), 1);
        vm.settings.insert((23, 0), 2);
        vm.settings.insert((25, 0), 1);
        let key = |b| InputFrame {
            buttons_pressed: b,
            ..Default::default()
        };
        vm.input(key(buttons::MOUSE_RIGHT))?;
        assert!(vm.hidden && vm.stage.hide_text);
        vm.input(key(buttons::MOUSE_RIGHT))?;
        assert!(!vm.hidden && !vm.stage.hide_text);
        vm.input(key(buttons::MOUSE_MIDDLE))?;
        assert!(vm.skip);
        vm.input(key(buttons::MOUSE_MIDDLE))?;
        assert!(!vm.skip);
        vm.input(key(buttons::ENTER))?;
        assert!(vm.cut_voice && matches!(vm.wait, Wait::Run));
        Ok(())
    }
}
