// SPDX-License-Identifier: MPL-2.0
//! `GamePart_PlayMusic`: five lanes of notes fall in time with a piece.
use crate::{
    keys as key,
    script::Value,
    stage::{Content, Glide, Image, Sprite, Stage},
    vm::{Player, Step},
    wait::Wait,
};
use anyhow::{Context, Result};
use crysirror_core::service::{HostServices};
use crysirror_tasks::Task;

/// Lane, time in milliseconds.
#[derive(Debug, Default, PartialEq)]
pub(crate) struct Chart {
    sound: String,
    success: i32,
    total: u64,
    lanes: [Vec<i64>; 5],
    background: i32,
}
impl Chart {
    pub fn parse(bytes: &[u8]) -> Self {
        let (text, _) = encoding_rs::SHIFT_JIS.decode_without_bom_handling(bytes);
        let mut chart = Self::default();
        let mut delay = 0;
        let mut last = 0;
        for line in text.lines() {
            let (name, value) = line.split_once(',').unwrap_or((line, ""));
            let number = value.trim().parse().unwrap_or(0);
            match name.trim() {
                "SoundFile" => chart.sound = value.trim().to_owned(),
                "SoundNameGraphic" => {}
                "BackGraphicType" => chart.background = number,
                "SuccessBorder" => chart.success = number,
                "MusicTotalTime" => chart.total = number.max(0) as u64,
                "StartDelay" => delay = i64::from(number),
                lane => {
                    let at = value.split(',').next().unwrap_or("").trim();
                    let at = at.parse::<i64>().unwrap_or(0);
                    if let (Ok(lane @ 1..=5), true) = (lane.parse::<usize>(), at != 0) {
                        chart.lanes[lane - 1].push(at + delay);
                        last = last.max(at);
                    }
                }
            }
        }
        if chart.total == 0 {
            chart.total = (delay + last + 5000).max(0) as u64;
        }
        chart
    }
}

enum Phase {
    Prepare(Task<Chart>),
    /// The panel slides in, waits for a click and slides out.
    Panel(u8),
    Play,
    Result,
    End,
}
pub(crate) struct GameWait {
    phase: Phase,
    chart: Chart,
    success: i32,
    speed: i64,
    other: [bool; 5],
    background: i32,
    began: u64,
    hits: i32,
    next: [usize; 5],
    notes: [Vec<u64>; 5],
    faces: [u64; 5],
    flashes: [u64; 5],
    kept: Option<Stage>,
}

const FOLDER: &str = "system\\game\\minigame_";
const LANES: [&str; 5] = ["red", "yellow", "white", "green", "blue"];
const PLAYERS: [&str; 5] = ["otome", "natumi", "yuduki", "megumi", "saki"];
const FACES: [[i32; 2]; 5] = [[9, 11], [79, 151], [9, 291], [79, 431], [9, 571]];
const FLASHES: [[i32; 2]; 5] = [[447, 501], [502, 492], [558, 491], [617, 492], [670, 500]];
const KEYS: [key::Bits; 5] = [key::KEY_Z, key::KEY_S, key::KEY_X, key::KEY_D, key::KEY_C];
const SOUND: i32 = -1;
const PANEL: i32 = 20;
/// Half the time in which a note can be hit.
const WINDOW: i64 = 150;

fn names() -> Vec<String> {
    let mut names = vec!["system\\black.png".to_owned()];
    names.extend((1..=6).map(|i| format!("{FOLDER}bg{i:02}.png")));
    for name in ["effect.ykg", "wait.png", "finish_good.png", "finish_bad.png"] {
        names.push(format!("{FOLDER}{name}"));
    }
    names.extend(LANES.map(|name| format!("{FOLDER}button_{name}.ykg")));
    names.extend(PLAYERS.map(|name| format!("{FOLDER}{name}.ykg")));
    names
}

/// `file[, success, speed, five picture choices, background]`.
pub(crate) fn begin(p: &Player, args: &[Value]) -> Result<Wait> {
    let n = |i: usize, default: i32| args.get(i).map_or(default, Value::integer);
    let file = args.first().context("no chart")?.string().into_owned();
    let volumes = p.volumes()?;
    let task = p.pool.spawn(move |cancel| {
        let bytes = volumes.read(&file, 1 << 20, &cancel)?;
        if bytes.is_none() {
            log::warn!("Yuka: no chart {file}");
        }
        let chart = Chart::parse(&bytes.unwrap_or_default());
        let mut names = names();
        names.push(chart.sound.clone());
        volumes.resolve(names.iter().map(String::as_str), &cancel)?;
        Ok(chart)
    })?;
    Ok(Wait::Game(Box::new(GameWait {
        phase: Phase::Prepare(task),
        chart: Chart::default(),
        success: n(1, -1),
        speed: i64::from(n(2, 6).max(1)),
        other: [3, 4, 5, 6, 7].map(|i| n(i, 0) != 0),
        background: n(8, 0),
        began: 0,
        hits: 0,
        next: [0; 5],
        notes: Default::default(),
        faces: [0; 5],
        flashes: [0; 5],
        kept: None,
    })))
}

fn image(p: &Player, name: &str) -> Image {
    let picture = p.found(name).and_then(|found| found.picture.clone());
    Image::new(name, picture.unwrap_or_default())
}
fn sprite(p: &mut Player, layer: i32, name: &str, at: [i32; 2], sequence: i32, now: u64) -> u64 {
    let image = image(p, name);
    let sprite = Sprite::new(image, sequence, at, 2, now);
    p.stage.add(layer, Content::Owned(sprite)).unwrap_or(0)
}

/// The horizontal place of a note at height `y`: the lanes spread downwards.
fn across(lane: usize, y: i64) -> i32 {
    let x = match lane {
        0 => 152 * y / 676 + 367,
        1 => 81 * y / 650 + 487,
        2 => 607,
        3 => 731 - 81 * y / 650,
        _ => 848 - 152 * y / 676,
    };
    x as i32
}

impl GameWait {
    fn set(&mut self, p: &mut Player, now: u64) {
        let canvas = p.stage.canvas;
        let mut stage = Stage::new(canvas);
        stage.resume(now);
        self.kept = Some(std::mem::replace(&mut p.stage, stage));
        let kind = if self.background > 0 {
            self.background
        } else {
            self.chart.background
        };
        let kind = if (2..=6).contains(&kind) { kind } else { 1 };
        let back = image(p, &format!("{FOLDER}bg{kind:02}.png"));
        let layer = p.stage.make(0);
        layer.image = Some(back);
        layer.visible = true;
        p.stage.make(10).visible = true;
        for lane in 0..5 {
            let first = if self.other[lane] { 3 } else { 0 };
            let name = format!("{FOLDER}{}.ykg", PLAYERS[lane]);
            self.faces[lane] = sprite(p, 0, &name, FACES[lane], first, now);
            let flash = sprite(p, 0, &format!("{FOLDER}effect.ykg"), FLASHES[lane], 1, now);
            p.stage.show_item(0, flash, false, now);
            if let Some(sprite) = p.stage.owned(0, flash) {
                sprite.mode = 4;
            }
            self.flashes[lane] = flash;
            let name = format!("{FOLDER}button_{}.ykg", LANES[lane]);
            for _ in 0..self.chart.lanes[lane].len() {
                let note = sprite(p, 10, &name, [610, 0], 0, now);
                p.stage.show_item(10, note, false, now);
                self.notes[lane].push(note);
            }
        }
        let picture = image(p, &format!("{FOLDER}wait.png"));
        let layer = p.stage.make(PANEL);
        layer.image = Some(picture);
        layer.transmittance = Glide::still(500.0);
        layer.at = [0.0, -720.0];
        layer.visible = true;
        layer.scroll_to([0, 0], 300.0);
    }
    fn face(&self, p: &mut Player, lane: usize, state: usize, now: u64) {
        let first = if self.other[lane] { 3 } else { 0 };
        if let Some(sprite) = p.stage.owned(0, self.faces[lane]) {
            sprite.sequence = first + state;
            sprite.restart(now);
        }
        p.stage.dirty = true;
    }
    fn play(&mut self, p: &mut Player, now: u64) {
        let elapsed = now.saturating_sub(self.began) as i64;
        for lane in 0..5 {
            for (i, note) in self.notes[lane].iter().enumerate() {
                let y = elapsed / self.speed + 536 - self.chart.lanes[lane][i] / self.speed;
                let gone = i < self.next[lane];
                let visible = (1..=719).contains(&y) && !(gone && self.hit(p, *note));
                p.stage.show_item(10, *note, visible, now);
                if let Some(sprite) = p.stage.owned(10, *note) {
                    sprite.at = [across(lane, y), y as i32];
                }
            }
            let Some(at) = self.chart.lanes[lane].get(self.next[lane]).copied() else {
                continue;
            };
            if elapsed > at + WINDOW {
                self.face(p, lane, 2, now);
                self.next[lane] += 1;
            } else if elapsed > at - WINDOW && p.input.pressed & KEYS[lane] != 0 {
                let note = self.notes[lane][self.next[lane]];
                if let Some(sprite) = p.stage.owned(10, note) {
                    // A hit note never shows again.
                    sprite.sequence = usize::MAX;
                }
                let flash = self.flashes[lane];
                p.stage.show_item(0, flash, false, now);
                p.stage.show_item(0, flash, true, now);
                self.face(p, lane, 1, now);
                self.hits += 1;
                self.next[lane] += 1;
            }
        }
        p.stage.dirty = true;
    }
    fn hit(&self, p: &mut Player, note: u64) -> bool {
        (p.stage.owned(10, note)).is_some_and(|sprite| sprite.sequence == usize::MAX)
    }
}

pub(crate) fn poll(p: &mut Player, h: &mut dyn HostServices, w: &mut GameWait) -> Result<Step> {
    let now = h.now_ms();
    match &mut w.phase {
        Phase::Prepare(task) => {
            let Some(chart) = task.try_take()? else {
                return Ok(Step::Pending);
            };
            w.chart = chart;
            if w.success < 0 {
                w.success = w.chart.success;
            }
            p.sounds.stop_all(h, 1000)?;
            w.set(p, now);
            w.phase = Phase::Panel(0);
            return Ok(Step::Nest(Wait::transition(p, h, 2, Some(1000), None)?));
        }
        Phase::Panel(step) => {
            let moving = p.stage.layer(PANEL).is_some_and(|layer| layer.scrolling());
            match step {
                0 if !moving => *step = 1,
                1 if p.input.pressed & (key::MOUSE_LEFT | key::ENTER) != 0 => {
                    *step = 2;
                    if let Some(layer) = p.stage.edit(PANEL) {
                        layer.scroll_to([0, -720], 300.0);
                    }
                }
                2 if !moving => {
                    p.stage.delete(PANEL);
                    let found = p.found(&w.chart.sound);
                    let profile = p.profile.clone();
                    p.sounds.load(SOUND, &w.chart.sound, found);
                    p.sounds.play(h, SOUND, &profile)?;
                    w.began = now;
                    w.phase = Phase::Play;
                }
                _ => {}
            }
        }
        Phase::Play => {
            w.play(p, now);
            if now >= w.began + w.chart.total {
                let good = w.hits >= w.success;
                let name = if good { "finish_good" } else { "finish_bad" };
                let picture = image(p, &format!("{FOLDER}{name}.png"));
                let layer = p.stage.make(100);
                layer.image = Some(picture);
                layer.visible = true;
                w.phase = Phase::Result;
                w.began = now;
                if good {
                    w.began += 1000;
                    return Ok(Step::Nest(Wait::transition(p, h, 2, Some(1000), None)?));
                }
                if let Some(layer) = p.stage.edit(100) {
                    layer.transmittance = Glide::still(100.0);
                    layer.at = [0.0, -720.0];
                    layer.scroll_to([0, 0], 300.0);
                }
            }
        }
        Phase::Result => {
            if now >= w.began + 3000 {
                let black = image(p, "system\\black.png");
                p.stage.layers.clear();
                let layer = p.stage.make(100);
                layer.image = Some(black);
                layer.visible = true;
                w.phase = Phase::End;
                return Ok(Step::Nest(Wait::transition(p, h, 2, Some(1000), None)?));
            }
        }
        Phase::End => {
            p.sounds.delete(h, SOUND, 0)?;
            if let Some(stage) = w.kept.take() {
                p.stage = stage;
                p.stage.resume(now);
            }
            return Ok(Step::Done(Some(Value::Num(w.hits))));
        }
    }
    Ok(Step::Pending)
}
