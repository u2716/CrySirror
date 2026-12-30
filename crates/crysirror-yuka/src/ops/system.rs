// SPDX-License-Identifier: MPL-2.0
//! Time, pointer, files, saves, dialogs and the window.
use super::{Answer, Args, flag};
use crate::{
    keys as key,
    entry::{self, PopupKind, TextBox, Then},
    game, save,
    script::{Slot, Value},
    vm::{Flow, Player},
    wait::Wait,
};
use anyhow::{Context, Result};
use crysirror_core::{
    path::{Mount, VfsPath},
    service::{DesktopRequest, HostServices},
};
use serde_json::json;

const NONE: Answer = Ok(Some(Flow::NONE));

impl Player {
    pub(super) fn system(&mut self, h: &mut dyn HostServices, op: &str, a: Args) -> Answer {
        let now = h.now_ms();
        let count = a.len();
        let text = |text: String| Flow::Done(Some(Value::Text(text)));
        Ok(Some(match op {
            "RGB" => Flow::number(if count >= 3 {
                a.n(0) & 255 | (a.n(1) & 255) << 8 | (a.n(2) & 255) << 16
            } else {
                let c = a.n(0);
                c >> 16 & 255 | c & 0xff00 | (c & 255) << 16
            }),
            "TimerStart" => {
                if let Some(timer) = self.timers.get_mut(a.n(0) as usize) {
                    *timer = Some(now);
                }
                Flow::NONE
            }
            "TimerWait" => match self.timers.get(a.n(0) as usize) {
                Some(_) => Flow::Wait(Wait::Timer(a.n(0) as usize, a.n(1).max(0) as u64)),
                None => Flow::NONE,
            },
            "TimerGet" => {
                let since = self.timers.get(a.n(0) as usize).copied().flatten();
                Flow::number(since.map_or(0, |since| (now - since.min(now)) as i32))
            }
            "sin" | "cos" | "tan" => {
                let angle = f64::from(a.n(0)) * 3.141592 / 180.0;
                let value = match op {
                    "sin" => angle.sin(),
                    "cos" => angle.cos(),
                    _ => angle.tan(),
                };
                Flow::number((value * 1000.0 + 0.4) as i32)
            }
            "Wait" => match a.n(0) {
                ms @ 1.. => Flow::Wait(Wait::Until(now + ms as u64)),
                _ => Flow::NONE,
            },
            "StringLength" => {
                let value = a.s(0);
                Flow::number(encoding_rs::SHIFT_JIS.encode(&value).0.len() as i32)
            }
            "NumberToString" => text(a.s(0)),
            "FlagReset" => {
                self.shared
                    .retain(|slot, _| !matches!(slot, Slot::Named(name, ..) if name == "Flag"));
                self.history = Default::default();
                Flow::NONE
            }
            "WindowNameSet" => {
                self.window_name = a.s(0);
                entry::set_title(h, self.client, &self.window_name)?;
                Flow::NONE
            }
            "Index" => {
                self.index = a.s(0);
                Flow::NONE
            }
            "Year" | "Month" | "Day" | "Hour" | "Minute" | "Second" | "Millisecond" | "Week" => {
                let time = self.civil(now);
                Flow::number(time.map_or(0, |time| match op {
                    "Year" => time.year,
                    "Month" => i32::from(time.month),
                    "Day" => i32::from(time.day),
                    "Hour" => i32::from(time.hour),
                    "Minute" => i32::from(time.minute),
                    "Second" => i32::from(time.second),
                    "Millisecond" => i32::from(time.millisecond),
                    _ => time.weekday().map_or(0, i32::from),
                }))
            }
            "PlayTime" => Flow::number((self.play_ms / 1000) as i32),
            "PlayTimeReset" => {
                self.play_ms = 0;
                Flow::NONE
            }
            "MouseXPointGet" => Flow::number(self.input.at[0]),
            "MouseYPointGet" => Flow::number(self.input.at[1]),
            "MousePointSet" => {
                if let Err(error) = h.warp_pointer(self.client, a.n(0), a.n(1)) {
                    log::warn!("Yuka: pointer: {error}");
                }
                Flow::NONE
            }
            "MouseKeyGet" => {
                let mask = match a.some(0) {
                    None => key::MOUSE_LEFT | key::MOUSE_RIGHT | key::MOUSE_MIDDLE,
                    Some(1) => key::MOUSE_LEFT,
                    Some(2) => key::MOUSE_RIGHT,
                    Some(3) => key::MOUSE_MIDDLE,
                    Some(_) => 0,
                };
                Flow::number(self.input.down & mask != 0)
            }
            "SavePopMenu" | "LoadPopMenu" | "FontPopMenu" => {
                let kind = match op {
                    "SavePopMenu" => PopupKind::Save,
                    "LoadPopMenu" => PopupKind::Load,
                    _ => PopupKind::Font,
                };
                let allowed = match kind {
                    PopupKind::Save => self.settings.save_enabled,
                    PopupKind::Load => self.settings.load_enabled,
                    PopupKind::Font => true,
                };
                if !allowed {
                    return NONE;
                }
                let at = (count >= 2).then(|| [a.n(0), a.n(1)]);
                Flow::Wait(entry::popup(self, h, kind, at)?)
            }
            "SaveDataCheck" => Flow::number(self.slots.heads.contains_key(&a.n(0))),
            "SaveDataDelete" => save::delete(self, h, a.n(0))?,
            "SaveDataSave" => save::save(self, h, a.n(0), a.s(1))?,
            "SaveDataLoad" => Flow::Wait(save::begin_load(self, a.n(0))?),
            "SaveDataCopy" => save::rewrite(self, h, a.n(0), a.n(1), |_| {})?,
            "SaveDataThumbnailChange" => {
                save::change_picture(self, h, a.n(0), a.some(1).filter(|id| *id >= 0))?
            }
            "SaveDataCommentChange" => {
                let comment = a.s(1);
                save::rewrite(self, h, a.n(0), a.n(0), |head| head.comment = comment)?
            }
            "SaveDataCommentGet" => {
                let head = self.slots.heads.get(&a.n(0));
                text(head.map_or(String::new(), |head| head.comment.clone()))
            }
            "GraphicCreateSaveData" => {
                Flow::number(save::show_slot(self, h, [a.n(0), a.n(1), a.n(2), a.n(3)])?)
            }
            "SystemDataWrite" => save::write_system(self, h, true, false)?,
            "AlreadyDataWrite" => save::write_system(self, h, false, true)?,
            "Confirmation" => {
                let (title, message) = if count >= 2 {
                    (a.s(0), a.s(1))
                } else {
                    ("確認".to_owned(), a.s(0))
                };
                let kind = a.some(2).unwrap_or(1);
                Flow::Wait(entry::ask(self, h, &title, &message, kind, Then::Answer)?)
            }
            "InputDialog" => {
                let title = if count >= 2 {
                    a.s(1)
                } else {
                    "文字を入力してください".to_owned()
                };
                let limit = a.some(2).unwrap_or(26);
                Flow::Wait(entry::input_box(self, &title, &a.s(0), limit))
            }
            "InputDialogGetText" => text(self.typed.clone()),
            "StrIn" => {
                let layer = self.stage.layer(a.some(0).unwrap_or(self.text_window));
                text(layer.map_or(String::new(), |layer| layer.text()))
            }
            "TextBoxSet" => {
                self.close_text_box(h)?;
                let height = self.settings.font(a.n(4)).height;
                self.text_box = Some(TextBox::new(a.rect(0), height, "", 0));
                Flow::NONE
            }
            "TextBoxDelete" => {
                self.close_text_box(h)?;
                Flow::NONE
            }
            "TextBoxStringGet" => {
                let field = self.text_box.as_ref();
                text(field.map_or(String::new(), |field| field.text.clone()))
            }
            "TextBoxStringSet" => {
                if let Some(field) = &mut self.text_box {
                    field.text = a.s(0);
                }
                Flow::NONE
            }
            "FullScreenMode" | "FullScreenModeSet" => {
                if let Some(on) = a.some(0) {
                    let op = json!([{"op": "set_fullscreen", "enabled": on != 0}]);
                    entry::ui(h, self.client, op)?;
                }
                Flow::NONE
            }
            "FullScreenModeGet" => {
                Flow::number(h.window_fullscreen(self.client)?.unwrap_or(self.fullscreen))
            }
            "CursorShow" | "CursorHide" => {
                self.cursor_wanted = op == "CursorShow";
                Flow::NONE
            }
            "CursorLoad" => self.cursor(h, a)?,
            // The original keeps its state window for developers.
            "NowScriptStateGet" => text(String::new()),
            "DebugModeCheck" | "ExclusiveCheck" => Flow::number(0),
            "FileExtract" | "FileExtractDialog" => self.extract(h, a)?,
            "FileExistCheck" | "FileExistCheckFromYKC" => {
                let name = a.s(0);
                if let Some(flow) = self.need([name.as_str()])? {
                    return Ok(Some(flow));
                }
                Flow::number(self.found(&name).is_some())
            }
            "WindowIconChange" => self.window_icon(a.n(0))?,
            // The window always follows its monitor.
            "WindowAutoRegionMode" => Flow::NONE,
            "WindowSizeXGet" => Flow::number(self.window[0] as i32),
            "WindowSizeYGet" => Flow::number(self.window[1] as i32),
            "WindowSizeSet" => {
                if count >= 2 {
                    self.window = [a.n(0), a.n(1)].map(|n| n.clamp(1, 16384) as u32);
                    let op = json!([{"op": "set_window_size", "size": self.window}]);
                    entry::ui(h, self.client, op)?;
                    self.messages.push(5);
                }
                Flow::NONE
            }
            "WindowSizeVariableSet" => flag(&mut self.resizable, a),
            "Execute" => {
                let target = a.s(0);
                let opened = if target.contains("://") {
                    let request = DesktopRequest::OpenUrl {
                        url: target.clone(),
                    };
                    h.begin_desktop_request(self.client, request).map(|_| ())
                } else {
                    let name = target.replace('\\', "/");
                    VfsPath::new(Mount::Asset, &name)
                        .and_then(|path| h.open_document(self.client, &path))
                };
                if let Err(error) = &opened {
                    log::warn!("Yuka: {target}: {error}");
                }
                Flow::number(opened.is_ok())
            }
            "GamePart_PlayMusic" => {
                if count == 0 {
                    return Ok(Some(Flow::number(0)));
                }
                Flow::Wait(game::begin(self, a.0)?)
            }
            _ => return Ok(None),
        }))
    }

    pub fn close_text_box(&mut self, h: &mut dyn HostServices) -> Result<()> {
        if let Some(mut field) = self.text_box.take() {
            field.close(h, self.client)?;
        }
        Ok(())
    }

    /// `(0 the normal or 1 the busy pointer[, file])`; only the first shows.
    fn cursor(&mut self, h: &mut dyn HostServices, a: Args) -> Result<Flow> {
        if a.n(0) != 0 {
            return Ok(Flow::NONE);
        }
        if a.len() < 2 {
            let op = json!([{
                "op": "set_cursor", "cursor": {"kind": "standard", "shape": "default"},
            }]);
            entry::ui(h, self.client, op)?;
            return Ok(Flow::NONE);
        }
        let volumes = self.volumes()?;
        let name = a.s(1);
        let task = self.pool.spawn(move |cancel| {
            let Some(bytes) = volumes.read(&name, 4 << 20, &cancel)? else {
                log::warn!("Yuka: no cursor {name}");
                return Ok(None);
            };
            let cursor = crysirror_image::cursor::decode_cursor(&bytes)?;
            let frames: Vec<_> = cursor
                .frames
                .iter()
                .map(|frame| {
                    json!({
                        "width": frame.image.width, "height": frame.image.height,
                        "hotspot": frame.hotspot, "rgba": frame.image.rgba,
                    })
                })
                .collect();
            Ok(Some(json!({"frames": frames, "steps": cursor.steps})))
        })?;
        Ok(Flow::Wait(Wait::Cursor(task)))
    }

    /// Copies a packed file out to where the player may write.
    fn extract(&mut self, h: &mut dyn HostServices, a: Args) -> Result<Flow> {
        let volumes = self.volumes()?;
        let storage = h.storage(self.client)?;
        let source = a.s(0);
        let target = if a.len() >= 2 { a.s(1) } else { source.clone() };
        // Only the name is kept: a drive or folder of the script's machine
        // means nothing here.
        let target = target.rsplit(['\\', '/']).next().unwrap_or("").to_owned();
        let task = self.pool.spawn(move |cancel| {
            let Some(bytes) = volumes.read(&source, 256 << 20, &cancel)? else {
                return Ok(Some(Value::Num(0)));
            };
            let path = VfsPath::new(Mount::Save, &format!("extracted/{target}"))?;
            storage.write_atomic(&path, &bytes)?;
            Ok(Some(Value::Num(1)))
        })?;
        Ok(Flow::Wait(Wait::Write(task)))
    }

    /// An icon by its number in the game's own program.
    fn window_icon(&mut self, id: i32) -> Result<Flow> {
        let volumes = self.volumes()?;
        let task = self.pool.spawn(move |cancel| {
            let names = volumes.storage.list(Mount::Asset, "")?;
            let program = names
                .iter()
                .find(|name| name.to_ascii_lowercase().ends_with(".exe"));
            let Some(name) = program else {
                return Ok(None);
            };
            let program = volumes
                .read(name, 64 << 20, &cancel)?
                .context("the program is gone")?;
            let icon = icon_file(&program, id as u32)?;
            icon.map(|bytes| Ok(crysirror_image::cursor::decode_icon_dir(&bytes)?.image))
                .transpose()
        })?;
        Ok(Flow::Wait(Wait::Icon(task)))
    }
}

/// Puts the pictures of an icon group back together as an `.ico` file.
fn icon_file(program: &[u8], id: u32) -> Result<Option<Vec<u8>>> {
    use crysirror_resource::pe::{PeData, PeResourceName};
    let data = PeData::parse(program)?;
    let check = || Ok(());
    let groups = data.raw_resources(&PeResourceName::Id(14), &check)?;
    let icons = data.raw_resources(&PeResourceName::Id(3), &check)?;
    let named = |id: u32| move |name: &PeResourceName| *name == PeResourceName::Id(id);
    let Some(group) = groups.iter().find(|group| named(id)(&group.name)) else {
        return Ok(None);
    };
    let mut entries = vec![];
    for entry in group.bytes.get(6..).unwrap_or(&[]).chunks_exact(14) {
        let number = u32::from(u16::from_le_bytes([entry[12], entry[13]]));
        if let Some(icon) = icons.iter().find(|icon| named(number)(&icon.name)) {
            entries.push((&entry[..8], &icon.bytes));
        }
    }
    let mut out = vec![0, 0, 1, 0];
    out.extend(u16::try_from(entries.len())?.to_le_bytes());
    let mut offset = 6 + entries.len() * 16;
    for (head, bytes) in &entries {
        out.extend(*head);
        out.extend(u32::try_from(bytes.len())?.to_le_bytes());
        out.extend(u32::try_from(offset)?.to_le_bytes());
        offset += bytes.len();
    }
    for (_, bytes) in &entries {
        out.extend(*bytes);
    }
    Ok(Some(out))
}
