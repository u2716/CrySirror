// SPDX-License-Identifier: MPL-2.0
//! The messages that scripts send to the objects of a game.
use crate::{
    areas::{DARK, ENABLED, IGNORED, Pick},
    files::Answer,
    keyboard,
    machine::{Machine, Move, PROGRESS, Wait},
    model::{Given, Kind, Object, Value},
    stage::{HIDDEN, LOCKED, SPRITE},
    talk::FONT,
    vars::{Held, Slot},
};
use anyhow::{Context, anyhow};
use crysirror_core::service::HostServices;
use crysirror_runtime::classic::{
    fonts::{Letter, Style},
    sheet::Art,
};
use std::collections::BTreeMap;

fn colour(n: i32) -> [u8; 3] {
    [(n >> 16) as u8, (n >> 8) as u8, n as u8]
}

impl Machine {
    pub fn send(&mut self, h: &mut dyn HostServices, to: &Value, name: &str, given: &Given) -> Answer {
        self.turn_dial(h)?;
        let slot = self.slot(to);
        let Slot::Object(key) = &slot else {
            log::warn!("rUGP: {name} to nothing");
            return Ok(());
        };
        if let Some(i) = self.stage.find(key) {
            return self.send_box(h, i, name, given);
        }
        if name.starts_with("OM_EXCL_Kn") {
            return self.send_kn(name, given);
        }
        let world = self.world.clone();
        match world.object(key) {
            Some(Object::Areas(_)) => {
                let id = || Some(self.given_number(given, "選択肢名"));
                match name {
                    "OM_EnableSelecter" => self.mark(key, id(), ENABLED, DARK | IGNORED),
                    "OM_DisableSelecter" => self.mark(key, id(), 0, ENABLED),
                    "OM_AllEnableSelecter" => self.mark(key, None, ENABLED, DARK | IGNORED),
                    "OM_AllDisableSelecter" => self.mark(key, None, 0, ENABLED),
                    "OM_AllIgnoreSelecter" => self.mark(key, None, IGNORED, ENABLED | IGNORED),
                    "OM_ChangeSelecterStatus" => {
                        let id = self.given_text(given, "選択肢指定子");
                        let id = id.trim_start_matches('#').trim().parse().ok();
                        let set = self.given_number(given, "付加スタイル") as u8;
                        let clear = self.given_number(given, "除去スタイル") as u8;
                        if id.is_some() {
                            self.mark(key, id, set, clear);
                        }
                    }
                    "OM_SetSelecterByDatabase" => {
                        let table = self.given_object(given, "データベース").unwrap_or_else(|| PROGRESS.into());
                        let picture = self.given_object(given, "キー名となるオブジェクト").unwrap_or_default();
                        let name = picture.rsplit('/').next().unwrap_or_default();
                        let known = self.vars.entry(&world, &table, name).is_some_and(|own| own.trim() == "1");
                        let (set, clear) = if known { (ENABLED, IGNORED) } else { (DARK, ENABLED | IGNORED) };
                        self.mark(key, id(), set, clear);
                    }
                    _ => return Err(anyhow!("areas do not know {name}").into()),
                }
                return Ok(());
            }
            Some(Object::Table(_)) => {
                match name {
                    "OM_AccessWrite" => {
                        let (entry, value) = (self.given_text(given, "キー"), self.given_text(given, "値"));
                        self.vars.enter(&world, key, &entry, &value);
                    }
                    "OM_AccessGetValue" => {
                        let entry = self.given_text(given, "キー");
                        let value = self.vars.entry(&world, key, &entry);
                        let value = value.unwrap_or_else(|| self.given_text(given, "初期値"));
                        let to = self.given_object(given, "値の取得先");
                        self.set(to.as_ref(), Held::Text(value));
                    }
                    "OM_AccessWriteBasic" => {
                        let entry = self.given_text(given, "キー");
                        let value = self.given_object(given, "書き込みオブジェクト").and_then(|key| self.vars.get(&world, &key));
                        let value = value.map_or(String::new(), |held| held.text());
                        self.vars.enter(&world, key, &entry, &value);
                    }
                    "OM_InitializeAllFlush" => {
                        if let Some(held) = self.vars.change(&world, key) {
                            *held = Held::Table(BTreeMap::new());
                        }
                    }
                    _ => return Err(anyhow!("databases do not know {name}").into()),
                }
                self.learned = true;
                return Ok(());
            }
            Some(Object::Text(_)) => return self.send_text(key, name, given),
            _ => {}
        }
        match name {
            "OM_VmmFinishByUser" => self.finished = true,
            "OM_SetUucNavigateString" => self.caption = self.given_text(given, "現在状況説明文"),
            "OM_TryBrowseAndLoadUuc" => self.wait = Some(Wait::Browse),
            "OM_GetTickCount" => {
                let to = self.given_object(given, "結果の格納先");
                self.set(to.as_ref(), Held::Number(self.now as i32));
            }
            _ => return self.more(key, name, given),
        }
        Ok(())
    }

    fn send_text(&mut self, key: &str, name: &str, given: &Given) -> Answer {
        let text = self.vars.get(&self.world, key).map_or(String::new(), |held| held.text());
        let mut letters: Vec<char> = text.chars().collect();
        let at = self.given_number(given, "文字インデックス").max(0) as usize;
        match name {
            "OM_SetString" => letters = self.given_text(given, "文字列").chars().collect(),
            "OM_InsertChar" => {
                let c = keyboard::letter(self.given_number(given, "キャラクタコード"));
                if let Some(c) = c.filter(|_| at <= letters.len()) {
                    letters.insert(at, c);
                }
            }
            "OM_DeleteChar" => {
                let count = self.given_number(given, "削除文字数").max(0) as usize;
                let from = at.min(letters.len());
                letters.drain(from..(from + count).min(letters.len()));
            }
            "OM_GetNumberOfFonts" => {
                let to = self.given_object(given, "取得先");
                self.set(to.as_ref(), Held::Number(letters.len() as i32));
                return Ok(());
            }
            _ => return Err(anyhow!("texts do not know {name}").into()),
        }
        let key = key.to_owned();
        self.set(Some(&key), Held::Text(letters.into_iter().collect()));
        Ok(())
    }

    fn move_box(&mut self, i: usize, given: &Given, body: bool) {
        let by = [self.given_number(given, "水平距離"), self.given_number(given, "垂直距離")];
        let length = i64::from(self.given_number(given, "時間基"));
        let own = &self.stage.boards[i];
        let from = if body { [own.body[0], own.body[1]] } else { [own.place[0], own.place[1]] };
        let spring = body && self.given_number(given, "モード") != 1;
        if body {
            self.moves.retain(|(_, own)| !(own.body && own.board == i));
        }
        let id = self.number();
        // At a fast pace it is there at once.
        let length = if self.quick() >= 1 { 0 } else { length };
        self.moves.push((id, Move { board: i, body, from, by, since: self.now, length, spring }));
        if self.given_number(given, "同期属性") & 0x8000 == 0 && length >= 0 {
            self.wait = Some(Wait::Move(id));
        }
    }

    fn send_box(&mut self, h: &mut dyn HostServices, i: usize, name: &str, given: &Given) -> Answer {
        let talk = self.stage.boards[i].kind == Kind::Talk;
        let number = |name: &str| self.given_number(given, name);
        match name {
            "OM_Invisible" => self.stage.restyle(i, HIDDEN, 0),
            "OM_Visible" => {
                if talk {
                    self.dress(h, None)?;
                }
                self.stage.restyle(i, 0, HIDDEN);
            }
            "OM_SetSprite" => self.stage.restyle(i, SPRITE, 0),
            "OM_RemoveSprite" => self.stage.restyle(i, 0, SPRITE),
            "OM_OffAutoUpdate" => self.stage.restyle(i, LOCKED, 0),
            "OM_RemoveOffAutoUpdate" => self.stage.restyle(i, 0, LOCKED),
            "OM_SetStyleOthers" => self.stage.restyle(i, number("スタイル") as u32, 0),
            "OM_RemoveStyleOthers" => self.stage.restyle(i, 0, number("スタイル") as u32),
            "OM_InputEnable" => self.stage.restyle(i, 0, 0x0004_3000),
            "OM_InputDisable" => self.stage.restyle(i, 0x0004_0000, 0),
            "OM_Enable" => {
                self.stage.boards[i].enabled = true;
                self.stage.refresh(i);
            }
            "OM_Disable" => {
                let place = self.stage.boards[i].place;
                self.stage.boards[i].enabled = false;
                self.stage.invalidate(place, i);
            }
            "OM_UpdateAllView" => self.stage.invalidate([0, 0, self.stage.size[0], self.stage.size[1]], 15),
            "OM_GlidSetPos" => {
                let at = [number("水平グリッド割合"), number("垂直グリッド割合")];
                let place = self.grid(i, at);
                self.put_box(i, place);
            }
            "OM_SetBoxPos" => {
                let mut rect = [number("Ｘ座標"), number("Ｙ座標"), number("幅"), number("高さ")];
                // A box without a size keeps its own.
                let old = self.stage.boards[i].place;
                if rect[2] == 0 && rect[3] == 0 {
                    (rect[2], rect[3]) = (old[2], old[3]);
                }
                if talk {
                    self.dress(h, Some(rect))?;
                    self.stage.place(i, rect);
                } else {
                    self.put_box(i, rect);
                }
            }
            "OM_SetBodySize" => {
                let size = [number("幅"), number("高さ")];
                self.stage.resize_body(i, size);
            }
            "OM_BodyScroll" => self.move_box(i, given, true),
            "OM_BoxScroll" => self.move_box(i, given, false),
            "OM_StopXsFade" => {
                let redraw = number("モード") == 0;
                self.jobs.retain(|(_, own)| !(own.shape.hooks() && own.boxes[0] == i));
                self.stage.unhook(i, redraw);
                let own = &mut self.stage.boards[i];
                if (own.level, own.light) != (255, 255) {
                    (own.level, own.light) = (255, 255);
                    if redraw {
                        self.stage.refresh(i);
                    }
                }
            }
            "OM_SetFitImage" => {
                if self.stage.boards[i].own & 0x10 == 0 {
                    self.stage.boards[i].own |= 0x10;
                }
            }
            "OM_StoreFrameImage" => {
                let edges = self.given_object(given, "識別子");
                if edges != self.edges {
                    let old = std::mem::replace(&mut self.edges, edges);
                    if let Err(halt) = self.dress(h, None) {
                        self.edges = old;
                        return Err(halt);
                    }
                    self.stage.refresh(i);
                }
            }
            "OM_LoadImage" => {
                let (at, now) = ([number("Ｘ座標"), number("Ｙ座標")], number("スクリーンへすぐに反映？") != 0);
                let picture = self.given_object(given, "画像").map_or(Slot::None, Slot::Object);
                self.show(h, i, &picture, at, now, 0)?;
            }
            "OM_LoadImageArea" => {
                let at = [number("Ｘ座標"), number("Ｙ座標")];
                let now = number("スクリーンへすぐに反映？") != 0;
                let key = self.given_object(given, "画像").context("no picture to load")?;
                let world = self.world.clone();
                let Some(Object::Areas(all)) = world.object(&key) else {
                    self.show(h, i, &Slot::Object(key), at, now, 0)?;
                    return Ok(());
                };
                let picture = all.picture.as_ref().map_or(Slot::None, |refer| Slot::Object(world.key(refer)));
                let old = self.picks.insert(i, Pick { areas: key, ..Pick::default() });
                let done = match self.look(h, i) {
                    Ok(()) => self.show(h, i, &picture, at, now, 0),
                    Err(halt) => Err(halt),
                };
                if done.is_err() {
                    match old {
                        Some(old) => self.picks.insert(i, old),
                        None => self.picks.remove(&i),
                    };
                    self.stage.boards[i].over.clear();
                }
                done?;
            }
            "OM_DrawRect" => {
                let rect = [number("Ｘ座標"), number("Ｙ座標"), number("幅"), number("高さ")];
                self.stage.draw(i, vec![Art::solid(rect, colour(number("色")), 255)]);
            }
            "OM_DrawTextObj" => {
                let [mut x, mut y] = [number("Ｘ座標"), number("Ｙ座標")];
                let (size, step) = (number("文字サイズ"), number("描画スタイル"));
                let points = if size > 0 { size } else { 24 };
                let style = Style { points, dpi: 72, colour: colour(number("色")), ..Style::default() };
                let text = match self.given_object(given, "書き込み内容") {
                    Some(key) => self.vars.get(&self.world, &key).map_or(String::new(), |held| held.text()),
                    None => self.given_text(given, "書き込み内容"),
                };
                let (mut letters, left) = (vec![], x);
                for c in text.chars() {
                    if c == '\n' {
                        if step != 0 {
                            break;
                        }
                        (x, y) = (left, y + points);
                        continue;
                    }
                    let (ink, wide) = self.fonts.ink(FONT, style, c).unwrap_or((0, points / 2));
                    letters.push(Letter { c, x: x - ink, y, style });
                    x += if step != 0 { step } else { wide + 4 };
                }
                let area = self.stage.boards[i].sheet.whole();
                let art = self.fonts.draw(FONT, &letters, area, Some([0; 3]));
                self.stage.draw(i, art.into_iter().collect());
            }
            "OM_AskUserSelectEx" => {
                let style = number("スタイル");
                let result = self.given_object(given, "結果の識別値");
                if talk {
                    return self.ask(h, i, result, style & 2 != 0, false);
                }
                if style & 1 != 0 {
                    if let Some(pick) = self.picks.get_mut(&i) {
                        pick.standing = result;
                    }
                } else if style & 4 != 0 {
                    self.picks.remove(&i);
                    self.stage.boards[i].over.clear();
                    self.close_keyboard();
                } else if self.picks.contains_key(&i) {
                    self.wait = Some(Wait::Areas { board: i, result, cancel: style & 2 != 0 });
                } else {
                    return Err(anyhow!("nothing to choose from").into());
                }
            }
            "OM_AskUserSelect" => {
                let result = self.given_object(given, "選択結果の格納先");
                return self.ask(h, i, result, false, true);
            }
            "OM_AddSelecter" => {
                let text = self.expand(&self.given_text(given, "項目文章"));
                let target = self.given_object(given, "制御移行先");
                self.talk.add(text, self.talk.items.len() as i32, target);
            }
            "OM_AddSelecterUserDataFace" => {
                let slot = number("ファイル番号");
                let target = self.given_object(given, "制御移行先");
                self.talk.add(self.face(slot), slot, target);
            }
            "OM_ChangeSelecterStatus" => {
                let which = self.given_text(given, "選択肢指定子");
                let (set, clear) = (number("付加スタイル") as u32, number("除去スタイル") as u32);
                let found = match which.strip_prefix('#').and_then(|n| n.trim().parse::<usize>().ok()) {
                    Some(n) => Some(n),
                    None => self.talk.items.iter().position(|item| item.text == which),
                };
                if let Some(item) = found.and_then(|n| self.talk.items.get_mut(n)) {
                    item.style = item.style & !clear | set;
                }
            }
            "OM_SetMsgOutputSpeed" => self.talk.speed = number("速度"),
            "OM_LoadAndExecUserData" => self.load_slot(number("ファイル番号")),
            "OM_PollGetKeyInfo" => {
                let key = self.given_object(given, "キーコード");
                let letter = self.given_object(given, "キャラクタコード");
                self.wait = Some(Wait::Keys { key, letter });
            }
            "OM_OpenSoftKeyboard" => {
                self.open_keyboard(self.given_object(given, "キーボード画像"), self.given_object(given, "辞書"));
            }
            "OM_CloseSoftKeyboard" => self.close_keyboard(),
            _ => return self.more_box(h, i, name, given),
        }
        Ok(())
    }
    /// The place of a box at a part of the free space, in hundredths.
    pub fn grid(&self, i: usize, at: [i32; 2]) -> [i32; 4] {
        let own = self.stage.boards[i].place;
        let one = |n: usize| match at[n] {
            0 => 0,
            100 => self.stage.size[n] - own[n + 2],
            part => part * self.stage.size[n] / 100 - own[n + 2] / 2,
        };
        [one(0), one(1), own[2], own[3]]
    }
    fn ask(&mut self, h: &mut dyn HostServices, i: usize, result: Option<String>, cancel: bool, jump: bool) -> Answer {
        self.dress(h, None)?;
        if self.talk.items.is_empty() {
            self.set(result.as_ref(), Held::Number(-1));
            return Ok(());
        }
        self.talk.ask(&mut self.fonts, self.now);
        self.dress(h, None)?;
        self.stage.restyle(i, 0, HIDDEN);
        self.quick = 0;
        self.wait = Some(Wait::Choice { result, cancel, jump });
        Ok(())
    }
}
