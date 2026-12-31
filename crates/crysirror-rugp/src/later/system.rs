// SPDX-License-Identifier: MPL-2.0
//! What the scripts of the third version ask of the program itself: saves,
//! settings, the time of day and how texts go on.
use super::{
    cells::Cell,
    machine::{Call, Given, Machine, State},
    scene::Composition,
};
use crate::files::{Answer, Halt};
use anyhow::Result;
use crysirror_core::service::{CivilTime, CivilTimeState, HostServices};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Kinds of saves: in places the user chooses, and quick ones, the newest
/// first.
const QUICK: i32 = 64;
const QUICK_COUNT: i32 = 60;
const FULL: i32 = 4096;
const AUTO_PER_LETTER: &str = "CTxtStDlg_nAutoWaitPerFonts";
const AUTO_WAIT: &str = "CTxtStDlg_nAutoSkipWait";
const SKIP_UNSEEN: &str = "CTxtStDlg_nSeenSkipCanSkipNoSeen";

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub(crate) struct Settings {
    /// By their names or by the numbers of the commands that change them.
    numbers: BTreeMap<String, i32>,
    /// Whose voices are not heard.
    silent: std::collections::BTreeSet<String>,
}
impl Settings {
    fn get(&self, name: &str) -> i32 {
        self.numbers.get(name).copied().unwrap_or(match name {
            AUTO_PER_LETTER => 48,
            AUTO_WAIT => 384,
            "3" => 100,
            "1312" => 2048,
            "1313" => 1639,
            "1314" => 3687,
            "1316" => FULL,
            "32" | "33" | "1329" => 1,
            _ => 0,
        })
    }
    /// Music, sounds and voices.
    pub fn levels(&self) -> [f32; 3] {
        let part = |name: &str| (self.get(name) as f32 / FULL as f32).clamp(0.0, 1.0);
        ["1312", "1313", "1314"].map(|name| part(name) * part("1316"))
    }
    pub fn unseen(&self) -> bool {
        self.get(SKIP_UNSEEN) != 0
    }
    /// How long a text of so many letters stays when texts go on alone.
    pub fn stay(&self, letters: usize) -> u64 {
        (self.get(AUTO_WAIT).max(0) + self.get(AUTO_PER_LETTER).max(0) * letters as i32) as u64
    }
    pub fn hears(&self, person: Option<&String>) -> bool {
        person.is_none_or(|own| !self.silent.contains(own))
    }
    /// Voices go on when the next text has none.
    pub fn lasting_voices(&self) -> bool {
        self.get("1329") != 0
    }
}

/// What the list of saves shows of one.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub(crate) struct Head {
    title: String,
    /// Year, month, day, hour, minute and second.
    stamp: [i32; 6],
    unix: i64,
    pub view: Composition,
}

impl Head {
    pub fn title(&self) -> &str {
        &self.title
    }
}

/// The state that the next save writes.
pub(crate) struct Shot {
    head: Head,
    state: State,
}

fn name(kind: i32, slot: i32) -> String {
    format!("third/save{kind}-{slot:03}")
}
/// The object that stands for the picture of a save.
pub(crate) fn picture(kind: i32, slot: i32) -> String {
    format!("shot:{kind}:{slot}")
}

/// How long ago something was, as the program says it.
fn ago(seconds: i64) -> String {
    let s = seconds.max(0);
    let (minutes, hours, days) = (s / 60, s / 3600, s / 86400);
    let pair = |a: i64, one: &str, b: i64, two: &str| if b == 0 { format!("{a}{one}前") } else { format!("{a}{one}{b}{two}前") };
    match () {
        () if s < 60 => format!("{s}秒前"),
        () if hours < 1 => pair(minutes, "分", s % 60, "秒"),
        () if days < 1 => pair(hours, "時間", minutes % 60, "分"),
        () if days < 30 => format!("{days}日前"),
        () if days < 360 => format!("{}ヶ月前", days / 30),
        () => format!("{}年前", (days * 4 / 1461).clamp(1, 999)),
    }
}

/// Fills in a pattern for the date of a save.
fn dated(pattern: &str, slot: i32, own: &Head, now: i64) -> String {
    let [year, rest @ ..] = own.stamp;
    let mut out = pattern.replace("%Y", &format!("{year:04}"));
    for (sign, n) in ["%m", "%d", "%H", "%M", "%S"].into_iter().zip(rest) {
        out = out.replace(sign, &format!("{n:02}"));
    }
    out.replace("$TR", &ago(now - own.unix)).replace("$P", &format!("$P{slot}")).replace("$NO", &slot.to_string())
}

impl Machine {
    /// The time of day, as soon as the host tells it.
    fn clock(&mut self, h: &mut dyn HostServices) -> Answer<CivilTime> {
        if let Some((time, at)) = &self.today
            && self.now < at + 1000
        {
            return Ok(time.clone());
        }
        if self.asking.is_none() {
            self.asking = Some(h.begin_civil_time(self.client).map_err(anyhow::Error::from)?);
        }
        let state = self.asking.as_mut().map(|own| own.poll()).transpose().map_err(anyhow::Error::from)?;
        match state {
            Some(CivilTimeState::Ready(time)) => {
                self.asking = None;
                self.today = Some((time.clone(), self.now));
                Ok(time)
            }
            Some(CivilTimeState::Pending) => Err(Halt::Wait),
            _ => Err(Halt::Fail(anyhow::anyhow!("the time of day is not known"))),
        }
    }
    pub fn head(&mut self, kind: i32, slot: i32) -> Option<&Head> {
        if !self.heads.contains_key(&(kind, slot)) {
            let own = self.store.get(&format!("{}.head.json", name(kind, slot)))?;
            match serde_json::from_slice::<Head>(own) {
                // Another build or a damaged file: the place counts as empty.
                Err(error) => {
                    self.lacks(&format!("save {kind}/{slot}: {error}"));
                    return None;
                }
                Ok(head) => self.heads.insert((kind, slot), head),
            };
        }
        self.heads.get(&(kind, slot)).filter(|own| own.unix != 0)
    }
    fn write(&mut self, kind: i32, slot: i32, head: Vec<u8>, state: Vec<u8>) {
        self.heads.remove(&(kind, slot));
        self.store.put(&format!("{}.head.json", name(kind, slot)), head);
        self.store.put(&format!("{}.json", name(kind, slot)), state);
    }
    fn save(&mut self, h: &mut dyn HostServices, kind: i32, slot: i32) -> Answer<i32> {
        let time = self.clock(h)?;
        let Some(shot) = &self.shot else { return Ok(1) };
        let stamp = [time.year, time.month.into(), time.day.into(), time.hour.into(), time.minute.into(), time.second.into()];
        let title = if self.title.is_empty() { shot.head.title.clone() } else { self.title.clone() };
        let head = Head { title, stamp, unix: time.unix_ms / 1000, view: shot.head.view.clone() };
        let json = |own: serde_json::Result<Vec<u8>>| own.map_err(anyhow::Error::from);
        let (head, state) = (json(serde_json::to_vec(&head))?, json(serde_json::to_vec(&shot.state))?);
        if kind == QUICK {
            for slot in (1..QUICK_COUNT).rev() {
                let own = ["head.json", "json"].map(|end| self.store.get(&format!("{}.{end}", name(QUICK, slot))).map(|own| own.to_vec()));
                if let [Some(head), Some(state)] = own {
                    self.write(QUICK, slot + 1, head, state);
                }
            }
            self.write(QUICK, 1, head, state);
        } else {
            self.write(kind, slot, head, state);
            self.settings.numbers.insert("last".into(), slot - 1);
            self.keep_settings()?;
        }
        Ok(0)
    }
    fn load(&mut self, kind: i32, slot: i32) -> i32 {
        let Some(own) = self.store.get(&format!("{}.json", name(kind, slot))) else { return 1 };
        match serde_json::from_slice::<State>(own) {
            Ok(state) => {
                self.restore(state);
                self.loaded = true;
                0
            }
            Err(error) => {
                self.lacks(&format!("save {kind}/{slot}: {error}"));
                2
            }
        }
    }
    /// The state after the line that runs now.
    pub fn snapshot(&self) -> State {
        let mut state = self.keep();
        if let Some(call) = state.calls.last_mut() {
            call.line += 1;
        }
        state
    }
    /// Reads or writes a save, or tells something of one.
    pub fn saves(&mut self, h: &mut dyn HostServices, own: &Given) -> Answer {
        let (kind, way, slot) = (own.number("タイプ"), own.number("シリアル化方向"), own.number("ストレージID"));
        let answer = own.goal("戻り値");
        match (kind, way) {
            // The next save is of this moment; loading it goes on from here.
            (4, 0) => {
                let title = self.state.chapter.clone();
                let head = Head { title, view: self.view.clone(), ..Head::default() };
                self.shot = Some(Shot { head, state: self.snapshot() });
            }
            // Its picture and its words, which come with it anyway.
            (5 | 6, 0) => {}
            (16 | QUICK, 0) => {}
            (16 | QUICK, 1) => {
                let failed = self.load(kind, slot);
                if failed != 0 {
                    self.put(answer, Cell::Number(failed), false);
                }
            }
            (16 | QUICK, 2) => {
                let empty = serde_json::to_vec(&Head::default()).map_err(anyhow::Error::from)?;
                self.write(kind, slot, empty, vec![]);
                self.put(answer, Cell::Number(0), false);
            }
            (16 | QUICK, 4) => {
                let there = i32::from(self.head(kind, slot).is_some());
                self.number_of(own.whole("ユーザーオブジェクト").as_ref(), there);
                self.put(answer, Cell::Number(there), false);
            }
            (16 | QUICK, 5) => {
                let failed = self.save(h, kind, slot)?;
                self.put(answer, Cell::Number(failed), false);
            }
            (16 | QUICK, 0x21 | 0x23 | 0x25) => {
                let text = self.head(kind, slot).filter(|_| way == 0x21).map(|own| own.title.clone());
                self.put(answer, Cell::Text(text.unwrap_or_default()), false);
            }
            (16 | QUICK, 0x41) => {
                let now = self.clock(h)?.unix_ms / 1000;
                let pattern = own.text("パス");
                let empty = if pattern.contains("$NO") { pattern.replace("$NO", &slot.to_string()) } else { String::new() };
                let text = self.head(kind, slot).map(|own| dated(&pattern, slot, own, now));
                self.put(answer, Cell::Text(text.unwrap_or(empty)), false);
            }
            (16 | QUICK, 0x81) => {
                let there = self.head(kind, slot).is_some();
                self.put(answer, if there { Cell::Object(picture(kind, slot)) } else { Cell::None }, true);
            }
            _ => self.lacks(&format!("save request {kind}/{way}")),
        }
        Ok(())
    }

    pub fn device(&mut self, own: &Given) {
        let answer = own.goal("戻り値");
        match own.number("操作") {
            // Whether the program came here by loading.
            24 => self.loaded = false,
            25 => self.put(answer, Cell::Number(self.loaded.into()), false),
            // What outlasts a game is read when the program starts.
            32 | 33 => self.put(answer, Cell::Number(0), false),
            // The place that was used last, from nothing on.
            128 => self.put(answer, Cell::Number(self.settings.get("last")), false),
            // Why the last save cannot be used.
            132 => self.put(answer, Cell::Text("このセーブデータはロードできません。".into()), false),
            // How the program writes: not from two places at once.
            400..=402 => {}
            other => self.lacks(&format!("save device operation {other}")),
        }
    }

    pub fn change_setting(&mut self, own: &Given) -> Result<()> {
        let key = own.text("キー");
        match own.number("タイプ") {
            1 => {
                self.settings.numbers.insert(key, own.number("値整数"));
                self.keep_settings()?;
            }
            11 => {
                let n = self.settings.get(&key);
                self.number_of(own.whole("値参照").as_ref(), n);
            }
            // The user cannot call the menu.
            350 => self.state.locked = own.number("値整数") != 0,
            other => self.lacks(&format!("setting of kind {other}")),
        }
        Ok(())
    }

    /// Commands of the program and of its text window. All that have a value
    /// tell it when they are asked with less than nothing.
    pub fn program(&mut self, own: &Given) -> Result<()> {
        let (command, n) = (own.number("コマンド"), own.number("パラメータ"));
        let answer = own.whole("戻り値");
        let toggled = |old: bool| match n {
            0 => false,
            1 => true,
            2 => !old,
            _ => old,
        };
        match command {
            // The window and its size are the host's.
            1 | 3 if n >= 0 => {}
            // Texts that come at once last for one text only.
            257 => self.state.talk.since = 0,
            258 => {
                self.number_of(answer.as_ref(), self.skips.into());
                self.skips = toggled(self.skips);
            }
            259 => {
                self.number_of(answer.as_ref(), self.auto.into());
                self.auto = toggled(self.auto);
            }
            260 if n == 1 => self.look_back(),
            260 => self.look_forward(),
            // Nothing in this version either.
            262 => {}
            1336 => {
                let person = own.object("予約").unwrap_or_default();
                match n {
                    0 => drop(self.settings.silent.insert(person.clone())),
                    1.. => drop(self.settings.silent.remove(&person)),
                    _ => {}
                }
                self.number_of(answer.as_ref(), (!self.settings.silent.contains(&person)).into());
                self.keep_settings()?;
            }
            1 | 3 | 16 | 32 | 33 | 1312 | 1313 | 1314 | 1316 | 1329 | 1344 | 1537 => {
                let name = command.to_string();
                if n >= 0 {
                    self.settings.numbers.insert(name.clone(), n);
                    self.keep_settings()?;
                }
                let n = self.settings.get(&name);
                self.number_of(answer.as_ref(), n);
            }
            // The page of the maker; a game does not open a browser here.
            1808 => log::info!("rUGP: the game would open {}", own.text("パラメータ")),
            other => self.lacks(&format!("program command {other}")),
        }
        Ok(())
    }
    /// Opens what was said before, and closes it.
    pub fn look_back(&mut self) {
        if self.back.is_none() && !self.state.log.is_empty() {
            self.back = Some(0);
            self.callback(260, 1);
        }
    }
    pub fn look_forward(&mut self) {
        if self.back.take().is_some() {
            self.callback(260, 2);
        }
    }
    /// Runs a script that the game has given for something the user does. What
    /// was waited for is waited for again afterwards.
    pub fn callback(&mut self, id: i32, n: i32) {
        let Some(script) = self.state.callbacks.get(&id).cloned() else { return };
        let then = self.state.wait.take();
        self.state.calls.push(Call { script, line: 0, cells: vec![Cell::Number(n)], then, talk: Some(self.state.talk.clone()) });
    }

    fn keep_settings(&mut self) -> Result<()> {
        self.sounds.levels = self.settings.levels();
        self.store.put("third/settings.json", serde_json::to_vec(&self.settings)?);
        Ok(())
    }
    pub fn recall(&mut self) {
        let read = |name: &str| self.store.get(name).cloned();
        if let Some(own) = read("third/settings.json").and_then(|own| serde_json::from_slice(&own).ok()) {
            self.settings = own;
        }
        if let Some(own) = read("third/seen.json").and_then(|own| serde_json::from_slice(&own).ok()) {
            (self.seen, self.state.values.tables) = own;
        }
        self.sounds.levels = self.settings.levels();
    }
    /// Writes down what was read, now and then.
    pub fn learn(&mut self) -> Result<()> {
        if self.learned && self.now >= self.wrote + 2000 || self.finished {
            (self.learned, self.wrote) = (false, self.now);
            self.store.put("third/seen.json", serde_json::to_vec(&(&self.seen, &self.state.values.tables))?);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saves_tell_when_they_were_made() {
        let head = Head { stamp: [2026, 3, 9, 7, 5, 0], unix: 1000, ..Head::default() };
        assert_eq!(dated("%Y年%m月%d日", 3, &head, 0), "2026年03月09日");
        assert_eq!(dated("No.$NO %H時%M分%S秒", 3, &head, 0), "No.3 07時05分00秒");
        assert_eq!(dated("$TR", 3, &head, 1000 + 3700), "1時間1分前");
        let texts = [5, 120, 125, 7200, 86400 * 3, 86400 * 65, 86400 * 800].map(ago);
        assert_eq!(texts, ["5秒前", "2分前", "2分5秒前", "2時間前", "3日前", "2ヶ月前", "2年前"]);
    }

    #[test]
    fn volumes_have_a_common_one() {
        let mut own = Settings::default();
        assert_eq!(own.levels()[0], 0.5);
        own.numbers.insert("1316".into(), 2048);
        assert_eq!(own.levels()[0], 0.25);
        assert_eq!(own.stay(10), 384 + 480);
    }
}
