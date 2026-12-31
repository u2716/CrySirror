// SPDX-License-Identifier: MPL-2.0
//! Messages of the first two versions that the known games never send: effects
//! over the screen, pictures that follow each other and what the program
//! itself is asked for.
use crate::{
    files::{Answer, Halt},
    machine::{Machine, Wait},
    model::{Command, Given, Object},
    overlay::Overlay,
    paper::Paper,
    stage::LOCKED,
    vars::Held,
};
use anyhow::{Result, anyhow};
use crysirror_core::service::HostServices;
use crysirror_runtime::classic::sheet::{Art, Sheet};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// It does not wait until the pictures have ended.
const ALONE: i32 = 0x8000;

/// Pictures of a box that follow each other.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct Run {
    pub id: u64,
    key: String,
    board: usize,
    at: [i32; 2],
    next: usize,
    when: u64,
    /// How often it is still played; less than nothing never ends.
    times: i32,
}
/// What a save keeps of it.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct Extra {
    pub effects: Vec<i32>,
    pub runs: Vec<Run>,
    /// The pictures that a box is to play, and those that were put into an
    /// object: where they lie, from left to right.
    reels: BTreeMap<usize, String>,
    pub sorted: BTreeMap<String, Vec<([i32; 2], String)>>,
    dice: u64,
}
impl Extra {
    fn add(&mut self, key: &str, at: [i32; 2], picture: String) {
        let all = self.sorted.entry(key.to_owned()).or_default();
        let place = all.iter().position(|(own, _)| own[0] > at[0]).unwrap_or(all.len());
        all.insert(place, (at, picture));
    }
}

/// One picture: how long it stays, where it lies and which one it is.
type Page = (u64, [i32; 2], Option<String>);

impl Machine {
    fn pages(&self, key: &str) -> Vec<Page> {
        let name = |own: &crate::model::Pointer| own.as_ref().map(|refer| self.world.key(refer));
        match self.world.object(key) {
            Some(Object::Reel(all)) => all.iter().map(|(time, own)| ((*time).into(), [0; 2], name(own))).collect(),
            Some(Object::Sequence(all)) => all.iter().map(|(time, at, own)| ((*time).into(), at.map(i32::from), name(own))).collect(),
            _ => vec![],
        }
    }
    fn begin_run(&mut self, key: String, board: usize, at: [i32; 2], times: i32) -> u64 {
        let id = self.number();
        self.extra.runs.push(Run { id, key, board, at, next: 0, when: self.now, times });
        id
    }
    /// Draws the pictures whose time has come and writes files that are done.
    pub fn turn_pages(&mut self, h: &mut dyn HostServices) -> Result<()> {
        for mut own in std::mem::take(&mut self.extra.runs) {
            let pages = self.pages(&own.key);
            let mut stays = !pages.is_empty();
            while stays && own.when <= self.now {
                if own.next == pages.len() {
                    own.next = 0;
                    if own.times >= 0 {
                        own.times -= 1;
                        stays = own.times > 0;
                    }
                    continue;
                }
                let (time, by, picture) = &pages[own.next];
                if let Some(key) = picture {
                    match self.files.image(key) {
                        Err(Halt::Wait) => break,
                        Err(Halt::Fail(error)) => return Err(error),
                        Ok(None) => {}
                        Ok(Some(image)) => {
                            let at = [own.at[0] + by[0] + image.at[0], own.at[1] + by[1] + image.at[1]];
                            self.stage.draw(own.board, vec![Art::picture(&image.picture, at)]);
                        }
                    }
                }
                own.next += 1;
                own.when += (*time).max(1);
            }
            if stays {
                self.extra.runs.push(own);
            }
        }
        for (mut paper, goal) in std::mem::take(&mut self.papers) {
            match paper.poll(h, self.client)? {
                None => self.papers.push((paper, goal)),
                Some(done) => self.set(goal.as_ref(), Held::Number(done.into())),
            }
        }
        Ok(())
    }
    /// What goes on over the screen.
    pub fn disturb(&mut self, sheet: &Sheet) -> Vec<Art> {
        let mut out = vec![];
        for id in self.extra.effects.clone() {
            let own = self.overlays.entry(id).or_insert_with(|| Overlay::new(id, self.now as u32));
            out.extend(own.draw(sheet, self.now));
        }
        out
    }

    pub fn more_box(&mut self, h: &mut dyn HostServices, i: usize, name: &str, given: &Given) -> Answer {
        let number = |name: &str| self.given_number(given, name);
        match name {
            "OM_StartLayerEffect" => {
                let id = number("識別子");
                // One goes on at a time.
                self.extra.effects = vec![id];
                self.overlays.clear();
            }
            "OM_StopLayerEffect" => {
                self.extra.effects.clear();
                self.overlays.clear();
            }
            "OM_LoadVramAnimation" => match self.given_object(given, "アニメ") {
                Some(key) => drop(self.extra.reels.insert(i, key)),
                None => drop(self.extra.reels.remove(&i)),
            },
            "OM_ExecVramAnimation" => {
                let Some(key) = self.extra.reels.get(&i).cloned() else {
                    log::warn!("rUGP: there is nothing to play");
                    return Ok(());
                };
                let at = [number("Ｘ座標"), number("Ｙ座標")];
                let waits = number("スタイル") & ALONE == 0;
                // The same pictures do not run twice at a time.
                if !self.extra.runs.iter().any(|own| own.key == key) {
                    let id = self.begin_run(key, i, at, 1);
                    if waits {
                        self.wait = Some(Wait::Reel(id));
                    }
                }
            }
            "OM_RemoveFitImage" => self.stage.boards[i].own &= !0x10,
            "OM_OwnerDrawSbm" => {
                let at = [number("Ｘ座標"), number("Ｙ座標")];
                let now = number("スクリーンへすぐに反映？") != 0;
                let Some(key) = self.given_object(given, "画像") else { return Ok(()) };
                let Some(image) = self.files.image(&key)? else { return Ok(()) };
                let old = self.stage.boards[i].style;
                self.stage.boards[i].style = if now { old & !LOCKED } else { old | LOCKED };
                self.stage.draw(i, vec![Art::picture(&image.picture, [at[0] + image.at[0], at[1] + image.at[1]])]);
                self.stage.boards[i].style = old;
            }
            "OM_OutputExternalFileAsBmp" => {
                let goal = self.given_object(given, "結果の成否");
                let file = self.given_text(given, "外部ファイル名");
                self.set(goal.as_ref(), Held::Number(0));
                let paper = Paper::begin(h, self.client, &self.stage.boards[i].sheet, &file)?;
                self.papers.push((paper, goal));
            }
            "OM_GetAsyncKeyState" => {
                let down = match number("指定キーコード") {
                    1 => std::mem::take(&mut self.input.press),
                    2 => std::mem::take(&mut self.input.right),
                    0x0D => self.input.enter,
                    0x11 => self.input.fast,
                    0x1B => self.input.escape,
                    0x20 => self.input.space,
                    0x26 => self.input.up,
                    0x28 => self.input.down,
                    _ => false,
                };
                let goal = self.given_object(given, "プッシュ状態");
                self.set(goal.as_ref(), Held::Number(down.into()));
            }
            // The second version has nothing there.
            "OM_LoadAccumlator" => {}
            // The screen of a game here is always as large as it was made, and
            // is drawn when it changes.
            "OM_FrameBufferSizeChanged" | "OM_Resize" | "OM_UpdateCaret" | "OM_RvmmSettingChanged" => {}
            // The program tells itself these, with places in its memory.
            "OM_BoxScrolling" | "OM_Scrolling" | "OM_FadeTransfer" => {}
            _ => return Err(anyhow!("boxes do not know {name}").into()),
        }
        Ok(())
    }

    pub fn more(&mut self, key: &str, name: &str, given: &Given) -> Answer {
        let number = |name: &str| self.given_number(given, name);
        match name {
            "OM_BeginSequenceThread" => {
                let on = self.given_object(given, "対象").and_then(|key| self.stage.find(&key));
                if let Some(board) = on {
                    let times = number("繰返し回数");
                    self.begin_run(key.to_owned(), board, [0; 2], times);
                }
            }
            "OM_StopAllSequenceThread" => self.extra.runs.retain(|own| own.key != key),
            "OM_AddImage" => {
                let at = [number("Ｘ座標"), number("Ｙ座標")];
                if let Some(picture) = self.given_object(given, "画像") {
                    self.extra.add(key, at, picture);
                }
            }
            "OM_RemoveReferencedImage" => {
                let picture = self.given_object(given, "削除画像");
                if let Some(all) = self.extra.sorted.get_mut(key) {
                    all.retain(|(_, own)| Some(own) != picture.as_ref());
                }
            }
            "OM_PlayVoice" => {
                if let Some(voice) = self.given_object(given, "音声") {
                    self.sounds.speak(voice, self.now);
                }
            }
            "OM_ChangeSetting_SeenMsgSkip" => {
                let settings = crate::machine::Settings { seen: !self.settings.seen, ..self.settings.clone() };
                self.set_settings(settings)?;
            }
            "OM_SetMsgSeenFlag" => {
                let id = number("命令ＩＤ") as u32 & 0xF_FFFF;
                self.learned |= self.seen.entry(key.to_owned()).or_default().insert(id);
            }
            "OM_GetSeenMsgCommandsRecursive" => {
                let (mut read, mut all) = (0, 0);
                for script in self.world.clone().keys_of("CRsa") {
                    if let Some(Object::Script(own)) = self.world.object(&script) {
                        all += own.lines.iter().filter(|line| matches!(line.command, Command::Say { .. })).count();
                        read += self.seen.get(&script).map_or(0, |own| own.len());
                    }
                }
                for (name, n) in [("既読数", read), ("メッセージ数", all)] {
                    let goal = self.given_object(given, name);
                    self.set(goal.as_ref(), Held::Number(n as i32));
                }
            }
            "OM_AnswerUserSelect" => {
                if let Some(to) = self.given_object(given, "選択内容") {
                    self.jump(&to)?;
                }
            }
            "OM_GetRandom" => {
                let goal = self.given_object(given, "最大値の指定と結果の格納先");
                let most = number("最大値の指定と結果の格納先");
                self.extra.dice = self.extra.dice.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(self.now | 1);
                let n = if most <= 0 { 0 } else { (self.extra.dice >> 33) % most as u64 };
                self.set(goal.as_ref(), Held::Number(n as i32));
            }
            "OM_RequestSaveGame" => self.save_as(&self.given_text(given, "ファイルパス名"), String::new())?,
            "OM_RequestLoadGame" => {
                let goal = self.given_object(given, "要求ユーザー");
                self.load_as(&self.given_text(given, "ファイルパス名"), goal);
            }
            "OM_ChangeUucPriority" => {
                let slot = number("ファイル番号");
                if number("重要度") > 0 { self.locked.insert(slot) } else { self.locked.remove(&slot) };
                self.learned = true;
            }
            "OM_DeleteUucFile" => self.delete_slot(number("ファイル番号")),
            "OM_NeedWritebackToGameDatabase" => self.learned = true,
            // A state in memory that no message brings back.
            "OM_SysSaveGame" => {}
            // The head of a save, with a place in the memory of the program.
            "OM_ReadUucHeader" | "OM_WriteUucHeader" => {}
            // Nothing in the original either, or only a matter of speed.
            "OM_TriggerUucUndoSave" | "OM_CacheGameDatabase" | "OM_LoadAccumlator" | "OM_RvmmSettingChanged" => {}
            "OM_CreateExternalProcess" => log::info!("rUGP: the game would start {}", self.given_text(given, "プロセス名")),
            // Nothing in the program takes these.
            "OM_KeyDown" | "OM_PaintObject" => {}
            // The program tells itself these, with places in its memory.
            "OM_SerializeUserCondition" | "OM_GetSceneCommandStatus" | "OM_SndManWaveDone" | "OM_StreamWaveFinished"
            | "OM_ChangePlayStatStreamWave" | "OM_DbgSetCaretOnEnterModal" => {}
            _ => return Err(anyhow!("{key} does not know {name}").into()),
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pictures_in_an_object_lie_from_left_to_right() {
        let mut own = Extra::default();
        for (x, name) in [(30, "c"), (10, "a"), (30, "d"), (20, "b")] {
            own.add("k", [x, 0], name.into());
        }
        assert_eq!(own.sorted["k"].iter().map(|(_, own)| own.as_str()).collect::<String>(), "abcd");
    }
}
