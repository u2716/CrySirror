// SPDX-License-Identifier: MPL-2.0
//! The native operations by name, in the groups the original registers.
mod graphics;
mod setup;
mod sound;
mod story;
mod system;

use crate::{
    script::Value,
    stage::Image,
    vm::{Flow, Player},
    wait::Wait,
};
use anyhow::{Result, bail};
use crysirror_core::service::HostServices;

/// The operations that still run inside `TimeInterrupt` blocks.
pub(crate) const INTERRUPT: &[&str] = &[
    "=",
    "If",
    "if",
    "Random",
    "RubyFontSet",
    "GraphicScroll",
    "GraphicScrollLoop",
    "GraphicCopy",
    "GraphicCopy2",
    "GraphicLoadHide",
    "GraphicLoadHideADD",
    "GraphicLoadHideSUB",
    "GraphicLoad",
    "GraphicLoadADD",
    "GraphicLoadSUB",
    "GraphicMove",
    "GraphicFilter",
    "GraphicTransmittance",
    "GraphicTransmittanceScroll",
    "GraphicDelete",
    "GraphicShow",
    "GraphicHide",
    "GraphicSwap",
    "GraphicCache",
    "GraphicCacheDelete",
    "GraphicTextRect",
    "GraphicVisible",
    "GraphicRefresh",
    "GraphicTextNoWait",
    "GraphicPositionX",
    "GraphicPositionY",
    "GraphicAddColor",
    "GraphicSubColor",
    "GraphicSepia",
    "GraphicMonochrome",
    "GraphicNegaposi",
    "GraphicScale",
    "GraphicScaleCenter",
    "GraphicScaleScroll",
    "GraphicRotate",
    "GraphicRotateCenter",
    "GraphicRotateScroll",
    "GraphicRotateScrollLoop",
    "GraphicRasterScroll",
    "FontSet",
    "WindowNameSet",
    "ScriptCall",
    "ScriptSubCall",
    "DrawStop",
    "DrawStart",
    "SoundLoad",
    "SoundLoadStream",
    "SoundDelete",
    "SoundDeleteToFade",
    "SoundPlayLoop",
    "SoundPlay",
    "SoundPlayOneOnly",
    "SoundStop",
    "SoundStopToFade",
    "SoundLoopSet",
    "SoundLoopGet",
    "SoundVolume",
    "SoundVolumeToFade",
    "SoundStopALL",
    "SoundPlayCheck",
    "SoundSilentSet",
    "SoundSilentGet",
    "TimerStart",
    "TimerGet",
    "sin",
    "cos",
    "tan",
    "SelectTransitionSet",
    "SnowEffect",
    "SakuraEffect",
    "Snow",
    "StringLength",
    "FlagReset",
    "MouseXPointGet",
    "MouseYPointGet",
    "MousePointSet",
    "MouseKeyGet",
    "CDPlayMode",
    "CD",
    "Year",
    "Month",
    "Day",
    "Hour",
    "Minute",
    "Second",
    "Millisecond",
    "Week",
    "PlayTime",
    "PlayTimeReset",
    "NumberToString",
    "SaveDataCheck",
    "SaveDataDelete",
    "GraphicCreateSaveData",
    "SaveDataCopy",
    "SaveDataThumbnailChange",
    "SaveDataCommentChange",
    "SaveDataCommentGet",
    "SaveDataLoadToCallScript",
    "SaveDataLoadToDrawStop",
    "CDPlayTime",
    "CDSilentSet",
    "CDSilentGet",
    "SoundGroupSet",
    "SoundGroupVolumeSet",
    "SoundGroupVolumeGet",
    "SoundGroupSilentSet",
    "SoundGroupSilentGet",
    "SoundGroupAutomodeSkipSet",
    "SoundGroupAutomodeSkipGet",
    "SoundGroupRestrainTarget",
    "TextSpeedSet",
    "TextSpeedGet",
    "AutoSpeedSet",
    "AutoSpeedGet",
    "AutoModeCharactorWaitSet",
    "AutoModeCharactorWaitGet",
    "TransitionMode",
    "TransitionModeSet",
    "TransitionModeGet",
    "TransitionSkip",
    "TransitionSkipSet",
    "TransitionSkipGet",
    "FullScreenMode",
    "FullScreenModeSet",
    "FullScreenModeGet",
    "KeyWaitIcon",
    "KeyWaitIconPositionSet",
    "KeyWaitIconNumber",
    "SkipScrollSpeed",
    "ExitNoMessageSet",
    "ExitNoMessageGet",
    "MIDIPlay",
    "MIDIStop",
    "SpriteCreate",
    "SpriteCreateHide",
    "SpriteShow",
    "SpriteHide",
    "SpriteMove",
    "SpriteDelete",
    "SpriteIs",
    "MovieVolumeSet",
    "MovieVolumeGet",
    "CursorShow",
    "CursorHide",
    "CursorLoad",
    "CursorAutoHide",
    "Index",
    "WindowIconChange",
    "DebugModeCheck",
    "WindowAutoRegionMode",
    "WindowSizeXGet",
    "WindowSizeYGet",
    "WindowSizeSet",
    "WindowSizeVariableSet",
];

/// An operation's evaluated arguments.
#[derive(Clone, Copy)]
pub(crate) struct Args<'a>(pub &'a [Value]);
impl Args<'_> {
    pub fn len(&self) -> usize {
        self.0.len()
    }
    /// A number; texts and absent arguments count as zero.
    pub fn n(&self, i: usize) -> i32 {
        self.0.get(i).map_or(0, Value::integer)
    }
    pub fn some(&self, i: usize) -> Option<i32> {
        self.0.get(i).map(Value::integer)
    }
    pub fn s(&self, i: usize) -> String {
        self.0
            .get(i)
            .map_or(String::new(), |value| value.string().into_owned())
    }
    pub fn rect(&self, i: usize) -> [i32; 4] {
        [self.n(i), self.n(i + 1), self.n(i + 2), self.n(i + 3)]
    }
    pub fn list(&self, from: usize) -> Vec<i32> {
        self.0.iter().skip(from).map(Value::integer).collect()
    }
}

/// Where an operation was called.
#[derive(Clone, Copy)]
pub(crate) struct Site {
    pub pc: usize,
    /// The first argument is a label.
    pub label: bool,
}

type Answer = Result<Option<Flow>>;

impl Player {
    pub fn call(
        &mut self,
        h: &mut dyn HostServices,
        op: &str,
        args: &[Value],
        pc: usize,
        label: bool,
    ) -> Result<Flow> {
        let args = Args(args);
        let site = Site { pc, label };
        if let Some(flow) = self.graphics(h, op, args)? {
            return Ok(flow);
        }
        if let Some(flow) = self.story(h, op, args, site)? {
            return Ok(flow);
        }
        if let Some(flow) = self.sound(h, op, args)? {
            return Ok(flow);
        }
        if let Some(flow) = self.setup(op, args)? {
            return Ok(flow);
        }
        if let Some(flow) = self.system(h, op, args)? {
            return Ok(flow);
        }
        bail!("unknown Yuka operation {op}")
    }

    /// Resolves names a script computed; the operation runs again after it.
    fn need<'a>(&self, names: impl IntoIterator<Item = &'a str>) -> Result<Option<Flow>> {
        let missing: Vec<String> = names
            .into_iter()
            .filter(|name| !name.is_empty() && self.catalog.get(name).is_none())
            .map(str::to_owned)
            .collect();
        if missing.is_empty() {
            return Ok(None);
        }
        let volumes = self.volumes()?;
        let task = self.pool.spawn(move |cancel| {
            volumes.resolve(missing.iter().map(String::as_str), &cancel)
        })?;
        Ok(Some(Flow::Again(Wait::Resolve(task))))
    }
    /// A resolved picture. The script goes on without one the game lacks.
    pub fn picture(&self, name: &str) -> Option<Image> {
        let picture = self.found(name).and_then(|found| found.picture.clone());
        if picture.is_none() && !name.is_empty() {
            log::warn!("Yuka: no picture {name}");
        }
        Some(Image::new(name, picture?))
    }
}

/// Keeps a flag and answers with it; without an argument it only answers.
fn flag(slot: &mut bool, args: Args) -> Flow {
    if let Some(value) = args.some(0) {
        *slot = value != 0;
    }
    Flow::number(*slot)
}
fn number(slot: &mut i32, args: Args) -> Flow {
    if let Some(value) = args.some(0) {
        *slot = value;
    }
    Flow::number(*slot)
}
/// Colours beyond 24 bits mean the player's own.
fn colour(value: i32) -> i32 {
    if (0..=0xff_ffff).contains(&value) {
        value
    } else {
        -1
    }
}
