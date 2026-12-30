// SPDX-License-Identifier: MPL-2.0
//! The native commands. Those that give something back do so in the arguments
//! from a certain one on; screens written in Squirrel get it as the result.
use crate::{
    files::{Answer, Halt},
    flow::{Args, Reply},
    letters::{self, Grid, Style},
    settings::Settings,
    sound::{Sounds, Tune},
    stage::{Body, Label, Move, Quake, channel as c, number},
    value::{Value, decode, encode, lead},
    world::{Build, Question, Shot, World},
};
use anyhow::{Context, Result, bail};
use crysirror_core::service::civil_weekday;
use std::sync::Arc;

/// All commands besides those of the language and of the settings.
pub(crate) const NAMES: &[&str] = &[
    "addFontFile", "cacheClear", "clearBtn", "clearMess", "clearMess2", "clearSave", "confirm", "copyFile", "deleteFile",
    "deleteSave", "draw", "draw2", "draw3", "effect", "endMessDraw", "eraseBtn", "eventWait", "eventWaitDD", "eventWaitPD",
    "eventWaitPT", "executeUnity", "existFile", "existFile2", "existSave", "existStretch", "fileDownload", "fileJump",
    "findText", "formatMess", "formatMessDraw", "fresh", "funcLua", "funcSqu", "getAlreadyRead", "getAlreadyReadFlag",
    "getArg", "getAutoWait", "getBaseName", "getBtn", "getBtnNow", "getConfirmDialog", "getCurrentDirectory", "getCursor",
    "getCursorPos", "getEditorName", "getEditorPath", "getExecutableDirectory", "getExtensionName", "getFileList",
    "getFileName", "getFontFile", "getFontFileDefault", "getFontListNum", "getFontListStr", "getFontStyle",
    "getFontStyleDefault", "getFullScreen", "getGameName", "getImgLog", "getLocalTime", "getLog", "getLogCount",
    "getLogLine", "getMessLast", "getMessSpeed", "getMode", "getPage", "getParentFolderName", "getProtectCheck",
    "getPushKey", "getSaveLog", "getSaveNew", "getSaveProtect", "getSaveText", "getSaveTime", "getScreenAspect",
    "getScreenAspect2", "getScreenHeight", "getScreenRate", "getScreenWidth", "getSkip", "getStartTime", "getTagLog",
    "getTimer", "getTotalTime", "getWallPaper", "getWeek", "getWin64", "getWindowVisible", "img_gixy", "inform",
    "isNetworkAlive", "liveUnity", "loadFile", "loadInitialization", "loadLibrary", "loadLua", "loadSave", "loadSaveText",
    "loadSetting", "loadSqu", "logsp", "logsp_reset", "lookahead", "lookahead2", "lookahead_set", "lookahead_stop",
    "makeSave", "moveFile", "popSave", "preMessGosub", "pushSave", "regexp_create", "releaseUnity", "resetMess",
    "saveAlready", "saveFile", "saveGame", "saveSave", "saveScreenShot", "saveSetting", "sc_h", "sc_mb", "sc_qx", "sc_qy",
    "sc_w", "sc_wh", "sc_x", "sc_xy", "sc_y", "screen", "sd", "sd_create", "sd_getFile", "sd_load", "sd_loopSample",
    "sd_loopTime", "sd_nowSample", "sd_nowTime", "sd_panpot", "sd_pause", "sd_play", "sd_seekSample", "sd_seekTime",
    "sd_status", "sd_stop", "sd_totalSample", "sd_totalTime", "sd_volume", "sd_volume2", "setAuto", "setAutoWait",
    "setBgmMinMax", "setBtn", "setBtnNow", "setBtnRect", "setBtnTool", "setClipboard", "setConfirmDialog", "setCursor",
    "setCursorPos", "setFileList", "setFontColor", "setFontColor2", "setFontColor3", "setFontFile", "setFontFileDefault",
    "setFontStyle", "setFontStyleDefault", "setFullScreen", "setJump", "setLog", "setMessCreate", "setMessDraw",
    "setMessIndent", "setMessLine", "setMessLog", "setMessSXY", "setMessSpeed", "setMessStr", "setMessWH", "setMessXY",
    "setPosition", "setSaveFlag", "setSaveProtect", "setSaveText", "setScreenAspect", "setScreenShot", "setSkip",
    "setTagLog", "setWallPaper", "setWindowText", "setWindowVisible", "shellExecute", "sleep", "sp", "sp_a", "sp_aa",
    "sp_ac", "sp_ae", "sp_aea", "sp_aec", "sp_aeh", "sp_ael", "sp_aem", "sp_aerx", "sp_aerxyz", "sp_aery", "sp_aerz",
    "sp_aes", "sp_aew", "sp_aewh", "sp_aex", "sp_aexy", "sp_aey", "sp_ah", "sp_al", "sp_alv", "sp_am", "sp_ani", "sp_arx",
    "sp_arxyz", "sp_ary", "sp_arz", "sp_aw", "sp_awh", "sp_ax", "sp_axy", "sp_axya", "sp_ay", "sp_b", "sp_bc", "sp_blur",
    "sp_c", "sp_color", "sp_cut", "sp_cxy", "sp_d", "sp_dx", "sp_exist", "sp_g", "sp_ga", "sp_gb", "sp_gcl", "sp_gg",
    "sp_giwh", "sp_gixy", "sp_gl", "sp_gm", "sp_gn", "sp_go", "sp_gowh", "sp_gray", "sp_grz", "sp_gsz", "sp_gwh", "sp_gxy",
    "sp_h", "sp_hsl", "sp_l", "sp_mask", "sp_mosaic", "sp_neg", "sp_o", "sp_ox", "sp_qx", "sp_qy", "sp_ref", "sp_reload",
    "sp_rot", "sp_rx", "sp_rxyz", "sp_ry", "sp_rz", "sp_st", "sp_sv", "sp_w", "sp_wh", "sp_x", "sp_xy", "sp_y", "spbtn",
    "spg", "splitU", "ssp", "ssp_draw", "ssp_reset", "ssp_set", "stopMode", "sufMessGosub", "theora_create", "timeGetTime",
];

#[cfg(test)]
fn exists(name: &str) -> bool {
    NAMES.binary_search(&name).is_ok() || setting(name).is_some()
}
/// Whether a command such as `getBgmVolume` asks, and for which setting.
fn setting(name: &str) -> Option<(bool, &'static str, bool)> {
    let (asks, rest) = if let Some(rest) = name.strip_prefix("get") { (true, rest) } else { (false, name.strip_prefix("set")?) };
    Settings::named(rest).map(|(own, switch)| (asks, own, switch))
}

/// Names of the older builds that say something else than their successors,
/// with the places of the newer arguments among the older ones.
const OLDER: &[(&str, &str, &[u8])] = &[
    ("autoIndent", "setMessIndent", &[]),
    ("autoMode", "setAuto", &[]),
    ("btnClear", "clearBtn", &[]),
    ("btnErase", "eraseBtn", &[]),
    ("btnTool", "setBtnTool", &[]),
    ("btnsp", "getBtn", &[2, 1]),
    ("confirm", "confirm", &[2, 1]),
    ("copyFile", "copyFile", &[2, 3, 1]),
    ("deleteFile", "deleteFile", &[2, 1]),
    ("existFile", "existFile", &[2, 1]),
    ("getConfirmDialog", "getConfirmDialog", &[2, 1]),
    ("getFontListNum", "getFontListNum", &[2, 1]),
    ("getFontListStr", "getFontListStr", &[2, 1]),
    ("getLog", "getLog", &[2, 1, 3]),
    ("getScreenShot", "setScreenShot", &[]),
    ("getTagLog", "getTagLog", &[2, 1]),
    ("getTextSpeed", "getMessSpeed", &[]),
    ("getWeek", "getWeek", &[2, 3, 4, 1]),
    ("isDown", "getPushKey", &[2, 1]),
    ("isMode", "getMode", &[]),
    ("isPage", "getPage", &[]),
    ("isSkip", "getSkip", &[]),
    ("jumpMode", "setJump", &[]),
    ("lineNull", "setMessLine", &[]),
    ("loadComment", "loadSaveText", &[1, 0, 2]),
    ("loadGame", "loadSave", &[]),
    ("loadPop", "popSave", &[]),
    ("moveFile", "moveFile", &[2, 3, 1]),
    ("preTextGosub", "preMessGosub", &[]),
    ("print", "draw3", &[]),
    ("readComment", "getSaveText", &[]),
    ("regexp.load", "regexp_create", &[]),
    ("saveClear", "clearSave", &[]),
    ("saveComment", "setSaveText", &[]),
    ("saveDelete", "deleteSave", &[1, 0, 2]),
    ("saveExist", "existSave", &[1, 0, 2]),
    ("saveGetProtect", "getSaveProtect", &[]),
    ("saveNew", "getSaveNew", &[1, 2, 0, 3]),
    ("savePush", "pushSave", &[]),
    ("saveSetProtect", "setSaveProtect", &[]),
    ("saveTime", "getSaveTime", &[1, 0, 2]),
    ("sd.loopsample", "sd_loopSample", &[]),
    ("sd.looptime", "sd_loopTime", &[]),
    ("sd.nowsample", "sd_nowSample", &[]),
    ("sd.nowtime", "sd_nowTime", &[]),
    ("sd.seeksample", "sd_seekSample", &[]),
    ("sd.seektime", "sd_seekTime", &[]),
    ("sd.totalsample", "sd_totalSample", &[]),
    ("sd.totaltime", "sd_totalTime", &[]),
    ("setTextCreate", "setMessCreate", &[]),
    ("setTextLog", "setMessLog", &[]),
    ("setTextSpeed", "setMessSpeed", &[]),
    ("setTextWH", "setMessWH", &[]),
    ("setTextXY", "setMessXY", &[]),
    ("skipMode", "setSkip", &[]),
    ("sp.ani", "sp_ani", &[1, 2, 3, 4, 5, 0, 6]),
    ("sp.cel", "sp_l", &[]),
    ("sp.end", "sp_ae", &[]),
    ("sp.get.a", "sp_ga", &[]),
    ("sp.get.o", "sp_go", &[]),
    ("sp.get.sz", "sp_gsz", &[]),
    ("sp.get.wh", "sp_gwh", &[]),
    ("sp.get.xy", "sp_gxy", &[1, 4, 5, 2, 3]),
    ("sp.mb", "sc_mb", &[]),
    ("sp.name", "sp_gn", &[]),
    ("startTime", "getStartTime", &[]),
    ("stretchExist", "existStretch", &[2, 1]),
    ("textClear", "clearMess", &[]),
    ("textClear2", "clearMess2", &[]),
    ("textDrawEnd", "endMessDraw", &[]),
    ("textDrawReset", "formatMessDraw", &[]),
    ("textDrawSet", "setMessDraw", &[]),
    ("textFormat", "formatMess", &[]),
    ("textGosub", "sufMessGosub", &[]),
    ("textReset", "resetMess", &[]),
];

/// The present name of a command and where its arguments are.
pub(crate) fn known<'a>(name: &'a str, old: bool, args: &[Vec<u8>]) -> (&'a str, Option<&'static [u8]>) {
    if !old {
        return (name, None);
    }
    if let Some((_, new, order)) = OLDER.iter().find(|(own, ..)| *own == name) {
        // Some scripts leave the result out.
        let given = order.last() != Some(&1) || matches!(args.first().and_then(|arg| arg.first()), Some(b'%' | b'$'));
        return (new, (!order.is_empty() && given).then_some(*order));
    }
    let same = |own: &&&str| own.len() == name.len() && own.bytes().zip(name.bytes()).all(|(a, b)| a == b || a == b'_' && b == b'.');
    (NAMES.iter().find(same).copied().unwrap_or(name), None)
}

/// Commands about a sprite that is not there say so and go on.
fn soft(done: Result<()>) -> Answer<Reply> {
    if let Err(error) = done {
        log::debug!("Whale: {error:#}");
    }
    Ok(Reply::Nothing)
}
const DONE: Answer<Reply> = Ok(Reply::Nothing);
fn one(n: usize, value: impl Into<Value>) -> Answer<Reply> {
    Ok(Reply::one(n, value))
}
fn many(n: usize, values: impl IntoIterator<Item = i32>) -> Answer<Reply> {
    Ok(Reply::Out(n, values.into_iter().map(Value::from).collect()))
}

/// A quake out of the arguments from this one on, or none.
fn quake(args: &Args, first: usize, now: u64, jump: bool) -> Result<Option<Quake>> {
    let [amount, time, count, ease, both, delay] = [0, 1, 2, 3, 4, 5].map(|i| args.int(first + i));
    let (amount, time, count) = (amount?, time?, count?);
    if amount == 0 || time <= 9 || jump && count != 0 {
        return Ok(None);
    }
    Ok(Some(Quake { begin: now + delay?.max(0) as u64, time: time as u64, amount, count, ease: ease?, both: both? != 0 }))
}

/// Parts of a path: the folder, the name without its ending, the ending.
fn path_parts(path: &[u8]) -> [&[u8]; 3] {
    let (mut slash, mut dot, mut at) = (None, None, 0);
    while at < path.len() {
        match path[at] {
            b'/' | b'\\' => (slash, dot) = (Some(at), None),
            b'.' => dot = Some(at),
            b if lead(b) => at += 1,
            _ => {}
        }
        at += 1;
    }
    let name = slash.map_or(0, |n| n + 1);
    let end = dot.unwrap_or(path.len());
    [&path[..slash.unwrap_or(0)], &path[name..end], path.get(end + 1..).unwrap_or_default()]
}

impl World {
    pub fn native(&mut self, name: &str, args: &Args) -> Answer<Reply> {
        if name.starts_with("sp") && name != "splitU" || name.starts_with("ssp") || name.starts_with("logsp") || name == "getImgLog" {
            return self.sprites(name, args);
        }
        if name.starts_with("sd") {
            return self.sound(name, args);
        }
        if name.starts_with("sc_") {
            return self.camera(name, args);
        }
        if let Some((asks, own, switch)) = setting(name) {
            if asks {
                return one(1, self.settings.get(own));
            }
            let value = args.int(1)?;
            self.settings.set(own, if switch { i32::from(value != 0) } else { value });
            return DONE;
        }
        let now = self.now;
        match name {
            // The picture.
            "draw" => {
                self.commit();
                self.one_frame()?;
            }
            "draw2" => self.one_frame()?,
            "draw3" => self.commit(),
            "fresh" => {}
            "effect" => self.effect(args)?,
            "existStretch" => return one(2, crysirror_scene::named_wipe::exists(&decode(&args.text(1)?))),
            "screen" => {
                let size = [args.int(1)?, args.int(2)?];
                if size[0] <= 0 || size[1] <= 0 {
                    bail_with("the screen has no size")?;
                }
                let scale = f64::from(args.int(3)?.max(size[0])) / f64::from(size[0]);
                self.stage.size = size;
                (self.stage.scale, self.files.scale) = (scale, scale);
                self.files.forget_all();
            }
            "getScreenRate" => return one(1, (self.stage.scale * 100.0) as i32),
            "getScreenWidth" => return one(1, self.stage.size[0]),
            "getScreenHeight" => return one(1, self.stage.size[1]),
            "setScreenShot" => {
                if self.modes.jump == 0 {
                    self.shot = Shot::Wanted(Box::new(self.frozen()), [args.int(1)?.max(1), args.int(2)?.max(1)]);
                }
            }
            "saveScreenShot" => self.save_shot(args)?,
            "sleep" => {
                let time = args.int(1)?;
                if time <= 0 || self.modes.jump != 0 {
                    return DONE;
                }
                let until = *self.until.get_or_insert(now + time as u64);
                if now < until {
                    return Err(Halt::Wait);
                }
                self.until = None;
            }

            // The message window.
            "setMessCreate" | "addFontFile" => {}
            "setMessLine" => self.message.shape.ends = [args.int(1)?, args.int(2)?],
            "setMessIndent" => self.message.shape.indents = [args.int(1)?, args.int(2)?],
            "setMessXY" => self.message.shape.at = [args.int(1)?, args.int(2)?],
            "setMessSXY" => self.message.shape.shift = args.int(2)?,
            "setMessWH" => {
                let shape = &mut self.message.shape;
                (shape.columns, shape.rows) = (args.int(1)?, args.int(2)?);
                shape.grid = Grid { size: [args.int(3)?, args.int(4)?], gap: [args.int(5)?, args.int(6)?] };
            }
            "setMessLog" => {
                let shape = &mut self.message.shape;
                (shape.log_columns, shape.log_rows) = (args.int(1)? + 2, args.int(2)?);
                shape.log = Grid { size: [args.int(3)?, args.int(4)?], gap: [args.int(5)?, args.int(6)?] };
            }
            "setMessSpeed" => self.settings.set_pair("TextSpeed", args.or(1, -1)?, args.or(2, -1)?),
            "getMessSpeed" => return many(1, [self.settings.get("TextSpeed"), self.settings.usual("TextSpeed")]),
            "setAutoWait" => self.settings.set_pair("AutoWait", args.or(1, -1)?, args.or(2, -1)?),
            "getAutoWait" => return many(1, [self.settings.get("AutoWait"), self.settings.usual("AutoWait")]),
            "getMessLast" => return many(1, self.message.last()),
            "formatMess" => self.message.format(),
            "clearMess" | "clearMess2" => {
                let kept = self.stage.kept();
                self.message.turn(kept);
                self.message.clear();
            }
            "resetMess" => self.message.relay(),
            "setMessStr" => {
                let text = args.text(1)?;
                let pace = crate::message::Pace { moment: true, ..Default::default() };
                self.message.lay(&text, [0; 2], pace, self.modes.jump != 0, now, |_, _| Ok(()))?;
            }
            "preMessGosub" => self.before = label(args.text(1)?),
            "sufMessGosub" => self.after = label(args.text(1)?),
            "formatMessDraw" => self.message.begin(now),
            "setMessDraw" => {
                let more = self.modes.jump == 0 && self.appear();
                return one(1, more);
            }
            "endMessDraw" => self.message.finish(),
            "setFontFile" => {
                let (own, usual) = (args.text(1)?, args.text(2)?);
                if !usual.is_empty() {
                    self.settings.usual_font = usual;
                }
                let own = if own.is_empty() { self.settings.usual_font.clone() } else { own };
                self.settings.set_text("FontFile", own);
            }
            "setFontFileDefault" => self.settings.usual_font = args.text(1)?,
            "getFontFile" => return one(1, self.settings.text("FontFile").to_vec()),
            "getFontFileDefault" => return one(1, self.settings.usual_font.clone()),
            "setFontStyle" => self.settings.set_pair("FontStyle", args.or(1, -1)?, args.or(2, -1)?),
            "setFontStyleDefault" => {
                let own = self.settings.get("FontStyle");
                self.settings.set_pair("FontStyle", own, args.int(1)?);
            }
            "getFontStyle" => return one(1, self.settings.get("FontStyle")),
            "getFontStyleDefault" => return one(1, self.settings.usual("FontStyle")),
            "setFontColor" => self.settings.set_pair("FontColor1", args.or(1, -1)?, args.or(2, -1)?),
            "setFontColor2" => self.settings.set_pair("FontColor2", args.or(1, -1)?, args.or(2, -1)?),
            "setFontColor3" => self.settings.set_pair("FontColor3", args.or(1, -1)?, args.or(2, -1)?),
            // One face is all the engine draws with.
            "getFontListNum" => return one(2, 1),
            "getFontListStr" => return one(2, "ＭＳ ゴシック"),
            "getAlreadyReadFlag" => return many(1, [0, 0]),
            "getAlreadyRead" => return one(1, self.known),
            "getPage" => return one(1, self.message.wait == crate::message::wait::PAGE),
            "setWindowVisible" => self.stage.visible = args.int(1)?,
            "getWindowVisible" => return one(1, self.stage.visible),

            // Going on by itself.
            "setAuto" => self.set_auto(args.int(1)?),
            "setSkip" => self.set_skip(args.int(1)?),
            "setJump" => self.set_jump(),
            "stopMode" => self.stop_mode(),
            "getMode" => return one(1, self.mode()),
            "getSkip" => return one(1, i32::from(self.modes.skip) | i32::from(self.modes.fast) << 1),
            "setPosition" => self.modes.ready = args.on(1)?,

            // What was said.
            "setLog" => {
                let at = self.position();
                let (pushed, flag) = (self.saves.count(), self.message.flag);
                let (text, lines, more) = (args.text(1)?, args.int(2)?, args.on(3)?);
                self.target = None;
                let page = self.message.page();
                if more {
                    page.text.extend(text);
                } else {
                    page.text = text;
                }
                (page.lines, page.at, page.pushed, page.flag) = (lines, at, pushed, flag);
            }
            "getLog" => {
                let page = self.message.past(args.int(1)?);
                let (text, lines) = page.map_or((vec![], 0), |page| (page.text.clone(), page.lines));
                let mut values = vec![Value::Text(text)];
                if args.len() > 2 {
                    values.push(lines.into());
                }
                return Ok(Reply::Out(2, values));
            }
            "getLogLine" => return one(2, self.message.past(args.int(1)?).map_or(0, |page| page.lines)),
            "getSaveLog" => return one(2, self.message.past(args.int(1)?).map_or(0, |page| page.flag)),
            "getLogCount" => return one(1, self.message.count),
            "setSaveFlag" => self.message.flag = args.int(1)?,
            "setTagLog" => self.message.page().tag = args.text(1)?,
            "getTagLog" => return one(2, self.message.past(args.int(1)?).map_or_else(Vec::new, |page| page.tag.clone())),

            // The window and the settings.
            "getGameName" => return one(1, self.text("GameName")),
            "setWindowText" => {
                let text = decode(&args.text(1)?);
                self.out.ui.push(serde_json::json!({"op": "set_title", "text": text}));
            }
            "setWallPaper" => self.settings.set_text("WallPaper", args.text(1)?),
            "getWallPaper" => return one(1, self.settings.text("WallPaper").to_vec()),
            "setCursor" => self.settings.set_text("CursorFile", args.text(1)?),
            "getCursor" => return one(1, self.settings.text("CursorFile").to_vec()),
            "setConfirmDialog" => self.settings.set(Settings::question(args.int(2)?), args.int(1)?),
            "getConfirmDialog" => return one(2, self.settings.get(Settings::question(args.int(1)?))),
            "setFullScreen" => {
                let on = args.int(1)?;
                if self.settings.get("FullScreen") != on {
                    self.settings.set("FullScreen", on);
                    self.out.ui.push(serde_json::json!({"op": "set_fullscreen", "enabled": on != 0}));
                }
            }
            "getFullScreen" => return one(1, self.settings.get("FullScreen")),
            "setScreenAspect" => self.settings.set("ScreenAspect", args.int(1)?),
            "getScreenAspect" => return one(1, self.settings.get("ScreenAspect")),
            // The picture always keeps its shape here.
            "getScreenAspect2" => return one(1, 0),
            "setBgmMinMax" => {
                self.settings.set("BgmMax", args.int(1)?);
                self.settings.set("BgmMin", args.int(2)?);
            }
            "loadSetting" => self.load_settings()?,
            "loadInitialization" => {}
            "saveSetting" => self.save_settings(),
            "saveAlready" => self.save_already(),

            // States.
            "makeSave" => self.make_save(),
            "clearSave" => self.saves.current = None,
            "pushSave" => self.push_save(args.int(1)?, &label(args.text(2)?))?,
            "saveSave" => self.save_save(args.int(1)?, args.or(2, 1)?)?,
            "saveGame" => {
                self.make_save();
                self.save_save(args.int(1)?, 1)?;
            }
            "loadSave" => self.load_save(args.int(1)?, args.or(2, 1)?)?,
            "popSave" => self.pop_save(args.int(1)?)?,
            "setSaveText" => self.saves.comment = args.text(1)?,
            "getSaveText" => return one(1, self.saves.comment.clone()),
            "loadSaveText" => return one(3, self.save_text(args.int(1)?, args.or(2, 1)?)),
            "existSave" => return one(3, self.store.time(&self.save_name(args.int(1)?, args.or(2, 1)?)).is_some()),
            "deleteSave" => {
                let name = self.save_name(args.int(1)?, args.or(2, 1)?);
                return one(3, self.store.remove(&name));
            }
            "getSaveTime" => {
                let time = self.store.time(&self.save_name(args.int(1)?, args.or(2, 1)?));
                let text = time.map(|time| {
                    let [y, mo, d, h, mi, s] = self.date(time);
                    format!("{y:04}/{mo:02}/{d:02} {h:02}:{mi:02}:{s:02}").into_bytes()
                });
                return one(3, text.unwrap_or_default());
            }
            "getSaveNew" => {
                let (from, to, kind) = (args.int(1)?, args.int(2)?, args.or(3, 1)?);
                let times = (from.max(0)..=to.min(9999)).filter_map(|n| Some((self.store.time(&self.save_name(n, kind))?, -n)));
                return one(4, times.max().map_or(-1, |(_, n)| -n));
            }
            "setSaveProtect" => {
                if let Some(own) = usize::try_from(args.int(1)?).ok().and_then(|n| self.saves.locked.get_mut(n)) {
                    *own = match args.int(2)? {
                        0 => false,
                        1 => true,
                        _ => !*own,
                    };
                }
            }
            "getSaveProtect" => {
                let own = usize::try_from(args.int(1)?).ok().and_then(|n| self.saves.locked.get(n));
                return one(2, own.copied().unwrap_or(false));
            }

            // Questions and other programs.
            "confirm" | "inform" => {
                let answer = match &self.question {
                    None => {
                        let text = decode(&args.text(1)?);
                        self.question = Some(Question { text, asks: name == "confirm", shown: false, answer: None });
                        return Err(Halt::Wait);
                    }
                    Some(question) => question.answer.ok_or(Halt::Wait)?,
                };
                self.question = None;
                if name == "confirm" {
                    return one(2, if answer { 6 } else { 7 });
                }
            }
            "shellExecute" => {
                let what = decode(&args.text(1)?);
                if what.starts_with("http://") || what.starts_with("https://") {
                    self.out.addresses.push(what);
                    return one(3, 33);
                }
                log::warn!("Whale: {what} is not started");
                return one(3, 2);
            }
            "setClipboard" => self.out.clipboard = Some(decode(&args.text(1)?)),
            "findText" | "loadLibrary" | "cacheClear" | "theora_create" | "regexp_create" => {}
            "isNetworkAlive" | "liveUnity" | "getWin64" => return one(1, 0),
            "getProtectCheck" => return one(1, 1),
            "getEditorName" | "getEditorPath" => return one(1, vec![]),
            "getArg" => return one(2, vec![]),
            "fileDownload" => return one(2, vec![]),
            "executeUnity" | "releaseUnity" => bail_with("Unity parts of a game are not supported")?,

            // Files.
            "getCurrentDirectory" | "getExecutableDirectory" => return one(1, "./"),
            "getParentFolderName" => return one(2, path_parts(&args.text(1)?)[0].to_vec()),
            "getBaseName" => return one(2, path_parts(&args.text(1)?)[1].to_vec()),
            "getExtensionName" => return one(2, path_parts(&args.text(1)?)[2].to_vec()),
            "getFileName" => {
                let path = args.text(1)?;
                let folder = path_parts(&path)[0].len();
                let from = if folder == 0 && !matches!(path.first(), Some(b'/' | b'\\')) { 0 } else { folder + 1 };
                return one(2, path[from..].to_vec());
            }
            "existFile" | "existFile2" => return one(2, self.has_file(&args.text(1)?)?),
            "deleteFile" => {
                let name = args.text(1)?;
                return one(2, self.delete_file(&name));
            }
            "copyFile" | "moveFile" => {
                let (from, to) = (args.text(1)?, args.text(2)?);
                return one(3, self.copy_file(&from, &to, name == "moveFile"));
            }
            "loadFile" => {
                let bytes = self.bytes(&args.text(1)?)?;
                return one(2, bytes.map_or_else(Vec::new, |bytes| bytes.to_vec()));
            }
            "saveFile" => {
                let (name, more, text) = (args.text(1)?, args.on(2)?, args.text(3)?);
                let mut whole = if more { self.saved(&name) } else { vec![] };
                whole.extend(text);
                self.put_file(&name, whole);
            }
            "setFileList" => {
                self.list_files(&args.text(1)?, &args.text(2)?);
                return one(4, self.found.len() as i32);
            }
            "getFileList" => {
                let own = usize::try_from(args.int(2)?).ok().and_then(|n| self.found.get(n));
                return one(1, own.cloned().unwrap_or_default());
            }
            "splitU" => {
                let parts = crate::text::split(&args.text(1)?, &args.text(2)?);
                return Ok(Reply::Out(3, parts.into_iter().map(Value::Text).collect()));
            }
            "lookahead_set" | "lookahead_stop" | "lookahead" | "lookahead2" => {}
            "img_gixy" => {
                let sheet = self.files.sheet(crate::image::Want::plain(&args.text(1)?))?;
                return many(2, sheet.map_or([0; 2], |sheet| sheet.offset));
            }

            // Time.
            "getLocalTime" => return many(1, self.date(self.unix_ms())),
            "getWeek" => {
                let [year, month, day] = [args.int(1)?, args.int(2)?, args.int(3)?];
                let small = |n: i32| u8::try_from(n).unwrap_or(0);
                return one(4, civil_weekday(year, small(month), small(day)).map_or(0, i32::from));
            }
            "getStartTime" => return one(1, self.begun as i32),
            "timeGetTime" => return one(1, now as i32),
            "getTimer" => return one(1, (now - self.begun) as i32),
            "getTotalTime" => return one(1, self.played() as i32),

            // What the player does.
            "setCursorPos" => {
                let at = [args.int(1)?, args.int(2)?];
                self.input.warp = Some(at);
                self.input.at = at;
            }
            "getCursorPos" => return many(1, self.input.at),
            "getPushKey" => return one(2, self.input.held(args.int(1)?)),
            "setBtn" => {
                let (id, sprite, flags) = (args.int(1)?, args.int(2)?, args.int(3)?);
                self.input.set(id, sprite, flags & 0xff, flags >> 8 & 15);
            }
            "setBtnRect" => {
                let rect = [args.int(2)?, args.int(4)?, args.int(3)?, args.int(5)?];
                if let Some(own) = self.input.buttons.get_mut(&args.int(1)?) {
                    own.rect = Some(rect);
                }
            }
            "setBtnTool" => {
                let hint = args.text(2)?;
                if let Some(own) = self.input.buttons.get_mut(&args.int(1)?) {
                    own.hint = hint;
                }
            }
            "getBtn" => return one(2, self.input.sprite_of(args.int(1)?)),
            "eraseBtn" => self.input.erase(args.int(1)?),
            "clearBtn" => {
                self.input.buttons.clear();
                self.input.now = -1;
            }
            "getBtnNow" => return one(1, self.input.now),
            "setBtnNow" => self.input.now = args.int(1)?,
            "eventWait" | "eventWaitDD" => return Ok(Self::event(self.wait_event(false)?, name == "eventWaitDD")),
            "eventWaitPT" | "eventWaitPD" => return Ok(Self::event(self.wait_event(true)?, name == "eventWaitPD")),

            // Other languages.
            "funcSqu" | "funcLua" => {
                self.screens.define(decode(&args.text(1)?), args.int(2)?, name == "funcLua");
            }
            "loadSqu" | "loadLua" => {
                if self.screens.finished().is_none() {
                    self.screens.load(args.text(1)?, name == "loadLua");
                    self.stop = crate::world::Stop::Squirrel;
                    return Err(Halt::Wait);
                }
            }
            "fileJump" => {
                let (name, line) = (args.text(1)?, args.int(2)?);
                let hash = crysirror_formats_arc::whale_hash(&name);
                let script = self.script_of(hash)?;
                self.flow.restart((script, (line - 1).max(0) as usize));
                self.moved = true;
            }
            _ => bail_with(&format!("there is no command {name}"))?,
        }
        DONE
    }
    fn event(event: [i32; 3], dropped: bool) -> Reply {
        let mut values: Vec<Value> = event.into_iter().map(Value::from).collect();
        if dropped {
            values.push(Value::Text(vec![]));
        }
        Reply::Out(1, values)
    }
    /// Seconds played, those of earlier times included.
    /// Pictures in a sheet: rows but one, and columns but one times sixteen.
    /// The older build counts the rows.
    fn cells(&self, n: i32) -> i32 {
        if self.old { (n - 1).max(0) } else { n }
    }
    pub fn played(&self) -> u64 {
        self.settings.played + (self.now - self.begun) / 1000
    }
    fn list_files(&mut self, folder: &[u8], pattern: &[u8]) {
        let folder = decode(folder).replace('\\', "/");
        let folder = folder.trim_start_matches("./").trim_end_matches('/').to_owned();
        let ending = decode(pattern).rsplit('*').next().unwrap_or_default().to_ascii_lowercase();
        let mut names = std::collections::BTreeSet::new();
        for name in self.store.written.names() {
            if let Some(rest) = name.strip_prefix(&folder.to_ascii_lowercase())
                && let Some(rest) = rest.strip_prefix('/')
                && !rest.contains('/')
            {
                names.insert(rest.to_owned());
            }
        }
        if let Ok(own) = self.files.names.storage.list(crysirror_core::path::Mount::Asset, &folder) {
            names.extend(own);
        }
        self.found = names.iter().filter(|name| name.to_ascii_lowercase().ends_with(&ending)).map(|name| encode(name)).collect();
    }
    fn save_shot(&mut self, args: &Args) -> Answer {
        if self.modes.jump != 0 {
            return Ok(());
        }
        let ([width, height], rgba) = match &self.shot {
            Shot::None => {
                log::warn!("Whale: there is no picture to write");
                return Ok(());
            }
            Shot::Wanted(..) | Shot::Drawing => return Err(Halt::Wait),
            Shot::Ready(size, rgba) => (*size, rgba.clone()),
        };
        self.write_image(&args.text(1)?, width, height, rgba.to_vec(), args.int(2)?, args.int(4)?)?;
        Ok(())
    }
    fn write_image(&mut self, name: &[u8], width: u32, height: u32, rgba: Vec<u8>, kind: i32, level: i32) -> Result<()> {
        let surface = crysirror_image::ImageSurface { width, height, rgba };
        let bytes = match kind {
            1 => crysirror_image::encode_png(&surface)?,
            2 => crysirror_image::encode_jpeg(&surface, level.clamp(1, 100) as u8)?,
            _ => crysirror_image::layer_save::encode_tlg5(&surface.rgba, width, height, &[], |_| false)
                .context("the picture cannot be written")?,
        };
        self.put_file(name, bytes);
        Ok(())
    }

    fn sound(&mut self, name: &str, args: &Args) -> Answer<Reply> {
        if name == "sd_create" {
            return DONE;
        }
        let n = args.int(1)?;
        let film = n == 0 && self.films.first().is_some();
        let tune = |first: usize| -> Result<Tune> {
            Ok(Tune {
                fade: args.int(first)?,
                delay: args.int(first + 1)?,
                volume: args.int(first + 2)?,
                pan: args.int(first + 3)?,
                count: args.int(first + 4)?,
                start: args.int(first + 5)?,
            })
        };
        let sounds: &mut Sounds = &mut self.sounds;
        match name {
            "sd" => {
                sounds.load(n, args.text(2)?)?;
                sounds.play(n, tune(3)?)?;
            }
            "sd_load" => sounds.load(n, args.text(2)?)?,
            "sd_play" => {
                let tune = Tune {
                    fade: args.int(2)?,
                    delay: 0,
                    volume: args.int(3)?,
                    pan: args.int(4)?,
                    count: args.int(5)?,
                    start: args.int(6)?,
                };
                sounds.play(n, tune)?;
            }
            "sd_stop" => {
                if film {
                    let own: Vec<i32> = self.films.list.keys().copied().collect();
                    own.into_iter().for_each(|n| self.films.stop(n));
                } else {
                    sounds.stop(n, args.int(2)?, args.int(3)?)?;
                }
            }
            "sd_pause" => {
                let on = args.or(2, 1)? != 0;
                if film {
                    self.films.pause(on);
                } else {
                    sounds.pause(n, on)?;
                }
            }
            "sd_volume" => sounds.volume(n, args.int(2)?, args.int(3)?)?,
            "sd_volume2" => sounds.second(n, args.int(2)?, args.int(3)?)?,
            "sd_panpot" => sounds.pan(n, args.int(2)?, args.int(3)?)?,
            "sd_status" => return one(2, !film && !sounds.busy(n)),
            "sd_getFile" => return one(2, sounds.name(n).to_vec()),
            "sd_nowTime" | "sd_totalTime" => {
                let i = usize::from(name == "sd_totalTime");
                let times = match self.films.first().filter(|_| n == 0) {
                    Some(film) => [film.position as f64, film.duration as f64],
                    None => sounds.times(n)?,
                };
                return one(2, times[i] as i32);
            }
            "sd_nowSample" | "sd_totalSample" => {
                return one(2, sounds.samples(n)?[usize::from(name == "sd_totalSample")] as i32);
            }
            "sd_seekTime" | "sd_seekSample" => {
                if film {
                    self.films.seek(args.int(2)?.max(0) as u64);
                } else {
                    sounds.seek(n, args.number(2)?, name == "sd_seekSample")?;
                }
            }
            "sd_loopTime" | "sd_loopSample" => {
                sounds.repeat(n, [args.number(2)?, args.number(3)?], name == "sd_loopSample")?;
            }
            _ => bail_with(&format!("there is no command {name}"))?,
        }
        DONE
    }

    fn camera(&mut self, name: &str, args: &Args) -> Answer<Reply> {
        let (now, jump) = (self.now, self.modes.jump != 0);
        let stage = &mut self.stage;
        match name {
            "sc_qx" | "sc_qy" => {
                let quake = quake(args, 2, now, jump)?;
                stage.quake_all(usize::from(name == "sc_qy"), args.int(1)?, quake);
            }
            "sc_x" | "sc_y" | "sc_w" | "sc_h" => {
                let axis = ["sc_x", "sc_y", "sc_w", "sc_h"].iter().position(|own| *own == name).unwrap_or(0);
                stage.aim(axis, args.int(1)?, args.int(2)?, args.int(3)?, args.int(4)?);
            }
            "sc_xy" | "sc_wh" => {
                let first = if name == "sc_xy" { 0 } else { 2 };
                let (time, ease, delay) = (args.int(3)?, args.int(4)?, args.int(5)?);
                stage.aim(first, args.int(1)?, time, ease, delay);
                stage.aim(first + 1, args.int(2)?, time, ease, delay);
            }
            // Blurs what moves; the picture is sharp here.
            _ => {}
        }
        DONE
    }

    /// Values of a movement for several channels.
    fn move_sprite(&mut self, args: &Args, channels: &[(usize, f64)], side: usize) -> Answer<Reply> {
        let n = args.int(1)?;
        let late = usize::from(self.build == Build::Late);
        let rest = 2 + channels.len() + side;
        let side = if side > 0 { args.int(rest - 1)? } else { 0 };
        let how = Move {
            to: 0.0,
            time: args.int(rest)?,
            late: if late > 0 { args.int(rest + 1)? } else { 0 },
            ease: args.int(rest + 1 + late)?,
            flags: args.int(rest + 2 + late)?,
        };
        for (i, (channel, factor)) in channels.iter().enumerate() {
            let to = args.number(2 + i)? * factor;
            if let Err(error) = self.stage.animate(n, *channel, side, Move { to, ..how }) {
                log::debug!("Whale: {error:#}");
            }
        }
        DONE
    }
    fn sprites(&mut self, name: &str, args: &Args) -> Answer<Reply> {
        const PERCENT: f64 = 0.01;
        let movement: Option<(&[(usize, f64)], usize)> = match name {
            "sp_ax" => Some((&[(c::X, 1.0)], 0)),
            "sp_ay" => Some((&[(c::Y, 1.0)], 0)),
            "sp_axy" => Some((&[(c::X, 1.0), (c::Y, 1.0)], 0)),
            "sp_aa" => Some((&[(c::A, 1.0)], 0)),
            "sp_axya" => Some((&[(c::X, 1.0), (c::Y, 1.0), (c::A, 1.0)], 0)),
            "sp_aw" => Some((&[(c::W, PERCENT)], 0)),
            "sp_ah" => Some((&[(c::H, PERCENT)], 0)),
            "sp_awh" => Some((&[(c::W, PERCENT), (c::H, PERCENT)], 0)),
            "sp_arx" => Some((&[(c::RX, 1.0)], 0)),
            "sp_ary" => Some((&[(c::RY, 1.0)], 0)),
            "sp_arz" => Some((&[(c::RZ, -1.0)], 0)),
            "sp_arxyz" => Some((&[(c::RX, 1.0), (c::RY, 1.0), (c::RZ, -1.0)], 0)),
            "sp_al" => Some((&[(c::CELL, 1.0)], 0)),
            "sp_ac" => Some((&[(c::COLOR, 1.0)], 0)),
            "sp_am" => Some((&[(c::MASK, 1.0)], 1)),
            _ => None,
        };
        if let Some((channels, side)) = movement {
            return self.move_sprite(args, channels, side);
        }
        let ends: Option<&[usize]> = match name {
            "sp_ae" => Some(&[c::X, c::Y, c::W, c::H, c::RX, c::RY, c::RZ, c::A, c::CELL, c::COLOR, c::MASK, c::IMAGE]),
            "sp_aex" => Some(&[c::X]),
            "sp_aey" => Some(&[c::Y]),
            "sp_aexy" => Some(&[c::X, c::Y]),
            "sp_aew" => Some(&[c::W]),
            "sp_aeh" => Some(&[c::H]),
            "sp_aewh" => Some(&[c::W, c::H]),
            "sp_aerx" => Some(&[c::RX]),
            "sp_aery" => Some(&[c::RY]),
            "sp_aerz" => Some(&[c::RZ]),
            "sp_aerxyz" => Some(&[c::RX, c::RY, c::RZ]),
            "sp_aea" => Some(&[c::A]),
            "sp_ael" => Some(&[c::CELL]),
            "sp_aec" => Some(&[c::COLOR]),
            "sp_aem" => Some(&[c::MASK]),
            "sp_aes" => Some(&[c::IMAGE]),
            _ => None,
        };
        let n = args.int(1)?;
        if let Some(channels) = ends {
            channels.iter().for_each(|channel| self.stage.end(n, *channel));
            return DONE;
        }
        let jump = self.modes.jump != 0;
        let mut set = |values: &[(usize, f64)]| soft(values.iter().try_for_each(|(i, v)| self.stage.set(n, *i, *v)));
        match name {
            // Values.
            "sp_x" => return set(&[(c::X, args.number(2)?)]),
            "sp_y" => return set(&[(c::Y, args.number(2)?)]),
            "sp_xy" => return set(&[(c::X, args.number(2)?), (c::Y, args.number(3)?)]),
            "sp_a" => return set(&[(c::A, args.number(2)?.clamp(0.0, 255.0))]),
            "sp_w" => return set(&[(c::W, args.number(2)? * PERCENT)]),
            "sp_h" => return set(&[(c::H, args.number(2)? * PERCENT)]),
            "sp_wh" => return set(&[(c::W, args.number(2)? * PERCENT), (c::H, args.number(3)? * PERCENT)]),
            "sp_rx" => return set(&[(c::RX, args.number(2)?)]),
            "sp_ry" => return set(&[(c::RY, args.number(2)?)]),
            "sp_rz" => return set(&[(c::RZ, -args.number(2)?)]),
            "sp_rxyz" => return set(&[(c::RX, args.number(2)?), (c::RY, args.number(3)?), (c::RZ, -args.number(4)?)]),
            "sp_l" => return set(&[(c::CELL, args.number(2)?)]),
            "sp_b" => {
                let blend = args.int(2)?;
                return soft(self.stage.change(n, |props| props.blend = blend));
            }
            "sp_cxy" => {
                let centre = [args.int(2)?, args.int(3)?];
                return soft(self.stage.change(n, |props| props.centre = centre));
            }
            "sp_c" => {
                let (op, color) = (args.int(2)?, args.int(3)? as u32);
                return soft(self.stage.change(n, |props| (props.op, props.color) = (op, color)));
            }
            "sp_o" => {
                let order = args.int(2)?;
                if let Some(own) = self.stage.sprites.get_mut(&n) {
                    own.order = order;
                }
            }
            "sp_ox" => {
                let (to, order) = (args.int(2)?, args.int(3)?);
                self.stage.sprites.range_mut(n..=to.max(n)).for_each(|(_, own)| own.order = order);
            }
            "sp_g" => {
                let parent = args.int(2)?;
                if let Some(own) = self.stage.sprites.get_mut(&n) {
                    own.parent = parent;
                }
            }
            "sp_d" => self.stage.doom(n),
            "sp_dx" => {
                let to = args.int(2)?.min(999);
                (n.max(0)..=to).for_each(|n| self.stage.doom(n));
            }
            "sp_ref" => {
                let gone = self.stage.commit_one(n);
                self.gone(gone);
            }
            "sp_qx" | "sp_qy" => {
                let quake = quake(args, 2, self.now, jump)?;
                return soft(self.stage.quake(n, usize::from(name == "sp_qy"), quake));
            }

            // Pictures.
            "sp" => {
                let (name, layer, cells) = (args.text(2)?, args.int(3)?, self.cells(args.int(4)?));
                self.films.close(n);
                self.stage.picture(&mut self.files, n, &name, layer, cells, None)?;
            }
            "sp_cut" => {
                let cut = [args.int(5)?, args.int(6)?, args.int(7)?, args.int(8)?];
                let (name, layer, cells) = (args.text(2)?, args.int(3)?, self.cells(args.int(4)?));
                self.films.close(n);
                self.stage.picture(&mut self.files, n, &name, layer, cells, Some(cut))?;
            }
            "sp_st" => {
                let (name, layer, size) = (args.text(2)?, args.int(3)?, [args.int(4)?, args.int(5)?]);
                self.stage.stand(&mut self.files, n, &name, layer, size, args.int(6)?, args.int(7)?)?;
            }
            "sp_mask" => {
                if self.stage.exists(n) == 0 {
                    return DONE;
                }
                let at = [args.int(6)?, args.int(7)?];
                let (name, side, level, soft) = (args.text(2)?, args.int(3)?, args.int(4)?, args.int(5)?);
                // The third argument turns it round, the fourth is how far it goes.
                self.stage.mask(&mut self.files, n, &name, side, level, soft, at)?;
            }
            "spg" => {
                self.films.close(n);
                self.stage.show(n, Body::Group([args.int(2)?.max(1), args.int(3)?.max(1)]), args.int(4)?, 0, b"")?;
            }
            "sp_ani" => self.play_film(args)?,
            "sp_reload" => self.stage.reload(&mut self.files, n)?,
            "sp_neg" | "sp_gray" | "sp_rot" | "sp_bc" | "sp_color" | "sp_hsl" | "sp_blur" | "sp_mosaic" => {
                number(n)?;
                let [a, b, d] = [args.int(2)?, args.int(3)?, args.int(4)?];
                let filter = self.stage.filters.entry(n).or_default();
                match name {
                    "sp_neg" => filter.negative = a != 0,
                    "sp_gray" => filter.gray = a != 0,
                    "sp_rot" => filter.turn = a,
                    "sp_bc" => filter.contrast = [a, b],
                    "sp_color" => filter.color = [a, b, d],
                    "sp_hsl" => filter.hsl = [a, b, d],
                    "sp_blur" => filter.blur = [a, b],
                    _ => filter.mosaic = [a, b],
                }
            }
            "sp_sv" => {
                let Ok(props) = self.stage.seen(n) else { return DONE };
                let Body::Sheet(sheet) = &props.body else { return DONE };
                let [w, h] = sheet.pixels;
                let image = sheet.copy([w, h], [(0, w), (0, h)]);
                self.write_image(&args.text(2)?, image.width, image.height, image.rgba, args.int(3)?, args.int(5)?)?;
            }

            // Texts.
            "ssp_set" => {
                let colors = [args.int(4)?, args.int(5)?, args.int(6)?];
                (self.label_font, self.label) = (args.text(1)?, (args.int(2)?, Style { bits: args.int(3)?, colors }));
            }
            "ssp" => {
                self.films.close(n);
                let label = self.label(args.text(2)?, 0);
                self.write(n, label, args.int(3)?)?;
            }
            "logsp" => {
                self.films.close(n);
                let text = args.text(2)?;
                let rows = match args.int(4)? {
                    0 => 1 + text.iter().filter(|b| **b == letters::BREAK || **b == b'\n').count() as i32,
                    rows => rows,
                };
                let label = self.label(text, rows);
                self.write(n, label, args.int(3)?)?;
            }
            "ssp_draw" => {
                let (text, at) = (args.text(2)?, [args.int(3)?, args.int(4)?]);
                self.write_over(n, &text, at)?;
            }
            "ssp_reset" | "logsp_reset" => self.rewrite(n)?,
            "getImgLog" => self.show_past(n, args.int(2)?)?,

            "spbtn" => {
                let own = args.int(2)?;
                self.input.set(own & 0xff, n, own >> 8 & 0xff, own >> 16 & 15);
            }

            // Queries.
            "sp_exist" => return one(2, self.stage.exists(n)),
            "sp_alv" => {
                let to = args.int(2)?.min(999);
                let all = (n.max(0)..=to).fold(0, |all, n| all | self.stage.moving(n) | i32::from(self.films.running(n)) << 12);
                return one(3, all);
            }
            _ => return self.ask_sprite(name, n, args),
        }
        DONE
    }
    fn ask_sprite(&mut self, name: &str, n: i32, args: &Args) -> Answer<Reply> {
        let stage = &self.stage;
        let Ok(props) = stage.seen(n) else {
            log::debug!("Whale {}: {name} asks for sprite {n}, which is not there", self.whereabouts());
            return match name {
                "sp_gn" | "sp_gm" => one(2, vec![]),
                "sp_gxy" => many(4, [0; 2]),
                "sp_gowh" => many(2, [0; 6]),
                "sp_gixy" | "sp_giwh" | "sp_gsz" | "sp_gwh" => many(2, [0; 2]),
                _ => one(2, 0),
            };
        };
        let target = |channel: usize| stage.target(n, channel).unwrap_or(0.0);
        let percent = |channel: usize| (target(channel) * 100.0 + 0.5).floor() as i32;
        let own = &stage.sprites[&n];
        match name {
            "sp_gsz" => many(2, stage.cell_size(props).map(|n| n as i32)),
            "sp_giwh" => many(2, props.body.size(stage.scale)),
            "sp_gixy" => many(2, props.body.offset(stage.scale)),
            "sp_gowh" => {
                let size = props.body.size(stage.scale);
                let offset = props.body.offset(stage.scale);
                many(2, [offset[0], offset[1], 0, 0, size[0], size[1]])
            }
            "sp_gxy" => {
                let size = stage.cell_size(props);
                let by = [c::W, c::H].map(|i| props.v[i].abs());
                let to = [args.int(2)?, args.int(3)?];
                let at = [0, 1].map(|i| {
                    let half = (size[i] * by[i]) as i32 >> 1;
                    (target(i) + 0.5).floor() as i32 - half * props.centre[i] + half * to[i]
                });
                many(4, at)
            }
            "sp_ga" => one(2, target(c::A) as i32),
            "sp_gwh" => many(2, [percent(c::W), percent(c::H)]),
            "sp_grz" => one(2, -target(c::RZ) as i32),
            "sp_gb" => one(2, props.blend),
            "sp_go" => one(2, own.order),
            "sp_gg" => one(2, own.parent),
            "sp_gcl" => one(2, props.cells + i32::from(self.old && props.cells > 0)),
            "sp_gl" => one(2, target(c::CELL) as i32),
            "sp_gn" => one(2, own.name.clone()),
            "sp_gm" => one(2, own.masked.as_ref().map_or_else(Vec::new, |(name, _)| name.clone())),
            _ => {
                bail_with(&format!("there is no command {name}"))?;
                DONE
            }
        }
    }

    // Texts as pictures.

    /// A text with the present style; one with rows stands in the log's grid.
    fn label(&self, text: Vec<u8>, rows: i32) -> Label {
        let (size, style) = self.label;
        let shape = &self.message.shape;
        if rows == 0 {
            return Label { text, size, style, rows, columns: 0, gap: [0; 2] };
        }
        Label { text, size, style, rows, columns: shape.log_columns, gap: shape.log.gap }
    }
    fn write(&mut self, n: i32, label: Label, layer: i32) -> Result<()> {
        let body = if self.modes.jump != 0 { Body::Empty([1; 2]) } else { self.lettered(&label) };
        self.stage.show(n, body, layer, 0, b"")?;
        if let Some(own) = self.stage.sprites.get_mut(&n) {
            own.text = Some(label);
        }
        Ok(())
    }
    fn lettered(&self, label: &Label) -> Body {
        let grid = Grid { size: [label.size; 2], gap: label.gap };
        let step = grid.step();
        let size = if label.rows == 0 {
            [(letters::columns(&label.text) * step[0] >> 1) + 5, step[1] + 5]
        } else {
            [label.columns * step[0] + 5, label.rows * step[1] + 5]
        };
        let glyphs = letters::lay(&label.text, grid);
        let layers = self.pen.draw(&glyphs, [0.0; 2], size.map(f64::from), self.stage.scale, label.style, |_| 255);
        let pixels = size.map(|n| ((f64::from(n) * self.stage.scale).round() as i32).max(1));
        Body::Drawn { pixels, layers: Arc::new(layers) }
    }
    /// Writes on the picture a sprite has.
    fn write_over(&mut self, n: i32, text: &[u8], at: [i32; 2]) -> Result<()> {
        if self.modes.jump != 0 {
            return Ok(());
        }
        let (size, style) = self.label;
        let Ok(props) = self.stage.seen(n) else { return Ok(()) };
        let (body, layer, cells) = (props.body.clone(), props.layer, props.cells);
        let grid = Grid { size: [size; 2], gap: [0; 2] };
        let extent = [letters::columns(text) * size / 2 + 5, size + 5].map(f64::from);
        let scale = self.stage.scale;
        let own = self.pen.draw(&letters::lay(text, grid), at.map(f64::from), extent, scale, style, |_| 255);
        let pixels = body.size(scale).map(|n| (f64::from(n) * scale).round() as i32);
        let layers = match body {
            Body::Drawn { layers, .. } => Arc::new(layers.iter().cloned().chain(own).collect()),
            Body::Sheet(sheet) => {
                self.stage.show(n, Body::Lettered { pixels, under: sheet, layers: Arc::new(own) }, layer, cells, b"")?;
                return Ok(());
            }
            Body::Lettered { under, layers, .. } => {
                let layers = Arc::new(layers.iter().cloned().chain(own).collect());
                self.stage.show(n, Body::Lettered { pixels, under, layers }, layer, cells, b"")?;
                return Ok(());
            }
            _ => Arc::new(own),
        };
        self.stage.show(n, Body::Drawn { pixels, layers }, layer, cells, b"")
    }
    /// Writes a text again with the present font.
    fn rewrite(&mut self, n: i32) -> Result<()> {
        let Some(own) = self.stage.sprites.get(&n) else { return Ok(()) };
        let (Some(label), Some(props)) = (own.text.clone(), own.seen()) else { return Ok(()) };
        self.write(n, label, props.layer)
    }
    /// The picture of the story some pages ago.
    fn show_past(&mut self, n: i32, page: i32) -> Answer {
        let Some(kept) = self.message.past(page).map(|page| page.sprites.clone()) else { return Ok(()) };
        if kept.is_empty() {
            return Ok(());
        }
        let mut scene = vec![];
        let mut waits = false;
        for own in kept {
            match self.files.sheet(own.want.clone()) {
                Ok(Some(sheet)) => scene.push((own, sheet)),
                Ok(None) => {}
                Err(Halt::Wait) => waits = true,
                Err(error) => return Err(error),
            }
        }
        if waits {
            return Err(Halt::Wait);
        }
        let pixels = self.stage.size.map(|n| (f64::from(n) * self.stage.scale) as i32 / 4);
        self.stage.show(n, Body::Past { pixels, scene: Arc::new(scene) }, 14, 0, b"")?;
        if let Some(own) = self.stage.sprites.get_mut(&n) {
            own.past = Some(page);
        }
        Ok(())
    }
    /// Gives a sprite its picture again, after the story was passed over or a
    /// state was loaded.
    pub fn redraw(&mut self, n: i32) -> Answer {
        let Some(own) = self.stage.sprites.get(&n) else { return Ok(()) };
        if own.text.is_some() {
            return self.redrawn(n, |own| Ok(own.rewrite(n)?));
        }
        if let Some(film) = own.film {
            let (name, layer) = (own.name.clone(), own.seen().map_or(0, |props| props.layer));
            let [count, once, rate] = film;
            let args = [n.into(), Value::Text(name), layer.into(), count.into(), once.into(), rate.into(), 0.into()];
            return self.redrawn(n, |own| own.play_film(&Args::values(args.into())));
        }
        self.stage.reload(&mut self.files, n)?;
        // A file that is gone leaves nothing to see.
        if let Some(own) = self.stage.sprites.get_mut(&n)
            && own.seen().is_some_and(|props| matches!(props.body, Body::Empty(_)))
        {
            own.name.clear();
        }
        Ok(())
    }
    fn redrawn(&mut self, n: i32, draw: impl FnOnce(&mut Self) -> Answer) -> Answer {
        let before = self.stage.sprites.get(&n).map(|own| (own.order, own.parent));
        draw(self)?;
        if let (Some(own), Some(before)) = (self.stage.sprites.get_mut(&n), before) {
            (own.order, own.parent) = before;
        }
        Ok(())
    }
}

/// Labels are given with their star.
fn label(name: Vec<u8>) -> Vec<u8> {
    name.strip_prefix(b"*").map(<[u8]>::to_vec).unwrap_or(name)
}
fn bail_with(why: &str) -> Result<()> {
    bail!("{why}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_in_order_and_older_ones_lead_to_them() {
        assert!(NAMES.is_sorted());
        for (_, new, _) in OLDER {
            assert!(exists(new), "{new}");
        }
        let args = [b"%x".to_vec()];
        assert_eq!(known("sp.get.xy", true, &args), ("sp_gxy", Some(&[1, 4, 5, 2, 3][..])));
        assert_eq!(known("sp.xy", true, &args), ("sp_xy", None));
        assert_eq!(known("existFile", true, &[b"\"a\"".to_vec()]), ("existFile", None));
        assert_eq!(known("existFile", false, &args), ("existFile", None));
    }

    #[test]
    fn paths_fall_into_folder_name_and_ending() {
        let path = encode("表/背景.v2.tlg");
        assert_eq!(path_parts(&path).map(decode), ["表", "背景.v2", "tlg"]);
    }
}
