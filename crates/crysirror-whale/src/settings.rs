// SPDX-License-Identifier: MPL-2.0
//! `setting.dat`: what the player chose. The native names and their order are
//! kept, also of settings that mean nothing to this engine.
use crate::value::{decode, encode, number};
use std::collections::BTreeMap;

/// Names and first values, as the file has them.
const TABLE: [(&str, i32); 104] = [
    ("StartingSetUp", 0),
    ("ResolutionWindow", 0),
    ("Resolution", 0),
    ("FullScreen", 0),
    ("ScreenAspect", 0),
    ("FullMode", 0),
    ("WindowWidth", 0),
    ("WindowHeight", 0),
    ("WindowChange", 1),
    ("WindowMenu", 1),
    ("MenuLock1", 0),
    ("WindowPos", 0),
    ("WindowMost", 0),
    ("ClientLeft", 0),
    ("ClientTop", 0),
    ("CacheAutoSize", 1),
    ("CacheMaxSize", 0),
    ("LookaHead", 1),
    ("HardwareVertex", 1),
    ("VertexShader", 1),
    ("PixelShader", 1),
    ("Interpolation", 1),
    ("TextureMax", 0),
    ("TexturePow2", 0),
    ("TextureSquare", 0),
    ("MipMap", 0),
    ("ColorMode", 0),
    ("ColorBlend", 0),
    ("VSyncWait", 1),
    ("LimitFPS", 60),
    ("MMX", 1),
    ("SSE", 1),
    ("SSE2", 1),
    ("Thread", 1),
    ("PowerSaver", 0),
    ("TaskTray", 0),
    ("SystemActive", 0),
    ("CursorClear", 5000),
    ("CursorMove", 1),
    ("EffectSkip", 0),
    ("EffectCancel", 1),
    ("ConfirmSave", 1),
    ("ConfirmLoad", 1),
    ("ConfirmQSave", 1),
    ("ConfirmQLoad", 1),
    ("ConfirmMove", 1),
    ("ConfirmDelete", 1),
    ("ConfirmBack", 1),
    ("ConfirmNext", 1),
    ("ConfirmFormat", 1),
    ("ConfirmReplay", 1),
    ("ConfirmTitle", 1),
    ("ConfirmExit", 1),
    ("Confirm12", 1),
    ("Confirm13", 1),
    ("Confirm14", 1),
    ("Confirm15", 1),
    ("TextSpeed", 20),
    ("MessageClick", 1),
    ("AutoWait", 500),
    ("AutoChar", 50),
    ("PointWait", 4),
    ("MessageFade", 1),
    ("AlreadyReadSkip", 0),
    ("AlreadyReadAutoSkip", 0),
    ("AlreadyReadMoment", 0),
    ("SelectSkipMode", 0),
    ("SelectAutoMode", 0),
    ("FontStyle", 0x1e),
    ("FontColor1", 0xff_ffff),
    ("FontColor2", 0xff_ffff),
    ("FontColor3", 0),
    ("WindowAlpha", 80),
    ("HardwareSound", 0),
    ("StreamBufferSize", 64),
    ("GlobalFocus", 1),
    ("MasterVolume", 80),
    ("MasterMute", 1),
    ("MovieVolume", 80),
    ("MovieMute", 1),
    ("BgmVolume", 80),
    ("BgmMute", 1),
    ("SeVolume", 80),
    ("SeMute", 1),
    ("SysSeVolume", 80),
    ("SysSeMute", 1),
    ("VoVolume", 80),
    ("VoMute", 1),
    ("SysVoVolume", 80),
    ("SysVoMute", 1),
    ("VoiceCancel", 0),
    ("VoiceWait", 1),
    ("BgmVolDown", 1),
    ("BgmMax", 30),
    ("BgmMin", 15),
    ("SeVolDown", 1),
    ("SeMax", 100),
    ("SeMin", 50),
    ("FadeVolDown", 250),
    ("MultiSample", 0),
    ("TimerResolution", 0),
    ("Gamepad", 1),
    ("DebugWindow", 0),
    ("LogWindow", 0),
];
/// Names of the texts among them.
const TEXTS: [&str; 3] = ["CursorFile", "WallPaper", "FontFile"];
/// Where the switches of the dialogs begin.
const CONFIRM: &str = "ConfirmSave";
/// Settings with commands of their own, and those of them that are switches.
const NUMBERS: [&str; 10] = [
    "WindowAlpha", "PointWait", "EffectSkip", "MultiSample", "MasterVolume", "BgmVolume", "SeVolume",
    "SysSeVolume", "VoVolume", "SysVoVolume",
];
const SWITCHES: [&str; 18] = [
    "EffectCancel", "MessageClick", "MessageFade", "AlreadyReadSkip", "AlreadyReadAutoSkip",
    "AlreadyReadMoment", "SelectAutoMode", "SelectSkipMode", "MasterMute", "BgmMute", "SeMute", "SysSeMute",
    "VoMute", "SysVoMute", "VoiceCancel", "VoiceWait", "BgmVolDown", "SeVolDown",
];
/// Written as the native build writes colours.
const COLORS: [&str; 3] = ["FontColor1", "FontColor2", "FontColor3"];

pub(crate) struct Settings {
    numbers: BTreeMap<&'static str, i32>,
    texts: BTreeMap<&'static str, Vec<u8>>,
    /// Seconds played before this time.
    pub played: u64,
    /// What goes back to when a script asks for the usual one.
    usual: BTreeMap<&'static str, i32>,
    pub usual_font: Vec<u8>,
}

impl Settings {
    pub fn new() -> Self {
        let font = encode("ＭＳ ゴシック");
        Self {
            numbers: TABLE.into_iter().collect(),
            texts: TEXTS.map(|name| (name, if name == "FontFile" { font.clone() } else { vec![] })).into_iter().collect(),
            played: 0,
            usual: ["TextSpeed", "AutoWait", "FontStyle", "FontColor1", "FontColor2", "FontColor3"]
                .map(|name| (name, TABLE.iter().find(|(own, _)| *own == name).map_or(0, |(_, value)| *value)))
                .into_iter()
                .collect(),
            usual_font: font,
        }
    }
    pub fn read(&mut self, bytes: &[u8]) {
        for line in bytes.split(|b| *b == b'\n') {
            let Some(at) = line.iter().position(|b| *b == b'=') else { continue };
            let (name, value) = (decode(line[..at].trim_ascii()), line[at + 1..].trim_ascii());
            if name == "TotalTime" {
                self.played = u64::from_str_radix(&decode(value), 16).unwrap_or(0);
            } else if let Some(own) = TEXTS.iter().find(|own| **own == name) {
                self.texts.insert(own, value.to_vec());
            } else if let Some((own, _)) = TABLE.iter().find(|(own, _)| *own == name) {
                let value = if COLORS.contains(own) {
                    i32::from_str_radix(&decode(value), 16).unwrap_or(0)
                } else {
                    number(value) as i32
                };
                self.set(own, value);
                if let Some(usual) = self.usual.get_mut(own) {
                    *usual = value;
                }
            }
        }
        if self.texts["FontFile"].is_empty() {
            self.texts.insert("FontFile", self.usual_font.clone());
        }
        self.usual_font.clone_from(&self.texts["FontFile"]);
    }
    /// `played` is in seconds.
    pub fn write(&self, played: u64) -> Vec<u8> {
        let mut out = format!("TotalTime = {played:X}\r\n").into_bytes();
        for (name, _) in TABLE {
            let value = self.usual.get(name).copied().unwrap_or(self.numbers[name]);
            let value = if COLORS.contains(&name) { format!("{value:X}") } else { value.to_string() };
            out.extend(format!("{name} = {value}\r\n").bytes());
        }
        for name in TEXTS {
            out.extend(format!("{name} = ").bytes());
            out.extend(if name == "FontFile" { &self.usual_font } else { &self.texts[name] });
            out.extend(b"\r\n");
        }
        out
    }
    pub fn get(&self, name: &str) -> i32 {
        self.numbers.get(name).copied().unwrap_or(0)
    }
    pub fn on(&self, name: &str) -> bool {
        self.get(name) != 0
    }
    pub fn set(&mut self, name: &str, value: i32) {
        if let Some(own) = self.numbers.get_mut(name) {
            *own = value;
        }
    }
    pub fn text(&self, name: &str) -> &[u8] {
        self.texts.get(name).map_or(&[], |text| text)
    }
    pub fn set_text(&mut self, name: &'static str, text: Vec<u8>) {
        self.texts.insert(name, text);
    }
    pub fn usual(&self, name: &str) -> i32 {
        self.usual.get(name).copied().unwrap_or(0)
    }
    /// Sets what holds now and what it goes back to. Below zero the first
    /// becomes the usual one, and the second stays.
    pub fn set_pair(&mut self, name: &'static str, now: i32, usual: i32) {
        let now = if now < 0 { self.usual(name) } else { now };
        self.set(name, now);
        if usual >= 0 {
            self.usual.insert(name, usual);
        }
    }
    /// The name of a switch for one of the questions.
    pub fn question(n: i32) -> &'static str {
        let first = TABLE.iter().position(|(name, _)| *name == CONFIRM).unwrap_or(0);
        TABLE[first + (n & 15) as usize].0
    }
    /// The names of these commands.
    pub fn commands() -> impl Iterator<Item = String> {
        let names = NUMBERS.iter().chain(&SWITCHES);
        names.flat_map(|name| ["get", "set"].map(|does| format!("{does}{name}")))
    }
    /// The setting of a command such as `setBgmVolume`, and whether it is a
    /// switch.
    pub fn named(name: &str) -> Option<(&'static str, bool)> {
        let found = |list: &[&'static str]| list.iter().find(|own| **own == name).copied();
        found(&NUMBERS).map(|name| (name, false)).or_else(|| found(&SWITCHES).map(|name| (name, true)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_come_back_as_they_were_written() {
        let mut own = Settings::new();
        own.set_pair("TextSpeed", 35, 35);
        own.set("BgmVolume", 55);
        own.set_pair("FontColor1", 0xff8000, 0xff8000);
        own.set_text("WallPaper", encode("絵.png"));
        let bytes = own.write(0x1234);
        let mut other = Settings::new();
        other.read(&bytes);
        assert_eq!((other.get("TextSpeed"), other.usual("TextSpeed"), other.get("BgmVolume")), (35, 35, 55));
        assert_eq!((other.get("FontColor1"), other.played), (0xff8000, 0x1234));
        assert_eq!(decode(other.text("WallPaper")), "絵.png");
        assert_eq!(Settings::question(17), "ConfirmLoad");
    }
}
