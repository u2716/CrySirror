// SPDX-License-Identifier: MPL-2.0
//! Runs an interpreter in tests, without a host.
use crate::{
    block::Text,
    desk::{Desk, Input, Machine},
    files::{Files, Halt, Names},
    fonts::Fonts,
    second::Second,
    sheet::{Art, Picture, Sheet},
    sound::Sounds,
    stage::bitmap,
    store::Store,
    third::Third,
    vars::Vars,
};
use crysirror_core::{
    Error, Result,
    path::{Mount, VfsPath},
    service::ClientStorage,
    state::ClientId,
};
use crysirror_tasks::TaskPool;
use serde_json::Value as Json;
use std::{collections::BTreeMap, sync::Arc};

#[derive(Default)]
struct Folder(BTreeMap<String, Vec<u8>>);
impl ClientStorage for Folder {
    fn read(&self, path: &VfsPath) -> Result<Vec<u8>> {
        self.0.get(path.relative()).cloned().ok_or(Error::NotFound)
    }
    fn write_atomic(&self, _: &VfsPath, _: &[u8]) -> Result<()> {
        Err(Error::ReadOnly)
    }
    fn remove(&self, _: &VfsPath) -> Result<()> {
        Err(Error::ReadOnly)
    }
    fn list(&self, _: Mount, folder: &str) -> Result<Vec<String>> {
        if folder.is_empty() { Ok(self.0.keys().cloned().collect()) } else { Err(Error::NotFound) }
    }
}

pub(crate) struct Bench {
    pub desk: Desk,
    pub machine: Box<dyn Machine>,
}

/// A picture of one colour.
pub(crate) fn plain(size: [i32; 2], colour: [u8; 3]) -> Vec<u8> {
    bitmap(size, &colour.repeat((size[0] * size[1]) as usize))
}

/// Pages with one command in each line for the first two generations, and
/// parameters before their command for the third.
pub(crate) fn script(head: &str, pages: &[(&str, &str)]) -> Text {
    let (head, more) = head.split_once("<Head End>").unwrap_or((head, ""));
    let more = if more.is_empty() { String::new() } else { format!("{more}\r\n<Head End>\r\n") };
    let mut out = format!("<Head=\"Comic\">\r\n{head}\r\nStartBook=b\r\nStartPage=1\r\n<Head End>\r\n{more}<Book=\"b\">\r\n");
    for (name, lines) in pages {
        out += &format!("<Page=\"{name}\">\r\n{lines}\r\n<Page End>\r\n");
    }
    Text::parse(&(out + "<Book End>\r\n"))
}

/// What an opaque drawing has at a point.
fn colour(layer: &Json, held: &[Arc<Picture>], [x, y]: [i32; 2]) -> Option<[u8; 3]> {
    let rect: [i32; 4] = serde_json::from_value(layer["rect"].clone()).unwrap();
    let crop: [i32; 4] = serde_json::from_value(layer["source_crop"].clone()).unwrap_or([0, 0, rect[2], rect[3]]);
    let at = [x - rect[0], y - rect[1]];
    if !(0..crop[2]).contains(&(at[0] - crop[0])) || !(0..crop[3]).contains(&(at[1] - crop[1])) {
        return None;
    }
    let paint = &layer["paint"];
    let rgba: [u8; 4] = match paint["kind"].as_str().unwrap() {
        "solid" => serde_json::from_value(paint["color"].clone()).unwrap(),
        "image" => {
            let own = held.iter().find(|own| paint["asset"] == own.asset.as_str())?;
            let uv: [f64; 4] = serde_json::from_value(layer["uv"].clone()).unwrap_or([0.0, 0.0, 1.0, 1.0]);
            let at: [usize; 2] = std::array::from_fn(|i| {
                let part = uv[i] + (uv[i + 2] - uv[i]) * (f64::from(at[i]) + 0.5) / f64::from(rect[i + 2]);
                (part * f64::from(own.size[i])) as usize
            });
            *own.pixels[(at[1] * own.size[0] as usize + at[0]) * 4..].first_chunk().unwrap()
        }
        "snapshot" => {
            let layers = paint["layers"].as_array().unwrap();
            return layers.iter().rev().find_map(|own| colour(own, held, at));
        }
        _ => return None,
    };
    (rgba[3] == 255).then_some([rgba[0], rgba[1], rgba[2]])
}

impl Bench {
    fn desk(files: &[(&str, Vec<u8>)]) -> Desk {
        let files = files.iter().map(|(name, bytes)| ((*name).to_owned(), bytes.clone())).collect();
        let names = Arc::new(Names::new(Arc::new(Folder(files)), vec![String::new()]));
        let pool = TaskPool::new("comicmaker-test", 1, 16).unwrap();
        Desk {
            now: 0,
            files: Files::new(ClientId(1), names, pool),
            sounds: Sounds::new(ClientId(1)),
            fonts: Fonts::new(None, None),
            store: Store::default(),
            vars: Vars::default(),
            ui: vec![],
            title: String::new(),
            questions: Default::default(),
            answer: None,
            chosen: None,
            cursor: 0,
            cursors: [false; 5],
        }
    }
    pub fn second(script: Text, files: &[(&str, Vec<u8>)]) -> Self {
        let mut desk = Self::desk(files);
        let machine = Box::new(Second::new(script, "game.cpf", &mut desk));
        Self { desk, machine }
    }
    pub fn third(script: Text, library: Option<Text>, files: &[(&str, Vec<u8>)]) -> Self {
        let mut desk = Self::desk(files);
        let machine = Box::new(Third::new(script, library, &mut desk));
        Self { desk, machine }
    }
    /// Lets time pass, with something the player did at the end of it.
    pub fn go(&mut self, time: u64, input: &Input) {
        self.desk.now += time;
        loop {
            match self.machine.step(&mut self.desk, input) {
                Ok(()) if self.desk.files.idle() => return,
                Ok(()) | Err(Halt::Wait) => self.desk.files.settle(),
                Err(Halt::Fail(error)) => panic!("{error:#}"),
            }
        }
    }
    pub fn pass(&mut self, time: u64) {
        self.go(time, &Input::default());
    }
    pub fn click(&mut self, at: [i32; 2]) {
        self.go(1, &Input { at, moved: true, ..Input::default() });
        self.go(1, &Input { at, click: true, any: true, ..Input::default() });
    }
    pub fn key(&mut self) {
        self.go(1, &Input { key: true, any: true, ..Input::default() });
    }
    /// Answers what has been asked.
    pub fn answer(&mut self, button: usize, field: Option<&str>) {
        let mut panel = self.desk.questions.pop_front().unwrap();
        if let Some(field) = field {
            panel.field = Some(field.into());
        }
        self.desk.answer = Some((panel, button));
        self.pass(1);
    }
    /// What the program told the player.
    pub fn told(&mut self) -> String {
        self.desk.questions.pop_front().map(|panel| panel.message).unwrap_or_default()
    }
    pub fn scene(&mut self) -> Sheet {
        self.machine.scene(&mut self.desk)
    }
    /// The colour that solid drawings and pictures leave at a point.
    pub fn at(&mut self, point: [i32; 2]) -> [u8; 3] {
        let scene = self.scene();
        let own = |art: &Art| colour(&art.json(), &art.held, point);
        scene.arts.iter().rev().find_map(own).unwrap_or_default()
    }
    pub fn value(&mut self, name: &str) -> i32 {
        self.desk.vars.value(name)
    }
}
