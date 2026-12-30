// SPDX-License-Identifier: MPL-2.0
//! The functions and classes the program gives its Squirrel scripts.
use super::{
    adv::{Command, Style},
    block::{self, TEXT_SIZE, Table, at, named, opt},
    flip::Turn,
    object::{Button, Object, Slider},
    scene::{Filter, Look},
    slots::Form,
    sound::{MUSIC, SOUND, SYSTEM, Tune, VOICE, VSOUND},
    text::{self, Area, swapped},
    world::{Request, World, task},
};
use crate::files::{Answer, Halt};
use anyhow::{Context, anyhow, bail};
use crysirror_core::service::buttons as b;
use crysirror_squirrel::{Argument, Export, Interpreter};
use serde_json::{Value as Json, json};

type Reply = Argument<'static>;

/// Who calls: the script and the task whose picture it adds to.
#[derive(Clone, Copy)]
pub(crate) struct Caller {
    pub vm: u32,
    pub task: u32,
}

const DATA: u32 = 1;
const OPTIONS: u32 = 2;
const SCREEN: u32 = 3;
const SURFACES: u32 = 4;
const SPRITES: u32 = 5;
const AUDIO: u32 = 6;
const INPUT: u32 = 7;
const UI: u32 = 8;
const STORY: u32 = 9;
const LOG: u32 = 10;
const SLOTS: u32 = 11;
const APP: u32 = 12;
const TASK: u32 = 13;
const CLOCK: u32 = 21;
const DOFILE: u32 = 22;
const RADIANS: u32 = 23;
const PRINT: u32 = 24;

/// Gives a new script its environment.
pub(crate) fn bind(script: &mut Interpreter) -> anyhow::Result<()> {
    let groups: [(&str, u32, &'static [&'static str]); 13] = [
        ("data", DATA, &DATA_METHODS),
        ("opt", OPTIONS, &OPTION_METHODS),
        ("screen", SCREEN, &["GetWidth", "GetHeight", "IsFlip", "Flip", "ScreenShot", "ScreenShotWhere"]),
        ("surface", SURFACES, &["Create", "Load", "Duplicate", "Release"]),
        ("sprite", SPRITES, &[
            "Create", "CreateBig", "CreateFrontBuffer", "CreateScreenShot", "Release", "Register", "Remove",
        ]),
        ("audio", AUDIO, &AUDIO_METHODS),
        ("input", INPUT, &INPUT_METHODS),
        ("ui", UI, &[
            "Release", "Register", "Remove", "CreateButton", "CreateToggleButton", "CreateThumbnailButton",
            "CreateSurfaceButton", "CreateSlider",
        ]),
        ("adv", STORY, &STORY_METHODS),
        ("log", LOG, &LOG_METHODS),
        ("saveload", SLOTS, &SLOT_METHODS),
        ("app", APP, &["Quit", "ChangeScreen", "OpenURL", "IsDebug", "DataLoad", "DataSave", "AudioRefreash"]),
        ("task", TASK, &[
            "Release", "End", "Push", "Pop", "Menu", "Movie", "Adv", "IsEvent", "GetID", "GetCallID",
        ]),
    ];
    for (name, ticket, methods) in groups {
        script.bind(name, Argument::Object { ticket, methods })?;
    }
    for (name, id) in [("clock", CLOCK), ("dofile", DOFILE), ("dec2rad", RADIANS), ("print", PRINT)] {
        script.bind(name, Argument::Host(id))?;
    }
    Ok(())
}

pub(crate) fn sprite(ticket: u32) -> Reply {
    Argument::Object { ticket, methods: &SPRITE_METHODS }
}

const DATA_METHODS: [&str; 49] = [
    "LoadTableData", "ReleaseTableData", "GetFlagGraphic", "SetFlagGraphic", "GetFlagScript", "GetFlagScriptAll",
    "SetFlagScript", "GetFlagSelect", "SetFlagSelect", "GetFlagEnding", "SetFlagEnding", "IsEndingArrival",
    "GetDynamicFlag", "SetDynamicFlag", "GetDynamicVar", "SetDynamicVar", "GetDynamicStr", "SetDynamicStr",
    "IsDynamicStr", "GetStaticFlag", "SetStaticFlag", "GetStaticVar", "SetStaticVar", "GetStaticStr", "SetStaticStr",
    "GetSaveDataPage", "GetSaveDataSlot", "SetSaveDataPos", "ExistSaveData", "GetThumbnailWidth",
    "GetThumbnailHeight", "SetThumbnailSize", "GetMenuBGMFile", "SetMenuBGMFile", "GetCGCharaNum", "SetCGCharaNum",
    "GetCGCharaPage", "SetCGCharaPage", "GetCGViewerFile", "SetCGViewerFile", "ClearCGViewerFile", "GetSceneCharaNum",
    "SetSceneCharaNum", "GetSceneCharaPage", "SetSceneCharaPage", "GetSceneScriptFile",
    "SetSceneScriptFile", "GetSceneScriptLabel", "SetSceneScriptLabel",
];
/// Settings that are on or off.
const SWITCHES: [(&str, &str, usize); 30] = [
    ("IsScreenMode", "SetScreenMode", opt::SCREEN),
    ("IsVirtualScreen", "SetVirtualScreen", opt::VIRTUAL),
    ("IsPassiveOperate", "SetPassiveOperate", opt::PASSIVE),
    ("IsEffectMode", "SetEffectMode", opt::EFFECTS),
    ("IsSkipUnRead", "SetSkipUnRead", opt::SKIP_UNREAD),
    ("IsKeepSkip", "SetKeepSkip", opt::KEEP_SKIP),
    ("IsKeepAuto", "SetKeepAuto", opt::KEEP_AUTO),
    ("IsTextFast", "SetTextFast", opt::TEXT_FAST),
    ("IsChangeText", "SetChangeText", opt::CHANGE_TEXT),
    ("IsChangeSelect", "SetChangeSelect", opt::CHANGE_SELECT),
    ("IsAskQSave", "SetAskQSave", opt::ASK_QUICK_SAVE),
    ("IsAskQLoad", "SetAskQLoad", opt::ASK_QUICK_LOAD),
    ("IsAskSave", "SetAskSave", opt::ASK_SAVE),
    ("IsAskLoad", "SetAskLoad", opt::ASK_LOAD),
    ("IsAskCopy", "SetAskCopy", opt::ASK_COPY),
    ("IsAskDelete", "SetAskDelete", opt::ASK_DELETE),
    ("IsAskOverWrite", "SetAskOverWrite", opt::ASK_OVERWRITE),
    ("IsAskMenu", "SetAskMenu", opt::ASK_MENU),
    ("IsAskQuit", "SetAskQuit", opt::ASK_QUIT),
    ("IsTextShadow", "SetTextShadow", opt::TEXT_SHADOW),
    ("IsTextEdge", "SetTextEdge", opt::TEXT_EDGE),
    ("IsUseMaster", "SetUseMaster", opt::USE),
    ("IsUseSystem", "SetUseSystem", opt::USE + 1),
    ("IsUseMusic", "SetUseMusic", opt::USE + 2),
    ("IsUseSound", "SetUseSound", opt::USE + 3),
    ("IsUseVSE", "SetUseVSE", opt::USE + 4),
    ("IsUseVoice", "SetUseVoice", opt::USE + 5),
    ("IsVoicePlayLoop", "SetVoicePlayLoop", opt::VOICE_LOOP),
    ("IsVoicePlayNext", "SetVoicePlayNext", opt::VOICE_NEXT),
    ("IsVoiceOffMan", "SetVoiceOffMan", opt::VOICE_OFF_MAN),
];
/// Settings that are numbers.
const NUMBERS: [(&str, &str, usize); 14] = [
    ("GetLastSelectPage", "SetLastSelectPage", opt::PAGE),
    ("GetLastSelectSlot", "SetLastSelectSlot", opt::SLOT),
    ("GetSpeedSkip", "SetSpeedSkip", opt::SPEED_SKIP),
    ("GetSpeedAuto", "SetSpeedAuto", opt::SPEED_AUTO),
    ("GetSpeedMessage", "SetSpeedMessage", opt::SPEED_TEXT),
    ("GetWindowOpacity", "SetWindowOpacity", opt::WINDOW_OPACITY),
    ("GetBacklogOpacity", "SetBacklogOpacity", opt::LOG_OPACITY),
    ("GetVolMaster", "SetVolMaster", opt::VOLUME),
    ("GetVolSystem", "SetVolSystem", opt::VOLUME + 4),
    ("GetVolMusic", "SetVolMusic", opt::VOLUME + 8),
    ("GetVolSound", "SetVolSound", opt::VOLUME + 12),
    ("GetVolVSE", "SetVolVSE", opt::VOLUME + 16),
    ("GetVolVoice", "SetVolVoice", opt::VOLUME + 20),
    ("GetVolVcOnMus", "SetVolVcOnMus", opt::VOICE_ON_MUSIC),
];
const OPTION_METHODS: [&str; 96] = {
    let mut names = [""; 96];
    let first = ["Init", "Save", "GetFontName", "SetFontName", "IsUseChara", "SetUseChara", "GetVolChara", "SetVolChara"];
    let mut at = 0;
    while at < 8 {
        names[at] = first[at];
        at += 1;
    }
    let mut i = 0;
    while i < 30 {
        (names[8 + 2 * i], names[9 + 2 * i]) = (SWITCHES[i].0, SWITCHES[i].1);
        i += 1;
    }
    i = 0;
    while i < 14 {
        (names[68 + 2 * i], names[69 + 2 * i]) = (NUMBERS[i].0, NUMBERS[i].1);
        i += 1;
    }
    names
};
const AUDIO_METHODS: [&str; 25] = [
    "Play", "Stop", "Fade", "Pause", "Resume", "Refresh", "IsPlay", "RefreshMusic", "RefreshSound", "RefreshVSE",
    "RefreshVoice", "RefreshAll", "SysLoadPlay", "SysLoad", "SysPlay", "SysStop", "SysStopFade", "SysVolume",
    "IsSysPlay", "TestPlaySystem", "TestPlayMusic", "TestPlaySound", "TestPlayVSE", "TestPlayVoice", "TestPlayChara",
];
const INPUT_METHODS: [&str; 27] = [
    "Poll", "Reset", "IsASyncDown", "IsASyncUp", "IsDown", "IsUp", "IsPush", "IsPull", "IsDownL", "IsUpL", "IsPushL",
    "IsPullL", "IsClickL", "IsDownR", "IsUpR", "IsPushR", "IsPullR", "IsClickR", "GetX", "GetY", "GetZ", "GetMoveX",
    "GetMoveY", "GetMoveZ", "IsMoveXY", "IsMoveZ", "IsMoveXYZ",
];
const STORY_METHODS: [&str; 22] = [
    "RegisterWindowSetting", "RegisterNameSetting", "RegisterTextSetting", "RegisterTextFaceSetting",
    "RegisterClickIcon", "RegisterSelectButtonText", "EventSelectButtonSelected", "IsNormal", "IsAuto", "IsSkip",
    "IsLoad", "IsScene", "RequestExit", "RequestSetting", "RequestQSave", "RequestQLoad", "RequestSave", "RequestLoad",
    "RequestLog", "RequestAuto", "RequestSkip", "RequestReplayVoice",
];
const LOG_METHODS: [&str; 13] = [
    "RegisterLogDrawPos", "RegisterLogScrollLine", "RegisterVoiceButton", "RegisterSliderButton", "CreateInnerObject",
    "RequestLogUpSlow", "RequestLogDownSlow", "RequestLogUpFast", "RequestLogDownFast", "RequestLogUpCustom",
    "RequestLogDownCustom", "RequestLogScroll", "RequestExit",
];
const SLOT_METHODS: [&str; 13] = [
    "RegisterSaveSlotCount", "RegisterTextSetting", "RegisterNoteSetting", "RegisterNoteExSetting",
    "RegisterCommentSetting", "RegisterCommentExSetting", "RegisterThumbnailSetting", "RegisterThumbnailExSetting",
    "RegisterLatestNewSetting", "CreateSlotButton", "IsSaveTask", "IsLoadTask", "IsCallMenuTask",
];
const TABLE_METHODS: [&str; 9] = [
    "GetTableData", "GetTableDataFileName", "GetTableDataAddStr", "GetTableDataInt", "IsTableEmpty", "SearchString",
    "GetWidth", "GetHeight", "IsLoad",
];
const SURFACE_METHODS: [&str; 21] = [
    "GetWidth", "GetHeight", "IsSurface", "IsAlpha", "Create", "CreateAlpha", "CreateAlphaClear", "TextOutAnti",
    "BltAlpha", "BltAlphaOnAlpha", "FilterGrayScale", "FilterSepiaScale", "GradationScale", "SaturationScale",
    "Brightness", "BoxBlur", "Interlace", "Inverse", "AlphaInverse", "Stretch", "StretchFast",
];
const SPRITE_METHODS: [&str; 30] = [
    "Load", "GetWidth", "GetHeight", "GetDrawMethod", "SetDrawMethod", "GetPosX", "GetPosY", "GetPosZ", "SetPos",
    "GetDiffuse", "SetDiffuse", "GetOpacity", "SetOpacity", "GetRotate", "GetScaleW", "GetScaleH", "Swap", "Move",
    "Rotate", "ScaleW", "ScaleH", "MoveAdd", "RotateAdd", "ScaleAdd", "ScaleAddW", "ScaleAddH", "IsHit", "SetPosSave",
    "GetScreenWidth", "GetScreenHeight",
];
const BUTTON_METHODS: [&str; 36] = [
    "GetText", "SetText", "DrawText", "GetMode", "SetMode", "IsChecked", "SetChecked", "IsFocus", "IsLock",
    "LockStatus", "UnlockStatus", "GetStatus", "SetStatus", "SetEnable", "IsExistStatus", "GetX", "SetX", "GetY",
    "SetY", "GetZ", "SetZ", "GetOpacity", "SetOpacity", "Move", "MoveAdd", "GetID", "GetWidth", "GetHeight",
    "IsEnable", "GetTag", "SetTag", "SetEnableTag", "GetTickCount", "GetTickPos", "MoveTick", "MoveAddTick",
];

/// The values of a call.
struct Args<'a>(&'a str, &'a [Export]);
impl Args<'_> {
    fn get(&self, n: usize) -> Option<&Export> {
        self.1.get(n)
    }
    fn number(&self, n: usize) -> anyhow::Result<f64> {
        match self.get(n) {
            Some(Export::Integer(n)) => Ok(*n as f64),
            Some(Export::Float(n)) => Ok(*n),
            Some(Export::Bool(on)) => Ok(f64::from(*on)),
            other => Err(anyhow!("{} got {other:?} for number {n}", self.0)),
        }
    }
    fn int(&self, n: usize) -> anyhow::Result<i32> {
        match self.get(n) {
            Some(Export::Integer(n)) => Ok(*n as i32),
            _ => Ok(self.number(n)? as i32),
        }
    }
    fn on(&self, n: usize) -> anyhow::Result<bool> {
        match self.get(n) {
            Some(Export::Null) | None => Ok(false),
            _ => Ok(self.number(n)? != 0.0),
        }
    }
    fn text(&self, n: usize) -> anyhow::Result<&str> {
        match self.get(n) {
            Some(Export::String(text)) => Ok(text),
            // An empty cell of a table is null, and means no text.
            Some(Export::Null) => Ok(""),
            other => Err(anyhow!("{} got {other:?} for text {n}", self.0)),
        }
    }
    fn point(&self, n: usize) -> anyhow::Result<[i32; 2]> {
        Ok([self.int(n)?, self.int(n + 1)?])
    }
    /// Scripts pass null for things that could not be made.
    fn object(&self, n: usize) -> Option<u32> {
        match self.get(n) {
            Some(Export::Receiver(id)) => Some(*id),
            _ => None,
        }
    }
    fn unknown<T>(&self) -> Answer<T> {
        Err(Halt::Fail(anyhow!("native {} does not exist", self.0)))
    }
}

fn give(value: impl Into<Json>) -> Answer<Reply> {
    Ok(Argument::Owned(value.into()))
}
const NOTHING: Answer<Reply> = Ok(Argument::Owned(Json::Null));

pub(crate) fn button(id: u32) -> Reply {
    Argument::Object { ticket: id, methods: &BUTTON_METHODS }
}

/// Answers one call of a script.
pub(crate) fn call(w: &mut World, by: Caller, id: u32, given: &[Export]) -> Answer<Reply> {
    if id >= CLOCK && id <= PRINT {
        let a = Args("global", given);
        return match id {
            CLOCK => give(w.now as f64 / 1000.0),
            RADIANS => give(a.number(0)?.to_radians()),
            PRINT => {
                log::debug!("AZ System script: {:?}", a.get(0));
                NOTHING
            }
            _ => {
                let name = named(a.text(0)?, "nut");
                let bytes = w.files.bytes(&name)?.with_context(|| format!("no script {name}"))?;
                Ok(Argument::Chunk(bytes.to_vec()))
            }
        };
    }
    let Some((Export::String(name), given)) = given.split_first() else {
        return Err(Halt::Fail(anyhow!("a method without its name")));
    };
    let a = Args(name, given);
    match id {
        DATA => data(w, by, &a),
        OPTIONS => options(w, &a),
        SCREEN => screen(w, by, &a),
        SURFACES => surfaces(w, by, &a),
        SPRITES => sprites(w, by, &a),
        AUDIO => audio(w, &a),
        INPUT => input(w, &a),
        UI => ui(w, by, &a),
        STORY => story(w, &a),
        LOG => log_sheet(w, by, &a),
        SLOTS => slots(w, by, &a),
        APP => app(w, &a),
        TASK => tasks(w, &a),
        _ => match w.objects.get(&id) {
            Some(Object::Table(_)) => table(w, id, &a),
            Some(Object::Surface(_)) => surface(w, id, &a),
            Some(Object::Button(_) | Object::Slider(_)) => control(w, id, &a),
            _ => sprite_method(w, id, &a),
        },
    }
}

fn index(n: i32) -> usize {
    usize::try_from(n).ok().filter(|n| *n < 100).unwrap_or(0)
}

fn data(w: &mut World, by: Caller, a: &Args) -> Answer<Reply> {
    if let Some((write, is_static, kind)) = match a.0 {
        "GetDynamicFlag" => Some((false, false, 0)),
        "SetDynamicFlag" => Some((true, false, 0)),
        "GetDynamicVar" => Some((false, false, 1)),
        "SetDynamicVar" => Some((true, false, 1)),
        "GetDynamicStr" | "IsDynamicStr" => Some((false, false, 2)),
        "SetDynamicStr" => Some((true, false, 2)),
        "GetStaticFlag" => Some((false, true, 0)),
        "SetStaticFlag" => Some((true, true, 0)),
        "GetStaticVar" => Some((false, true, 1)),
        "SetStaticVar" => Some((true, true, 1)),
        "GetStaticStr" => Some((false, true, 2)),
        "SetStaticStr" => Some((true, true, 2)),
        _ => None,
    } {
        let n = index(a.int(0)?);
        let (block, places) = if is_static {
            (&mut w.options, [opt::FLAGS, opt::VARIABLES, opt::TEXTS])
        } else {
            (&mut w.story, [at::FLAGS, at::VARIABLES, at::TEXTS])
        };
        let at = places[kind] + n * [1, 4, TEXT_SIZE][kind];
        return match (kind, write) {
            (0, false) => give(block.on(at)),
            (1, false) => give(block.int(at)),
            (_, false) if a.0.starts_with("Is") => give(block.byte(at) != 0),
            (_, false) => give(block.text(at, TEXT_SIZE)),
            (0, true) => {
                block.set(at, a.on(1)?);
                NOTHING
            }
            (1, true) => {
                block.set_int(at, a.int(1)?);
                NOTHING
            }
            _ => {
                block.set_text(at, TEXT_SIZE, a.text(1)?);
                NOTHING
            }
        };
    }
    let ending = |n: i32| opt::ENDINGS + (n as usize & 31);
    match a.0 {
        "LoadTableData" => {
            let name = named(a.text(0)?, "tbl");
            let bytes = w.files.bytes(&name)?;
            if bytes.is_none() {
                log::warn!("AZ System: no table {name}");
            }
            let table = bytes.map(|bytes| Table::parse(&bytes)).transpose()?;
            let id = w.object(by.vm, None, Object::Table(table));
            return Ok(Argument::Object { ticket: id, methods: &TABLE_METHODS });
        }
        "ReleaseTableData" => release(w, a),
        "GetFlagGraphic" => return give(w.picture_seen(a.text(0)?)),
        "SetFlagGraphic" => w.see_picture(a.text(0)?, a.get(1).is_none() || a.on(1)?),
        "GetFlagScript" => return give(w.seen(a.text(0)?, a.int(1)?)),
        "GetFlagScriptAll" => return give(w.seen(a.text(0)?, 0)),
        "SetFlagScript" => w.see(a.text(0)?, a.int(1)?, a.on(2)?),
        "GetFlagSelect" => return give(w.selected(a.text(0)?, a.int(1)?, a.int(2)?)),
        "SetFlagSelect" => w.select(a.text(0)?, a.int(1)?, a.int(2)?, a.on(3)?),
        "GetFlagEnding" => return give(w.options.on(ending(a.int(0)?))),
        "SetFlagEnding" => w.options.set(ending(a.int(0)?), a.get(1).is_none() || a.on(1)?),
        "IsEndingArrival" => return give((0..32).any(|n| w.options.on(ending(n)))),
        "GetSaveDataPage" => return give(w.position()[0]),
        "GetSaveDataSlot" => return give(w.position()[1]),
        "SetSaveDataPos" => w.options.set_ints(opt::PAGE, &a.point(0)?),
        "ExistSaveData" => {
            let [page, slot] = if a.1.is_empty() { w.position() } else { a.point(0)? };
            return give(w.slot_exists(page, slot));
        }
        "GetThumbnailWidth" => return give(w.gallery.thumbnail[0]),
        "GetThumbnailHeight" => return give(w.gallery.thumbnail[1]),
        "SetThumbnailSize" => w.gallery.thumbnail = a.point(0)?,
        "GetMenuBGMFile" => return give(w.gallery.music.clone()),
        "SetMenuBGMFile" => w.gallery.music = a.text(0)?.to_owned(),
        "GetCGCharaNum" => return give(w.gallery.picture[0]),
        "SetCGCharaNum" => w.gallery.picture[0] = a.int(0)?,
        "GetCGCharaPage" => return give(w.gallery.picture[1]),
        "SetCGCharaPage" => w.gallery.picture[1] = a.int(0)?,
        "GetCGViewerFile" => {
            let file = usize::try_from(a.int(0)?).ok().and_then(|n| w.gallery.pictures.get(n));
            return give(file.cloned().map_or(Json::Null, Json::String));
        }
        "SetCGViewerFile" => w.gallery.pictures.push(a.text(0)?.to_owned()),
        "ClearCGViewerFile" => w.gallery.pictures.clear(),
        "GetSceneCharaNum" => return give(w.gallery.scene[0]),
        "SetSceneCharaNum" => w.gallery.scene[0] = a.int(0)?,
        "GetSceneCharaPage" => return give(w.gallery.scene[1]),
        "SetSceneCharaPage" => w.gallery.scene[1] = a.int(0)?,
        "GetSceneScriptFile" => return give(w.gallery.script.clone()),
        "SetSceneScriptFile" => w.gallery.script = a.text(0)?.to_owned(),
        "GetSceneScriptLabel" => return give(w.gallery.label.clone()),
        "SetSceneScriptLabel" => w.gallery.label = a.text(0)?.to_owned(),
        _ => return a.unknown(),
    }
    NOTHING
}

fn options(w: &mut World, a: &Args) -> Answer<Reply> {
    let person = |n: i32| n as usize & 31;
    if let Some((get, _, at)) = SWITCHES.iter().find(|(get, set, _)| *get == a.0 || *set == a.0) {
        if *get == a.0 {
            return give(w.options.on(*at));
        }
        w.options.set(*at, a.on(0)?);
        return NOTHING;
    }
    if let Some((get, _, at)) = NUMBERS.iter().find(|(get, set, _)| *get == a.0 || *set == a.0) {
        if *get == a.0 {
            return give(w.options.int(*at));
        }
        w.options.set_int(*at, a.int(0)?);
        return NOTHING;
    }
    match a.0 {
        "Init" => {
            block::reset(&mut w.options);
            w.save_options();
        }
        "Save" => w.save_options(),
        "GetFontName" => return give(w.options.text(opt::FONT, TEXT_SIZE)),
        "SetFontName" => w.options.set_text(opt::FONT, TEXT_SIZE, a.text(0)?),
        "IsUseChara" => return give(w.options.on(opt::USE_PERSON + person(a.int(0)?))),
        "SetUseChara" => w.options.set(opt::USE_PERSON + person(a.int(0)?), a.on(1)?),
        "GetVolChara" => return give(w.options.int(opt::VOLUME_PERSON + 4 * person(a.int(0)?))),
        "SetVolChara" => w.options.set_int(opt::VOLUME_PERSON + 4 * person(a.int(0)?), a.int(1)?),
        _ => return a.unknown(),
    }
    NOTHING
}

fn screen(w: &mut World, by: Caller, a: &Args) -> Answer<Reply> {
    match a.0 {
        "GetWidth" => return give(w.size[0]),
        "GetHeight" => return give(w.size[1]),
        "IsFlip" => return give(w.turning()),
        "Flip" => {
            let map = match a.get(4) {
                Some(Export::String(name)) => name.clone(),
                _ => String::new(),
            };
            // Something of a task that is not in front does not turn it.
            if by.task == w.top() {
                w.turn(Turn { kind: a.int(0)?, time: a.int(1)?, values: a.point(2)?, map })?;
            }
        }
        "ScreenShot" => w.shoot(if a.on(0)? { 0 } else { 524_288 }, super::scene::FAR),
        "ScreenShotWhere" => w.shoot(a.int(0)?, a.int(1)?),
        _ => return a.unknown(),
    }
    NOTHING
}

fn drawing(w: &World, id: Option<u32>) -> Option<Look> {
    match w.objects.get(&id?)? {
        Object::Surface(look) => Some(look.clone()),
        _ => None,
    }
}
fn release(w: &mut World, a: &Args) {
    if let Some(id) = a.object(0) {
        w.release(id);
    }
}

fn surfaces(w: &mut World, by: Caller, a: &Args) -> Answer<Reply> {
    let look = match a.0 {
        "Create" => Some(blank(a.point(0)?, a.on(2)?)),
        "Load" => w.picture(a.text(0)?)?,
        "Duplicate" => drawing(w, a.object(0)),
        "Release" => {
            release(w, a);
            return NOTHING;
        }
        _ => return a.unknown(),
    };
    let Some(look) = look else { return NOTHING };
    let id = w.object(by.vm, None, Object::Surface(look));
    Ok(Argument::Object { ticket: id, methods: &SURFACE_METHODS })
}
fn blank(size: [i32; 2], clear: bool) -> Look {
    if clear { Look { size, ..Look::default() } } else { Look::solid(size, [0; 3]) }
}

fn surface(w: &mut World, id: u32, a: &Args) -> Answer<Reply> {
    let Some(look) = drawing(w, Some(id)) else { return NOTHING };
    let mut new = look.clone();
    match a.0 {
        "GetWidth" => return give(look.size[0]),
        "GetHeight" => return give(look.size[1]),
        "IsSurface" => return give(true),
        "IsAlpha" => return give(!look.art.first().is_some_and(|art| art.opaque)),
        "Create" => new = blank(a.point(0)?, a.on(2)?),
        "CreateAlpha" => new = blank(a.point(0)?, false),
        "CreateAlphaClear" => new = blank(a.point(0)?, true),
        "TextOutAnti" => {
            let edge = text::edge(a.on(0)?, a.on(1)?);
            write(w, &mut new, a.point(2)?, edge, a.text(4)?, a.int(5)?, [a.int(6)?, a.int(7)?]);
        }
        "BltAlpha" | "BltAlphaOnAlpha" => {
            if let Some(other) = drawing(w, a.object(2)) {
                new.blit(a.point(0)?, &other);
            }
        }
        "Stretch" | "StretchFast" => {
            if let Some(other) = drawing(w, a.object(0)) {
                new = other.stretched(a.point(1)?);
            }
        }
        name => {
            let three = || anyhow::Ok([a.int(0)?, a.int(1)?, a.int(2)?]);
            let filter = match name {
                "FilterGrayScale" => Filter::Gray,
                "FilterSepiaScale" => Filter::Sepia,
                "GradationScale" => Filter::Tint(three()?),
                "SaturationScale" => Filter::Saturation(a.int(0)?),
                "Brightness" => Filter::Brightness(three()?),
                "Inverse" => Filter::Inverse,
                "AlphaInverse" => Filter::AlphaInverse,
                "BoxBlur" | "Interlace" => {
                    // They work on a part: right, bottom, left and top edge.
                    let ([left, top], [right, bottom]) = (a.point(0)?, a.point(2)?);
                    let size = [right - left, bottom - top];
                    let filter = if name == "BoxBlur" { Filter::Blur(size) } else { Filter::Interlace(size) };
                    let part = look.cut([left, top], size).filtered(filter.json());
                    new.blit([left, top], &part);
                    return keep(w, id, new);
                }
                _ => return a.unknown(),
            };
            new = look.filtered(filter.json());
        }
    }
    keep(w, id, new)
}
fn keep(w: &mut World, id: u32, look: Look) -> Answer<Reply> {
    w.objects.insert(id, Object::Surface(look));
    give(true)
}
/// Writes one row of letters on a drawing.
fn write(w: &World, look: &mut Look, at: [i32; 2], edge: crate::text::Edge, words: &str, size: i32, colours: [i32; 2]) {
    let area = Area { at, columns: 256, rows: 1, size, pitch: 0, ruby: 0 };
    let art = text::draw(&w.pen, &text::plain(area, words), look.size, colours.map(swapped), edge);
    look.blit([0; 2], &Look { size: look.size, art, ..Look::default() });
}

fn sprites(w: &mut World, by: Caller, a: &Args) -> Answer<Reply> {
    let look = match a.0 {
        "Create" | "CreateBig" => match a.get(0) {
            Some(Export::Receiver(id)) => drawing(w, Some(*id)),
            _ => {
                let name = a.text(0)?;
                let look = w.picture(name)?;
                if look.is_none() {
                    log::warn!("AZ System: no picture {name}");
                }
                look
            }
        },
        "CreateFrontBuffer" => Some(Look::scene(&w.shown, w.size)),
        "CreateScreenShot" => Some(match &w.shot {
            Some(shot) => Look::scene(shot, w.size),
            None => Look::solid(w.size, [0; 3]),
        }),
        "Release" => {
            release(w, a);
            return NOTHING;
        }
        "Register" => {
            if let Some(id) = a.object(0) {
                w.stage.show(id, a.point(1)?, a.int(3)?);
            }
            return NOTHING;
        }
        "Remove" => {
            if let Some(id) = a.object(0) {
                w.stage.hide(id);
            }
            return NOTHING;
        }
        _ => return a.unknown(),
    };
    let Some(look) = look else { return NOTHING };
    Ok(sprite(w.object(by.vm, Some((by.task, look)), Object::Sprite)))
}

fn sprite_method(w: &mut World, id: u32, a: &Args) -> Answer<Reply> {
    if a.0 == "Load" {
        let look = w.picture(a.text(0)?)?;
        let found = look.is_some();
        if let (Some(look), Some(node)) = (look, w.stage.nodes.get_mut(&id)) {
            node.look = look;
        }
        return give(found);
    }
    let [width, height] = w.size;
    let Some(node) = w.stage.nodes.get_mut(&id) else {
        // What is gone answers as the program does without a picture.
        return if a.0.starts_with("GetPos") { give(-1) } else { give(0) };
    };
    match a.0 {
        "GetWidth" => return give(node.look.size[0]),
        "GetHeight" => return give(node.look.size[1]),
        "GetDrawMethod" => return give(node.method),
        "SetDrawMethod" => node.method = a.int(0)?,
        "GetPosX" => return give(node.at[0]),
        "GetPosY" => return give(node.at[1]),
        "GetPosZ" => return give(node.z),
        "SetPos" => (node.at, node.z) = (a.point(0)?, a.int(2)?),
        "GetDiffuse" => return give(i32::from_be_bytes(node.diffuse.map(|n| n as u8))),
        "SetDiffuse" => node.diffuse = a.int(0)?.to_be_bytes().map(i32::from),
        "GetOpacity" => return give(node.diffuse[0]),
        "SetOpacity" => node.diffuse[0] = a.int(0)? & 255,
        "GetRotate" => return give(node.rotate),
        "GetScaleW" => return give(node.scale[0]),
        "GetScaleH" => return give(node.scale[1]),
        "Swap" => node.z = a.int(0)?,
        "Move" => node.at = a.point(0)?,
        "MoveAdd" => {
            let [x, y] = a.point(0)?;
            node.at = [node.at[0] + x, node.at[1] + y];
        }
        "Rotate" => node.rotate = a.number(0)? as f32,
        "RotateAdd" => node.rotate += a.number(0)? as f32,
        "ScaleW" => node.scale[0] = a.number(0)? as f32,
        "ScaleH" => node.scale[1] = a.number(0)? as f32,
        "ScaleAdd" => node.scale = node.scale.map(|n| n + a.number(0).unwrap_or(0.0) as f32),
        "ScaleAddW" => node.scale[0] += a.number(0)? as f32,
        "ScaleAddH" => node.scale[1] += a.number(0)? as f32,
        "IsHit" => return give(node.inside(a.point(0)?)),
        "SetPosSave" => node.stays = a.on(0)?,
        "GetScreenWidth" => return give(width),
        "GetScreenHeight" => return give(height),
        _ => return a.unknown(),
    }
    NOTHING
}

fn audio(w: &mut World, a: &Args) -> Answer<Reply> {
    let tune = |name, looping, volume, fade, free| Tune { name, looping, volume, fade, free };
    match a.0 {
        "Play" => {
            let tune = tune(a.text(1)?, a.on(2)?, a.int(3)?, a.int(4)?, a.on(5)?);
            w.sounds.play(&w.options, a.int(0)? as usize, tune);
        }
        "Stop" => w.sounds.stop(a.int(0)? as usize, a.int(1)?, a.on(2)?),
        "Fade" => {
            // With a volume to start from, or from the present one.
            let from = usize::from(a.1.len() > 4);
            w.sounds.fade(&w.options, a.int(0)? as usize, a.int(1 + from)?, a.int(2 + from)?, a.on(3 + from)?);
        }
        "Pause" => w.sounds.pause(a.int(0)? as usize, true),
        "Resume" => w.sounds.pause(a.int(0)? as usize, false),
        "Refresh" => w.sounds.fade(&w.options, a.int(0)? as usize, a.int(1)?, 0, true),
        "IsPlay" => return give(w.sounds.playing(a.int(0)? as usize)),
        "RefreshMusic" => w.sounds.refresh(&w.options, MUSIC..SOUND),
        "RefreshSound" => w.sounds.refresh(&w.options, SOUND..VSOUND),
        "RefreshVSE" => w.sounds.refresh(&w.options, VSOUND..VOICE),
        "RefreshVoice" => w.sounds.refresh(&w.options, VOICE..SYSTEM),
        "RefreshAll" => w.sounds.refresh(&w.options, MUSIC..SYSTEM),
        "SysLoadPlay" => {
            let tune = tune(a.text(0)?, a.on(1)?, a.int(2)?, 0, true);
            w.sounds.play(&w.options, SYSTEM, tune);
        }
        "SysLoad" => w.sounds.load(a.text(0)?, a.int(1)?),
        "SysPlay" => w.sounds.play_loaded(&w.options, a.on(0)?),
        "SysStop" => w.sounds.stop(SYSTEM, 0, true),
        "SysStopFade" => w.sounds.stop(SYSTEM, a.int(0)?, true),
        "SysVolume" => w.sounds.volume(SYSTEM, a.number(0)? as f32),
        "IsSysPlay" => return give(w.sounds.playing(SYSTEM)),
        "TestPlaySystem" => w.play_test(a.text(0)?, SYSTEM, 100),
        "TestPlayMusic" => w.play_test(a.text(0)?, MUSIC, 100),
        "TestPlaySound" => w.play_test(a.text(0)?, SOUND, 100),
        "TestPlayVSE" => w.play_test(a.text(0)?, VSOUND, 100),
        // The voice of nobody in particular follows the common level only.
        "TestPlayVoice" => w.play_test(a.text(0)?, super::sound::ANYONE, 100),
        "TestPlayChara" => w.play_test(a.text(1)?, VOICE + (a.int(0)? as usize & 31), 100),
        _ => return a.unknown(),
    }
    NOTHING
}

/// The host's bit of a Windows key number.
fn key(code: i32) -> u64 {
    match code {
        1 => b::MOUSE_LEFT,
        2 => b::MOUSE_RIGHT,
        4 => b::MOUSE_MIDDLE,
        8 => b::BACKSPACE,
        9 => b::TAB,
        13 => b::ENTER,
        16 => b::SHIFT,
        17 => b::CTRL,
        18 => b::ALT,
        27 => b::ESCAPE,
        32 => b::SPACE,
        33 => b::PAGE_UP,
        34 => b::PAGE_DOWN,
        35 => b::END,
        36 => b::HOME,
        37 => b::LEFT,
        38 => b::UP,
        39 => b::RIGHT,
        40 => b::DOWN,
        45 => b::INSERT,
        46 => b::DELETE,
        48..=57 => b::KEY_0 << (code - 48),
        112..=123 => b::F1 << (code - 112),
        65 => b::KEY_A,
        67 => b::KEY_C,
        68 => b::KEY_D,
        69 => b::KEY_E,
        70 => b::KEY_F,
        72 => b::KEY_H,
        73 => b::KEY_I,
        74 => b::KEY_J,
        76 => b::KEY_L,
        77 => b::KEY_M,
        81 => b::KEY_Q,
        82 => b::KEY_R,
        83 => b::KEY_S,
        87 => b::KEY_W,
        90 => b::KEY_Z,
        _ => 0,
    }
}

fn input(w: &mut World, a: &Args) -> Answer<Reply> {
    let i = &mut w.input;
    let moved = [i.at[0] - i.was[0], i.at[1] - i.was[1]];
    let name = a.0;
    let bit = match name.as_bytes().last() {
        Some(b'L') => b::MOUSE_LEFT,
        Some(b'R') => b::MOUSE_RIGHT,
        _ if name.starts_with("Is") && !name.starts_with("IsMove") => key(a.int(0)?),
        _ => 0,
    };
    match name {
        "Poll" => {}
        "Reset" => i.reset(),
        "IsASyncDown" | "IsDown" | "IsDownL" | "IsDownR" => return give(i.held(bit)),
        "IsASyncUp" | "IsUp" | "IsUpL" | "IsUpR" => return give(!i.held(bit)),
        "IsPush" | "IsPushL" | "IsPushR" => return give(i.pressed & bit != 0),
        "IsPull" | "IsPullL" | "IsPullR" | "IsClickL" | "IsClickR" => return give(i.up(bit)),
        "GetX" => return give(i.at[0]),
        "GetY" => return give(i.at[1]),
        "GetZ" | "GetMoveZ" => return give(i.wheel() * 120),
        "GetMoveX" => return give(moved[0]),
        "GetMoveY" => return give(moved[1]),
        "IsMoveXY" => return give(moved != [0; 2]),
        "IsMoveZ" => return give(i.wheel() != 0),
        "IsMoveXYZ" => return give(moved != [0; 2] || i.wheel() != 0),
        _ => return a.unknown(),
    }
    NOTHING
}

fn ui(w: &mut World, by: Caller, a: &Args) -> Answer<Reply> {
    let made = match a.0 {
        "Release" => {
            release(w, a);
            return NOTHING;
        }
        "Register" => {
            if let Some(id) = a.object(0) {
                w.show_object(id, a.point(1)?, a.int(3)?);
            }
            return NOTHING;
        }
        "Remove" => {
            if let Some(id) = a.object(0) {
                w.hide_object(id);
            }
            return NOTHING;
        }
        "CreateButton" | "CreateToggleButton" => {
            Button::load(w, a.text(0)?, a.0 == "CreateToggleButton")?.map(|(one, look)| (Object::Button(one), look))
        }
        "CreateThumbnailButton" => {
            w.thumbnail(a.text(0)?, a.int(1)?)?.map(|(one, look)| (Object::Button(one), look))
        }
        "CreateSurfaceButton" => {
            let mask = w.mask(a.text(2)?)?;
            let pair = drawing(w, a.object(0)).zip(drawing(w, a.object(1)));
            pair.map(|(normal, over)| (Object::Button(Button::of(normal.clone(), over, mask)), normal))
        }
        "CreateSlider" => {
            let made = Slider::load(w, a.text(0)?, a.int(1)?, a.int(2)?, a.on(4)?)?;
            let start = a.int(3)?;
            made.map(|(mut one, look)| {
                one.set(start);
                (Object::Slider(one), look)
            })
        }
        _ => return a.unknown(),
    };
    let Some((object, look)) = made else { return NOTHING };
    Ok(button(w.object(by.vm, Some((by.task, look)), object)))
}

/// Methods of buttons and sliders.
fn control(w: &mut World, id: u32, a: &Args) -> Answer<Reply> {
    // What they share.
    match a.0 {
        "GetID" => return give(id),
        "SetEnable" => {
            w.enable(id, a.on(0)?);
            return NOTHING;
        }
        "LockStatus" => {
            w.lock_state(id, a.int(0)?);
            return NOTHING;
        }
        "UnlockStatus" => {
            w.set_lock(id, false);
            return NOTHING;
        }
        _ => {}
    }
    let Some(node) = w.stage.nodes.get_mut(&id) else { return NOTHING };
    let is_slider = matches!(w.objects.get(&id), Some(Object::Slider(_)));
    let mut at = match w.objects.get(&id) {
        Some(Object::Slider(slider)) => slider.at,
        _ => node.at,
    };
    let place = match a.0 {
        "GetX" => return give(at[0]),
        "GetY" => return give(at[1]),
        "GetZ" => return give(node.z),
        "SetZ" => {
            node.z = a.int(0)?;
            return NOTHING;
        }
        "GetOpacity" => return give(node.diffuse[0]),
        "SetOpacity" => {
            node.diffuse[0] = a.int(0)? & 255;
            return NOTHING;
        }
        "SetX" => {
            at[0] = a.int(0)?;
            true
        }
        "SetY" => {
            at[1] = a.int(0)?;
            true
        }
        "Move" => {
            at = a.point(0)?;
            true
        }
        "MoveAdd" => {
            let [x, y] = a.point(0)?;
            at = [at[0] + x, at[1] + y];
            true
        }
        _ => false,
    };
    if place {
        node.at = at;
        if let Some(Object::Slider(slider)) = w.objects.get_mut(&id) {
            slider.at = at;
            w.place_slider(id);
        }
        return NOTHING;
    }
    let size = node.look.size;
    if is_slider { slider_method(w, id, a) } else { button_method(w, id, a, size) }
}

fn button_method(w: &mut World, id: u32, a: &Args, size: [i32; 2]) -> Answer<Reply> {
    let Some(Object::Button(one)) = w.objects.get_mut(&id) else { return NOTHING };
    match a.0 {
        "GetText" => return give(one.text.clone()),
        "IsFocus" => return give(one.focus),
        "IsLock" => return give(one.lock),
        "GetMode" => return give(i32::from(one.toggle)),
        "SetMode" => one.toggle = a.on(0)?,
        "GetStatus" => return give(one.state),
        "IsChecked" => return give(one.state == 1),
        "SetChecked" => {
            let on = a.on(0)?;
            w.set_state(id, i32::from(on));
        }
        "SetStatus" => {
            one.enabled = a.on(0)?;
            let state = a.int(1)?;
            w.set_state(id, state);
        }
        "IsExistStatus" => return give(one.has(a.int(0)?)),
        "GetWidth" => return give(size[0]),
        "GetHeight" => return give(size[1]),
        "IsEnable" => return give(one.enabled),
        "GetTag" => return give(one.tag),
        "SetTag" => one.tag = a.int(0)?,
        "SetEnableTag" => {
            let on = one.tag != 0;
            w.enable(id, on);
        }
        "SetText" => {
            let edge = text::edge(a.on(0)?, a.on(1)?);
            let shift = if a.1.len() > 8 { a.point(7)? } else { [0; 2] };
            let words = a.text(2)?.to_owned();
            w.write_label(id, &words, a.int(3)?, [a.int(4)?, a.int(5)?], shift, edge);
        }
        "DrawText" => {
            let state = usize::try_from(a.int(0)?).unwrap_or(0).min(4);
            let edge = text::edge(a.on(3)?, a.on(4)?);
            if let Some(mut look) = one.images[state].clone() {
                write(w, &mut look, a.point(1)?, edge, a.text(5)?, a.int(6)?, [a.int(7)?, a.int(8)?]);
                w.redraw(id, state, look);
            }
        }
        _ => return a.unknown(),
    }
    NOTHING
}

fn slider_method(w: &mut World, id: u32, a: &Args) -> Answer<Reply> {
    let Some(Object::Slider(one)) = w.objects.get_mut(&id) else { return NOTHING };
    match a.0 {
        "GetTickCount" => return give(one.count),
        "GetTickPos" => return give(one.tick),
        "MoveTick" => {
            let to = a.int(0)?;
            w.move_tick(id, to);
        }
        "MoveAddTick" => {
            let to = one.tick + a.int(0)?;
            w.move_tick(id, to);
        }
        "IsFocus" => return give(one.focus),
        "IsLock" => return give(one.lock),
        "GetStatus" => return give(one.state),
        "SetStatus" => {
            one.enabled = a.on(0)?;
            let state = a.int(1)?;
            w.set_state(id, state);
        }
        "IsExistStatus" => return give(one.has(a.int(0)?)),
        "GetWidth" => return give(one.size()[0]),
        "GetHeight" => return give(one.size()[1]),
        "IsEnable" => return give(one.enabled),
        "GetTag" => return give(one.tag),
        "SetTag" => one.tag = a.int(0)?,
        "SetEnableTag" => {
            let on = one.tag != 0;
            w.enable(id, on);
        }
        _ => return a.unknown(),
    }
    NOTHING
}

impl World {
    /// Writes a line in the middle of every picture of a button; the usual
    /// one gets the first colour.
    pub fn write_label(&mut self, id: u32, words: &str, size: i32, colours: [i32; 2], shift: [i32; 2], edge: crate::text::Edge) {
        let Some(Object::Button(one)) = self.objects.get_mut(&id) else { return };
        one.text = words.to_owned();
        let images = one.images.clone();
        for (state, look) in images.into_iter().enumerate() {
            let Some(mut look) = look else { continue };
            let width = size * text::cells(words) / 2;
            let at = [(look.size[0] - width) / 2 + shift[0], (look.size[1] - size) / 2 + shift[1]];
            write(self, &mut look, at, edge, words, size, [colours[usize::from(state > 0)], 0]);
            self.redraw(id, state, look);
        }
    }
    fn redraw(&mut self, id: u32, state: usize, look: Look) {
        let Some(Object::Button(one)) = self.objects.get_mut(&id) else { return };
        if one.state.max(0) as usize == state
            && let Some(node) = self.stage.nodes.get_mut(&id)
        {
            node.look = look.clone();
        }
        one.images[state] = Some(look);
    }
}

fn table(w: &mut World, id: u32, a: &Args) -> Answer<Reply> {
    let Some(Object::Table(table)) = w.objects.get(&id) else { return NOTHING };
    let Some(table) = table else {
        return match a.0 {
            "IsLoad" => give(false),
            "GetWidth" | "GetHeight" | "GetTableDataInt" => give(0),
            "SearchString" => give(-1),
            "IsTableEmpty" => give(true),
            _ => NOTHING,
        };
    };
    let cell = || anyhow::Ok(table.cell(a.int(0)?.into(), a.int(1)?.into()).filter(|text| !text.is_empty()));
    match a.0 {
        "GetTableData" => give(cell()?.map_or(Json::Null, |text| json!(text))),
        "GetTableDataFileName" | "GetTableDataAddStr" => {
            let more = a.text(2)?;
            give(cell()?.map_or(Json::Null, |text| json!(format!("{text}{more}"))))
        }
        "GetTableDataInt" => give(cell()?.map_or(0, super::script::number)),
        "IsTableEmpty" => give(cell()?.is_none()),
        "SearchString" => give(table.row(a.text(0)?).map_or(-1, |row| row as i64)),
        "GetWidth" => give(table.columns),
        "GetHeight" => give(table.rows),
        "IsLoad" => give(true),
        _ => a.unknown(),
    }
}

fn story(w: &mut World, a: &Args) -> Answer<Reply> {
    let Some(adv) = &mut w.adv else { return NOTHING };
    let command = match a.0 {
        "RegisterWindowSetting" => {
            let names = [a.text(0)?, a.text(1)?, a.text(2)?];
            adv.set_window(&mut w.story, names, [a.int(3)?, a.int(4)?, a.int(5)?, a.int(6)?]);
            return NOTHING;
        }
        "RegisterNameSetting" => {
            let mut values = [0; 7];
            for (i, value) in values.iter_mut().enumerate() {
                *value = a.int(i)?;
            }
            (values[5], values[6]) = (swapped(values[5]), swapped(values[6]));
            if !adv.loaded {
                w.story.set_ints(at::NAME, &values);
            }
            return NOTHING;
        }
        "RegisterTextSetting" => {
            if !adv.loaded {
                w.story.set_ints(at::TEXT, &[a.int(0)?, a.int(1)?, a.int(2)?, a.int(3)?]);
                w.story.set_ints(at::TEXT_SIZE, &[a.int(4)?, a.int(5)?]);
                let colours = [swapped(a.int(6)?), swapped(a.int(7)?), swapped(a.int(8)?)];
                w.story.set_ints(at::TEXT_COLOUR, &colours);
            }
            return NOTHING;
        }
        "RegisterTextFaceSetting" => {
            if !adv.loaded {
                w.story.set_ints(at::TEXT_FACE, &[a.int(0)?, a.int(1)?, a.int(2)?, a.int(3)?]);
            }
            return NOTHING;
        }
        "RegisterClickIcon" => {
            let mut values = [0; 7];
            for (i, value) in values.iter_mut().enumerate() {
                *value = a.int(i + 1)?;
            }
            adv.icon = (a.text(0)?.to_owned(), values);
            return NOTHING;
        }
        "RegisterSelectButtonText" => {
            adv.choice = Style {
                image: a.text(0)?.to_owned(),
                size: a.int(1)?,
                edge: text::edge(a.on(2)?, a.on(3)?),
                colours: [a.int(4)?, a.int(5)?, a.int(6)?, a.int(7)?],
            };
            return NOTHING;
        }
        "IsNormal" => return give(adv.mode == super::adv::Mode::Normal),
        "IsAuto" => return give(adv.mode == super::adv::Mode::Auto),
        "IsSkip" => return give(adv.mode == super::adv::Mode::Skip),
        "IsLoad" => return give(adv.loaded),
        "IsScene" => return give(adv.scene),
        "EventSelectButtonSelected" => Command::Select(a.int(0)?),
        "RequestExit" => Command::Exit,
        "RequestSetting" => Command::Setting,
        "RequestQSave" => Command::QuickSave,
        "RequestQLoad" => Command::QuickLoad,
        "RequestSave" => Command::Save,
        "RequestLoad" => Command::Load,
        "RequestLog" => Command::Log,
        "RequestAuto" => Command::Auto,
        "RequestSkip" => Command::Skip,
        "RequestReplayVoice" => Command::Voice,
        _ => return a.unknown(),
    };
    w.command(command)?;
    NOTHING
}

fn log_sheet(w: &mut World, by: Caller, a: &Args) -> Answer<Reply> {
    if a.0 == "CreateInnerObject" {
        w.open_log()?;
        return NOTHING;
    }
    let view = w.view.get_or_insert_default();
    view.task = by.task;
    let [slow, fast, wheel] = view.steps;
    match a.0 {
        "RegisterLogDrawPos" => (view.at, view.size, view.pitch) = (a.point(0)?, a.int(2)?, a.int(3)?),
        "RegisterLogScrollLine" => view.steps = [a.int(0)?, a.int(1)?, a.int(2)?],
        "RegisterVoiceButton" => view.button = (a.text(0)?.to_owned(), a.int(1)?),
        "RegisterSliderButton" => view.slider = (a.text(0)?.to_owned(), a.point(1)?, a.int(3)?),
        "RequestLogUpSlow" => w.scroll_log(-slow.abs())?,
        "RequestLogDownSlow" => w.scroll_log(slow.abs())?,
        // A fast step of -1 is half a sheet.
        "RequestLogUpFast" => w.scroll_log(if fast < 0 { -10 } else { -fast })?,
        "RequestLogDownFast" => w.scroll_log(if fast < 0 { 10 } else { fast })?,
        "RequestLogUpCustom" => w.scroll_log(-wheel.abs())?,
        "RequestLogDownCustom" => w.scroll_log(wheel.abs())?,
        "RequestLogScroll" => w.scroll_log(a.int(0)?)?,
        "RequestExit" => w.requests.push_back(Request::Pop),
        _ => return a.unknown(),
    }
    NOTHING
}

fn slots(w: &mut World, by: Caller, a: &Args) -> Answer<Reply> {
    let extra = usize::from(a.0.contains("Ex"));
    let form: &mut Form = &mut w.slots.forms[extra];
    match a.0 {
        "RegisterSaveSlotCount" => {}
        "RegisterTextSetting" => {
            w.slots.mode = a.int(0)?;
            w.slots.colours = [swapped(a.int(1)?), swapped(a.int(2)?)];
        }
        "RegisterNoteSetting" | "RegisterNoteExSetting" => {
            form.note = (a.point(0)?, a.int(2)?, a.text(3)?.to_owned());
        }
        "RegisterCommentSetting" | "RegisterCommentExSetting" => {
            form.comment = Some(Area {
                columns: a.int(0)? * 2,
                rows: a.int(1)?,
                at: a.point(2)?,
                size: a.int(4)?,
                pitch: a.int(5)?,
                ruby: 0,
            });
        }
        "RegisterThumbnailSetting" | "RegisterThumbnailExSetting" => {
            form.picture = [a.int(0)?, a.int(1)?, a.int(2)?, a.int(3)?];
        }
        "RegisterLatestNewSetting" => w.slots.new = (a.point(0)?, a.text(2)?.to_owned()),
        "CreateSlotButton" => {
            let made = w.slot_button(by.vm, by.task, a.point(0)?, a.text(2)?, a.on(3)?)?;
            return made.map_or(NOTHING, |id| Ok(button(id)));
        }
        "IsSaveTask" => return give(w.front() == task::SAVE),
        "IsLoadTask" => return give(w.front() == task::LOAD),
        "IsCallMenuTask" => return give(w.tasks.last().is_some_and(|own| own.caller == task::MENU)),
        _ => return a.unknown(),
    }
    NOTHING
}

fn app(w: &mut World, a: &Args) -> Answer<Reply> {
    match a.0 {
        "Quit" => w.requests.push_back(Request::Quit { asks: false }),
        "ChangeScreen" => {
            // The script passes whether a window is wanted.
            let full = !a.on(0)?;
            w.options.set(opt::SCREEN, full);
            w.ui.push(json!({"op": "set_fullscreen", "enabled": full}));
        }
        "OpenURL" => {
            let url = match a.get(0) {
                Some(Export::String(url)) => url.clone(),
                _ => w.address.clone(),
            };
            w.addresses.push(url);
        }
        "IsDebug" => return give(false),
        "DataLoad" => w.requests.push_back(Request::Load),
        "DataSave" => w.save(),
        "AudioRefreash" => w.sounds.refresh(&w.options, MUSIC..SYSTEM),
        _ => return a.unknown(),
    }
    NOTHING
}

fn tasks(w: &mut World, a: &Args) -> Answer<Reply> {
    let request = match a.0 {
        "Release" => Request::ReleaseAll,
        "End" => Request::End(a.int(0)?, a.text(1)?.to_owned()),
        "Push" => Request::Push(a.int(0)?, a.text(1)?.to_owned()),
        "Pop" => Request::Pop,
        "Menu" => Request::Menu,
        "Movie" => Request::Film {
            id: a.int(0)?,
            back: a.text(1)?.to_owned(),
            film: a.text(2)?.to_owned(),
            volume: a.int(3)?,
        },
        "Adv" => Request::Story {
            id: a.int(0)?,
            nut: a.text(1)?.to_owned(),
            asb: a.text(2)?.to_owned(),
            label: a.text(3)?.to_owned(),
            keep: a.on(4)?,
            scene: a.on(5)?,
        },
        "IsEvent" => return give(!w.events.is_empty() || !w.requests.is_empty()),
        "GetID" => return give(w.front()),
        "GetCallID" => return give(w.tasks.last().map_or(0, |own| own.caller)),
        _ => return a.unknown(),
    };
    w.requests.push_back(request);
    NOTHING
}

/// A call that waits is made again; one that fails ends the script.
pub(crate) fn answer(reply: Answer<Reply>) -> anyhow::Result<Reply> {
    match reply {
        Ok(reply) => Ok(reply),
        Err(Halt::Wait) => Ok(Argument::Pending),
        Err(Halt::Fail(error)) => bail!(error),
    }
}
