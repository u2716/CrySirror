// SPDX-License-Identifier: MPL-2.0 AND MIT
//! Scripts written by the tests, run on a host in memory.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;
use std::sync::Arc;

use super::movie::{Player, Progress};
use super::sound::{Output, Playback, Voice};
use super::*;

#[derive(Default)]
struct Log {
    files: BTreeMap<String, Vec<u8>>,
    saves: BTreeMap<String, Vec<u8>>,
    calls: Vec<String>,
    typed: String,
    keys: Vec<i32>,
    mouse: (i32, i32),
    buttons: i32,
    answer: Option<i32>,
    now: u32,
}

struct Fake(Rc<RefCell<Log>>, Speaker);
struct Speaker(Rc<RefCell<Log>>);

impl Output for Speaker {
    fn open(&mut self, _: Arc<[u8]>, music: bool) -> Voice {
        self.0.borrow_mut().calls.push(format!("open {music}"));
        1
    }
    fn close(&mut self, _: Voice) {}
    fn play(&mut self, v: Voice, how: Playback) {
        self.0.borrow_mut().calls.push(format!("play {v} {}", how.looping));
    }
    fn stop(&mut self, _: Voice) {}
    fn pause(&mut self, _: Voice, _: bool) {}
    fn volume(&mut self, _: Voice, volume: i32) {
        self.0.borrow_mut().calls.push(format!("volume {volume}"));
    }
    fn pan(&mut self, _: Voice, pan: i32) {
        self.0.borrow_mut().calls.push(format!("pan {pan}"));
    }
    fn speed(&mut self, _: Voice, speed: f32) {
        self.0.borrow_mut().calls.push(format!("speed {speed}"));
    }
    fn playing(&self, _: Voice) -> bool {
        true
    }
    fn pause_all(&mut self, _: bool) {}
}
impl Player for Speaker {
    fn open(&mut self, id: i32, _: Arc<[u8]>) -> Option<(i32, i32)> {
        self.0.borrow_mut().calls.push(format!("film {id}"));
        Some((2, 1))
    }
    fn close(&mut self, _: i32) {}
    fn play(&mut self, id: i32, from: u32) {
        self.0.borrow_mut().calls.push(format!("roll {id} {from}"));
    }
    fn pause(&mut self, _: i32, _: bool) {}
    fn stop(&mut self, _: i32) {}
    fn volume(&mut self, _: i32, _: i32) {}
    fn frame(&mut self, _: i32) -> Option<MovieFrame> {
        Some(MovieFrame { width: 2, height: 1, bgr: vec![1, 2, 3, 4, 5, 6] })
    }
    fn progress(&self, _: i32) -> Progress {
        Progress::Running
    }
    fn position(&self, _: i32) -> u32 {
        1234
    }
}

impl Host for Fake {
    fn read_file(&mut self, name: &str) -> Option<Arc<[u8]>> {
        self.0.borrow().files.get(name).map(|d| d.clone().into())
    }
    fn file_size(&mut self, name: &str) -> Option<u64> {
        self.0.borrow().files.get(name).map(|d| d.len() as u64)
    }
    fn member_size(&mut self, _: &str, name: &str) -> Option<u64> {
        self.file_size(name)
    }
    fn read_loose(&mut self, _: &str) -> Option<Arc<[u8]>> {
        None
    }
    fn loose_size(&mut self, name: &str) -> Option<u64> {
        name.ends_with(".dll").then_some(1)
    }
    fn begin_load(&mut self, _: &str) -> bool {
        false
    }
    fn poll_load(&mut self) -> Load {
        Load::Ready(None)
    }
    fn read_save(&mut self, name: &str) -> Option<Vec<u8>> {
        self.0.borrow().saves.get(name).cloned()
    }
    fn write_save(&mut self, name: &str, data: &[u8]) -> bool {
        self.0.borrow_mut().saves.insert(name.into(), data.into());
        true
    }
    fn delete_save(&mut self, name: &str) -> bool {
        self.0.borrow_mut().saves.remove(name).is_some()
    }
    fn save_time(&mut self, _: &str) -> Option<LocalTime> {
        None
    }
    fn program(&self) -> Option<String> {
        None
    }
    fn milliseconds(&self) -> u32 {
        self.0.borrow().now
    }
    fn local_time(&self) -> LocalTime {
        LocalTime::default()
    }
    fn set_title(&mut self, title: &str) {
        self.0.borrow_mut().calls.push(format!("title {title}"));
    }
    fn set_fullscreen(&mut self, _: bool) {}
    fn message_box(&mut self, _: &str, _: &str, _: i32) -> Option<i32> {
        self.0.borrow_mut().answer.take()
    }
    fn key_down(&self, key: i32) -> bool {
        self.0.borrow().keys.contains(&key)
    }
    fn mouse_buttons(&self) -> i32 {
        self.0.borrow().buttons
    }
    fn active(&self) -> bool {
        true
    }
    fn mouse(&self) -> (i32, i32) {
        self.0.borrow().mouse
    }
    fn set_mouse(&mut self, _: i32, _: i32) {}
    fn joystick(&self) -> Option<Joystick> {
        Some(Joystick { x: 0, y: 65535, buttons: 5 })
    }
    fn text_field(&mut self, _: Option<[i32; 4]>) {}
    fn typed(&mut self) -> String {
        std::mem::take(&mut self.0.borrow_mut().typed)
    }
    fn text_extent(&mut self, _: Option<&FontRequest>, text: &[u8]) -> (i32, i32) {
        (text.len() as i32 * 8, 16)
    }
    fn ascent(&mut self, _: Option<&FontRequest>) -> i32 {
        14
    }
    fn glyph(&mut self, _: Option<&FontRequest>, _: i32) -> Glyph {
        Glyph {
            width: 2,
            height: 2,
            origin_x: 0,
            origin_y: Some(2),
            advance: 8,
            pitch: 4,
            bits: vec![64; 8],
        }
    }
    fn faces(&mut self) -> Vec<Vec<u8>> {
        vec![b"Mono".to_vec()]
    }
    fn sound(&mut self) -> &mut dyn Output {
        &mut self.1
    }
    fn movies(&mut self) -> &mut dyn Player {
        &mut self.1
    }
    fn note(&mut self, text: &str) {
        self.0.borrow_mut().calls.push(format!("note {text}"));
    }
}

/// An operand.
#[derive(Clone, Copy)]
enum O {
    /// A constant.
    N(i32),
    /// Variable of bank G.
    G(u16),
    T(&'static str),
}
use O::{G, N, T};

#[derive(Default)]
struct Script(Vec<u8>);

impl Script {
    fn op(mut self, op: u16, operands: &[O]) -> Self {
        self.0.extend(op.to_le_bytes());
        for o in operands {
            match o {
                N(v) => {
                    self.0.push(4);
                    self.0.extend(v.to_le_bytes());
                }
                G(v) => {
                    self.0.push(2);
                    self.0.extend(v.to_le_bytes());
                }
                T(text) => {
                    self.0.push(0x10);
                    self.0.extend(to_sjis(text));
                    self.0.push(0);
                }
            }
        }
        self
    }
    fn vm(self, version: i32, log: &Rc<RefCell<Log>>) -> Vm {
        log.borrow_mut().files.insert("a.scn".into(), self.0);
        let host = Fake(log.clone(), Speaker(log.clone()));
        let mut vm = Vm::new(version, 8, 4, Box::new(host));
        assert!(vm.load_module(0, "a.scn", true));
        vm
    }
    /// Run up to the end of the task.
    fn run(self, log: &Rc<RefCell<Log>>) -> Vm {
        let mut vm = self.op(0x0000, &[N(0)]).vm(247, log);
        for _ in 0..4 {
            vm.run_frame(4).unwrap();
        }
        vm
    }
}

impl Vm {
    fn var(&self, n: u16) -> i32 {
        self.mem.i32(memory::G + 4 * i32::from(n))
    }
}

fn log() -> Rc<RefCell<Log>> {
    Rc::default()
}

const TEXT: i32 = 0x0100_0800;

#[test]
fn arithmetic_memory_and_cursors() {
    let vm = Script::default()
        .op(0x039e, &[N(7), G(1)])
        .op(0x0303, &[N(TEXT), N(0x1234_5678)])
        .op(0x030d, &[N(TEXT), N(4), N(0x9abc)])
        .op(0x02e4, &[N(TEXT)])
        .op(0x02e6, &[G(2)])
        .op(0x02e7, &[G(3)])
        .op(0x02e9, &[G(4)])
        .op(0x0306, &[N(TEXT + 4), G(5)])
        .op(0x0bd0, &[N(TEXT + 16), T("abcd"), N(3)])
        .op(0x0302, &[N(TEXT + 16), G(6)])
        .op(0x0302, &[N(TEXT + 16), G(7)])
        .op(0x039f, &[N(-2), G(7)])
        .op(0x0321, &[N(255), N(9)])
        .op(0x0320, &[N(0), N(0)])
        .run(&log());
    assert_eq!([vm.var(1), vm.var(2), vm.var(3), vm.var(4)], [0, 0x5678, 0x34, TEXT + 3]);
    assert_eq!([vm.var(5), vm.var(6)], [0x9abc, 0x0063_6261]);
    assert_eq!(vm.var(7), 0x0063_6261 * -2);
}

#[test]
fn files_are_written_when_they_are_closed() {
    let log = log();
    log.borrow_mut().saves.insert("a.dat".into(), b"0123456789".to_vec());
    let path = "C:\\ShiinaRio\\a.dat";
    let vm = Script::default()
        .op(0xaa82, &[])
        .op(0x0154, &[T(path), N(0xc000_0000u32 as i32), G(0), G(1), G(2), G(3)])
        .op(0x0159, &[G(3), N(-2), N(2), G(4)])
        .op(0x0157, &[G(3), T("abc"), N(3), G(5)])
        .op(0x0159, &[G(3), N(1), N(0), G(6)])
        .op(0x0156, &[G(3), N(TEXT), N(2), G(7)])
        .op(0x0155, &[G(3)])
        .run(&log);
    assert_eq!([vm.var(1), vm.var(4), vm.var(5), vm.var(6), vm.var(7)], [10, 8, 3, 1, 2]);
    assert_eq!(vm.mem.vec(TEXT, 2), b"12");
    assert_eq!(log.borrow().saves["a.dat"], b"01234567abc");
}

#[test]
fn flag_files_restore_their_banks() {
    let log = log();
    let game = "C:\\ShiinaRio\\flags";
    let mut vm = Script::default()
        .op(0xaa82, &[])
        .op(0x0139, &[T(game)])
        .op(0x013b, &[T("C:\\ShiinaRio\\system")])
        .op(0x0000, &[N(0)])
        .vm(247, &log);
    vm.mem.set8(memory::S + 999, 1);
    vm.mem.set32(memory::A + 3996, 77);
    vm.mem.set32(memory::B, -5);
    vm.run_frame(4).unwrap();
    let saves = log.borrow().saves.clone();
    assert_eq!((saves["flags"].len(), saves["system"].len()), (5008, 4008));
    // The bank is not stored as it is.
    assert_ne!(saves["system"][..4], (-5i32).to_le_bytes());
    let vm = Script::default()
        .op(0x0138, &[T(game)])
        .op(0x013a, &[T("C:\\ShiinaRio\\system")])
        .run(&log);
    assert_eq!(vm.mem.u8(memory::S + 999), 1);
    assert_eq!((vm.mem.i32(memory::A + 3996), vm.mem.i32(memory::B)), (77, -5));
}

#[test]
fn edit_controls_take_characters() {
    let log = log();
    let mut vm = Script::default()
        .op(0x0960, &[T("ab"), N(0), N(0), N(8), N(4), G(1)])
        .op(0x0034, &[])
        .op(0x0034, &[])
        .op(0x07a9, &[G(1), N(TEXT), N(5)])
        .op(0x07a8, &[G(1), T("x")])
        .op(0x07a9, &[G(1), N(TEXT + 16), N(5)])
        .op(0x097e, &[G(1)])
        .op(0x07a8, &[N(system::WINDOW), T("name")])
        .op(0x0000, &[N(0)])
        .vm(247, &log);
    vm.run_frame(1).unwrap();
    assert!(vm.take_picture().is_some());
    {
        let mut log = log.borrow_mut();
        (log.buttons, log.typed) = (1, "あcd".into());
        log.keys.push(8);
    }
    for _ in 0..8 {
        vm.run_frame(1).unwrap();
    }
    // Backspace took the b, and the d no longer fits into five bytes.
    assert_eq!(sjis(&vm.mem.cstr(TEXT)), "aあc");
    assert_eq!(vm.mem.cstr(TEXT + 16), b"x");
    assert_eq!(log.borrow().calls, ["title name"]);
}

#[test]
fn sound_controls() {
    let log = log();
    let mut wave = b"RIFF\0\0\0\0WAVEfmt \x10\0\0\0\x01\0\x01\0".to_vec();
    wave.extend(22050u32.to_le_bytes());
    wave.extend(44100u32.to_le_bytes());
    wave.extend(b"\x02\0\x10\0data");
    wave.extend(44100u32.to_le_bytes());
    log.borrow_mut().files.insert("s.wav".into(), wave);
    let vm = Script::default()
        .op(0x06a6, &[N(3), T("s.wav")])
        .op(0x06aa, &[N(3), N(-20000)])
        .op(0x06ab, &[N(3), N(44100)])
        .op(0x06ab, &[N(3), N(0)])
        .op(0x06a7, &[N(3), N(1)])
        .op(0x06af, &[N(3), G(1)])
        .op(0x06d6, &[T("s.wav"), N(0), G(2)])
        .op(0x06f0, &[G(2), G(3)])
        .run(&log);
    assert_eq!((vm.var(1), vm.var(3)), (5, 1000));
    let want = ["open false", "pan -10000", "speed 2", "speed 1", "play 1 true", "open true"];
    assert_eq!(log.borrow().calls, want);
}

#[test]
fn movies_are_placed_and_sought() {
    let log = log();
    log.borrow_mut().files.insert("m.mpg".into(), vec![0]);
    let mut vm = Script::default()
        .op(0x0546, &[N(1)])
        .op(0x05bd, &[N(2), T("m.mpg"), N(0), N(1)])
        .op(0x05ba, &[N(2), G(1)])
        .op(0x05c3, &[N(2), N(40)])
        .op(0x05c2, &[N(2), G(2)])
        .op(0x05b4, &[N(2), N(4), N(1), N(4), N(2)])
        .op(0x05be, &[N(2), N(-1)])
        .op(0x05bb, &[N(2), N(500)])
        .op(0x05ba, &[N(2), G(3)])
        .op(0x05c1, &[N(2)])
        .run(&log);
    assert_eq!([vm.var(1), vm.var(2), vm.var(3)], [-1, 40, 1234]);
    assert_eq!(log.borrow().calls, ["film 2", "roll 2 0", "roll 2 500"]);
    let picture = vm.take_picture().unwrap();
    let row = |y: usize| picture[(y * 8 + 4) * 3..(y * 8 + 8) * 3].to_vec();
    assert_eq!(row(1), [1, 2, 3, 1, 2, 3, 4, 5, 6, 4, 5, 6]);
    assert_eq!((row(2), row(0)), (row(1), vec![0; 12]));
}

#[test]
fn input_and_text_state() {
    let vm = Script::default()
        .op(0x03fc, &[G(1), G(2)])
        .op(0x049d, &[N(1)])
        .op(0x049c, &[G(3)])
        .op(0x04b8, &[N(6)])
        .op(0x04b7, &[G(4)])
        .op(0x007a, &[N(30), N(40), N(5)])
        .op(0x0079, &[G(5), G(6)])
        .op(0x00b4, &[N(11), N(12)])
        .op(0x00b5, &[G(7), G(8)])
        .op(0x00b6, &[N(13), N(14)])
        .op(0x00b7, &[G(9), G(10)])
        .op(0x04e7, &[G(11), G(12), G(13), G(14)])
        .op(0xfe2e, &[G(15)])
        .op(0xfe2f, &[])
        .op(0xfe2e, &[G(16)])
        .run(&log());
    let got: Vec<i32> = (1..=14).map(|n| vm.var(n)).collect();
    assert_eq!(got, [4 | 2, 5, 1, 6, 30, 40, 11, 12, 13, 14, 0, 0, 0, 0]);
    assert!(vm.var(15) != 0 && vm.var(15) == vm.var(16));
}

#[test]
fn a_message_box_waits_for_its_answer() {
    let log = log();
    let mut vm = Script::default()
        .op(0x0780, &[T("?"), T(""), N(4), G(1)])
        .op(0x0000, &[N(0)])
        .vm(247, &log);
    vm.run_frame(10).unwrap();
    assert_eq!(vm.running().len(), 1);
    log.borrow_mut().answer = Some(6);
    vm.run_frame(10).unwrap();
    assert_eq!((vm.var(1), vm.running().len()), (6, 0));
}

#[test]
fn waits_and_task_limits() {
    let log = log();
    let mut vm = Script::default()
        .op(0x000a, &[N(1)])
        .op(0x07bf, &[N(50)])
        .op(0x03b6, &[G(1)])
        .op(0x0000, &[N(0)])
        .vm(247, &log);
    vm.run_frame(10).unwrap();
    log.borrow_mut().now = 49;
    vm.run_frame(10).unwrap();
    assert_eq!(vm.var(1), 0);
    log.borrow_mut().now = 50;
    vm.run_frame(10).unwrap();
    assert_eq!(vm.var(1), 50);
}

#[test]
fn opcodes_without_a_known_meaning_stop_the_game() {
    let mut vm = Script::default().op(0x000e, &[N(0), N(0)]).vm(247, &log());
    let error = vm.run_frame(1).unwrap_err();
    assert_eq!((error.op, error.address), (0x000e, 0));
    assert_eq!(error.message, "Opcode without an implementation");
}

/// Two raw frames of four bytes a pixel, mixed half and quarter.
#[test]
fn pictures_are_mixed_by_weight() {
    let log = log();
    let mut vm = Script::default()
        .op(0x0563, &[
            N(3), N(0), N(1), N(0), N(1), N(0), N(0), N(0), N(2), N(0), N(0), N(0), N(9), N(9),
            N(128), N(64),
        ])
        .op(0x0000, &[N(0)])
        .vm(247, &log);
    let picture = |vm: &mut Vm, slot: i32, pixels: [i32; 2]| {
        // Frame count, frame; then size, place and row pointers.
        let at = vm.alloc(256).unwrap();
        let (frame, row) = (at + 32, at + 128);
        vm.mem.set32(at + 4, 1);
        vm.mem.set32(at + 8, frame);
        vm.mem.set32(frame, 2);
        vm.mem.set32(frame + 4, 1);
        let f = vm.frame(at, 0, false).unwrap();
        vm.mem.set32(f.row(0), row);
        vm.mem.set32(row, i32::MIN);
        vm.mem.set32(row + 8, pixels[0]);
        vm.mem.set32(row + 12, pixels[1]);
        vm.mem.set32(Vm::picture_slot(slot), at);
        row + 8
    };
    picture(&mut vm, 1, [0x4060_80ff, 0]);
    picture(&mut vm, 2, [0x2020_20ff, 0]);
    let to = picture(&mut vm, 3, [0x1111_1111, 0x2222_2222]);
    vm.run_frame(4).unwrap();
    assert_eq!(vm.mem.i32(to), 0x1111_1111);
    assert_eq!(vm.mem.i32(to + 4), 0x2838_48be);
}

/// Version and script modules of the game in `SHIINARIO_GAME`.
fn installed_modules() -> (i32, Vec<(String, Vec<u8>)>) {
    use crate::archive::{open_all, recovery};
    use crysirror_core::service::MemoryAssetReader;
    let folder = std::env::var("SHIINARIO_GAME").unwrap();
    let mut files: Vec<(String, Arc<dyn crysirror_core::service::AssetReader>)> = Vec::new();
    let mut profiles = Vec::new();
    let mut version = 247;
    for entry in std::fs::read_dir(folder).unwrap().map(Result::unwrap) {
        let name = entry.file_name().to_string_lossy().into_owned();
        let lower = name.to_lowercase();
        if lower.ends_with(".exe") {
            let data = std::fs::read(entry.path()).unwrap();
            if let Ok(p) = recovery::from_executable(&data) {
                profiles.push((name, p));
            }
        } else if lower == "rio.ini" {
            let data = std::fs::read(entry.path()).unwrap();
            version = crate::setup::Settings::parse(&data).unwrap().version;
        } else if lower.ends_with(".war") && entry.metadata().unwrap().len() < 1 << 27 {
            files.push((name, Arc::new(MemoryAssetReader(std::fs::read(entry.path()).unwrap().into()))));
        }
    }
    let (all, _) = open_all(files, profiles).unwrap();
    let mut modules = Vec::new();
    for archive in &all.archives {
        for entry in archive.entries.iter().filter(|e| e.name.to_lowercase().ends_with(".scn")) {
            modules.push((entry.name.clone(), archive.read(entry).unwrap()));
        }
    }
    (version, modules)
}

/// Reads the scripts of the game in `SHIINARIO_GAME` from the start on and
/// tells which opcodes have no handler.
#[test]
#[ignore = "needs an installed game"]
fn opcodes_of_an_installed_game() {
    let (version, modules) = installed_modules();
    let (mut missing, mut seen) = (BTreeMap::<u16, Vec<String>>::new(), BTreeMap::<u16, u32>::new());
    for (name, code) in modules {
        let size = code.len() as i32;
        let log = log();
        log.borrow_mut().files.insert("a.scn".into(), code);
        let mut vm = Vm::new(version, 800, 600, Box::new(Fake(log.clone(), Speaker(log))));
        assert!(vm.load_module(0, "a.scn", true));
        let base = vm.slots[0].base;
        let inside = |at: i32| (base..base + size).contains(&at);
        // Labels are constants relative to the module, as strings and
        // tables are, so a run counts only when it comes to its end.
        let (mut todo, mut done) = (vec![base], std::collections::BTreeMap::new());
        let mut tried = std::collections::BTreeSet::new();
        while let Some(start) = todo.pop() {
            if !tried.insert(start) || done.contains_key(&start) {
                continue;
            }
            let (mut at, mut run) = (start, Vec::new());
            let whole = loop {
                if done.contains_key(&at) {
                    break true;
                }
                let Ok(ins) = vm.decode(0, at) else { break false };
                let last = !ins.targets.is_empty() || matches!(ins.op, 0 | 0x0258 | 0x0267 | 0x026d);
                at += ins.length;
                run.push(ins);
                if last {
                    break true;
                }
                if !inside(at) {
                    break false;
                }
            };
            if !whole {
                if start == base {
                    println!("{}: the first run breaks at {:x}", name, at - base);
                }
                continue;
            }
            for ins in run {
                let constants = ins.args.iter().filter(|o| o.kind == 4 && o.relative).map(|o| o.value);
                let labels = constants.chain(ins.raw.iter().copied()).chain(ins.targets.iter().copied());
                todo.extend(labels.map(|v| base.wrapping_add(v)).filter(|v| inside(*v)));
                todo.extend(Some(ins.address + ins.length).filter(|v| inside(*v)));
                done.insert(ins.address, ins);
            }
        }
        for ins in done.values() {
            *seen.entry(ins.op).or_default() += 1;
            if ins.handler.is_none() {
                missing.entry(ins.op).or_default().push(format!("{}+{:x}", name, ins.address - base));
            }
        }
        let read: i32 = done.values().map(|i| i.length).sum();
        println!("{}: {} instructions, {read} of {size} bytes", name, done.len());
    }
    let rare: Vec<_> = seen.iter().filter(|(_, n)| **n < 3).map(|(op, _)| format!("{op:04X}")).collect();
    println!("seldom: {rare:?}");
    println!("{version}: {} opcodes, without a handler: {missing:x?}", seen.len());
}

/// Signatures of the routines in the game in `SHIINARIO_GAME`.
#[test]
#[ignore = "needs an installed game"]
fn routines_of_a_module() {
    for (name, code) in installed_modules().1 {
        let mut mem = super::memory::Memory::default();
        let base = 0x4000_0000;
        mem.write(base, &code);
        let mut seen = std::collections::BTreeSet::new();
        for at in 0..code.len().saturating_sub(7) {
            if code[at..].starts_with(&[0x76, 0x02, 0x84]) {
                let target = u32::from_le_bytes(code[at + 3..at + 7].try_into().unwrap());
                if (target as usize) < code.len() && seen.insert(target) {
                    let s: String = super::routine::signature(&mem, base + target as i32).iter().map(|b| format!("{b:02X}")).collect();
                    println!("{name} {target:05X} {s}");
                }
            }
        }
    }
}

/// Kernels against the x86 code of the game in `SHIINARIO_GAME`, all of
/// them or the routine at the offset `ONLY`.
#[test]
#[ignore = "needs an installed game"]
fn kernels_give_the_bytes_of_the_code() {
    use super::{kernels, native::Call, pixels};
    const DST: i32 = 0;
    const WORK: i32 = 0x20_0000;
    let mut seed = 0x1234_5678_9abc_def1u64;
    let mut random = move |n: i32| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        ((seed >> 20) % n as u64) as i32
    };
    let mut failed = 0;
    let (version, modules) = installed_modules();
    for (name, code) in modules {
        let mut seen = std::collections::BTreeSet::new();
        for at in 0..code.len().saturating_sub(7) {
            if !code[at..].starts_with(&[0x76, 0x02, 0x84]) {
                continue;
            }
            let target = u32::from_le_bytes(code[at + 3..at + 7].try_into().unwrap());
            if target as usize >= code.len() || !seen.insert(target) {
                continue;
            }
            let log = log();
            log.borrow_mut().files.insert("a.scn".into(), code.clone());
            let mut vm = Vm::new(version, 800, 600, Box::new(Fake(log.clone(), Speaker(log))));
            assert!(vm.load_module(0, "a.scn", true));
            let target = vm.slots[0].base + target as i32;
            let Some(kernel) = kernels::find(&vm.mem, target) else { continue };
            if std::env::var("ONLY").is_ok_and(|o| i32::from_str_radix(&o, 16).unwrap() != target - vm.slots[0].base) {
                continue;
            }
            let is = |k: kernels::Kernel| std::ptr::fn_addr_eq(kernel, k);
            let heap = vm.mem.allocate(0x40_0000).unwrap();
            let stack = heap + 0x3f_0000;
            let f = heap + 0x3e_0000;
            let (mut same, mut left, mut wrong) = (0, 0, Vec::new());
            for case in 0..400 {
                let picture: Vec<u8> = (0..0x3e_0000 / 8)
                    .flat_map(|_| {
                        let (a, b) = (random(i32::MAX) as u32, random(i32::MAX) as u32);
                        // Clear and full bytes are frequent.
                        let b = if case % 3 == 0 { b & 0xff00_ff00 } else { b };
                        [a.to_le_bytes(), b.to_le_bytes()].concat()
                    })
                    .collect();
                vm.mem.write(heap, &picture);
                let (dst, src) = (heap + DST, heap + 0x10_0000);
                let pitch = 640;
                let sixteenth = |r: &mut dyn FnMut(i32) -> i32| if r(3) == 0 { r(8) * 16 } else { r(128) };
                let (w, h) = (17 + random(1400), 17 + random(600));
                let args: Vec<i32> = if [pixels::subpixel32, pixels::subpixel32_without_last, pixels::subpixel32_weighted]
                    .into_iter()
                    .any(is)
                {
                    let p: Vec<i32> = (0..4).map(|_| sixteenth(&mut random)).collect();
                    vec![dst, pitch, p[0], p[1], w + 16, h + 16, src, pitch, p[2], p[3]]
                } else if is(pixels::enlarge32) || is(pixels::scale32_sse) {
                    let p: Vec<i32> = (0..4).map(|_| sixteenth(&mut random)).collect();
                    let (a, b) = (w + 32, h + 32);
                    let grow = |r: &mut dyn FnMut(i32) -> i32, v: i32| v + r(v * 2);
                    let (c, d) = (grow(&mut random, a).min(2300), grow(&mut random, b).min(2300));
                    let [dw, dh, sw, sh] = if is(pixels::enlarge32) { [c, d, a, b] } else { [a, b, c, d] };
                    vec![
                        dst, pitch, p[0], p[1], p[0] + dw, p[1] + dh, src, pitch, p[2], p[3], p[2] + sw, p[3] + sh,
                        heap + WORK, heap + WORK + 0x8_0000, heap + WORK + 0x10_0000, heap + WORK + 0x18_0000,
                    ]
                } else if is(pixels::blur32) {
                    vec![dst, pitch, 1 + random(90), 1 + random(60), src, pitch, random(12), random(12)]
                } else if is(pixels::blend32) || is(pixels::rule_alpha) {
                    let (upper, lower) = (random(300), random(256));
                    let (upper, lower) = if is(pixels::rule_alpha) { (upper.max(lower), lower) } else { (upper, lower) };
                    vec![dst, src, src + 0x8_0000, pitch, pitch, pitch, 1 + random(90), 1 + random(60), upper, lower, random(2)]
                } else if is(pixels::copy32) {
                    vec![dst, src, pitch, pitch, 1 + random(90), 1 + random(60)]
                } else if is(pixels::sepia) {
                    vec![dst, if random(2) == 0 { dst } else { src }, 24 + random(3000)]
                } else if is(pixels::saturation) {
                    vec![dst, if random(2) == 0 { dst } else { src }, 1 + random(1000), random(512) - 256]
                } else if is(pixels::compare16) {
                    let b = if random(2) == 0 { src } else { dst };
                    if b == src && random(2) == 0 {
                        let copy = vm.mem.vec(dst, 9);
                        vm.mem.write(src, &copy);
                    }
                    vec![dst, b]
                } else {
                    vec![random(i32::MAX), dst]
                };
                for (k, v) in args.iter().enumerate() {
                    vm.mem.set32(stack + 4 * k as i32, *v);
                }
                vm.mem.set32(f, 77);
                let call = Call { target, b: super::memory::B, f, stack };
                let before = vm.mem.vec(heap, 0x40_0000);
                let took = kernel(&mut vm, call);
                // Work buffers of the code are not part of its result.
                let result = |vm: &Vm| (vm.mem.vec(heap, WORK as usize), vm.mem.i32(f));
                let own = result(&vm);
                vm.mem.write(heap, &before);
                if !took {
                    assert_eq!(own.0, before[..WORK as usize], "a call that is left must not write");
                    left += 1;
                    continue;
                }
                vm.interpret(0, call).unwrap();
                let code = result(&vm);
                if own != code {
                    let at = own.0.iter().zip(&code.0).position(|(a, b)| a != b);
                    let place = at.map(|a| (a as i32 / pitch, a as i32 % pitch, &own.0[a & !3..][..12], &code.0[a & !3..][..12]));
                    let count = own.0.iter().zip(&code.0).filter(|(a, b)| a != b).count();
                    wrong.push(format!("case {case}: {count} bytes, row and byte {place:?}, {args:?}"));
                    continue;
                }
                same += 1;
            }
            println!("{name} {:05X}: {same} the same, {left} left, {} wrong", target - vm.slots[0].base, wrong.len());
            wrong.iter().take(4).for_each(|w| println!("  {w}"));
            failed += wrong.len();
        }
    }
    assert_eq!(failed, 0);
}

/// The filter of `blur32` against its sum written out, over a width that
/// compilers vectorize.
#[test]
fn a_blur_is_a_weighted_mean() {
    use super::{native::Call, pixels};
    let log = log();
    let mut vm = Vm::new(250, 800, 600, Box::new(Fake(log.clone(), Speaker(log))));
    let (w, h, rx, ry) = (37, 11, 3, 2);
    let pitch = w * 4;
    let heap = vm.mem.allocate(0x1_0000).unwrap();
    let (src, stack) = (heap + 0x4000, heap + 0x8000);
    let picture: Vec<u8> = (0..pitch * h).map(|i| (i * 73 + i / 7 * 31) as u8).collect();
    vm.mem.write(src, &picture);
    for (k, v) in [heap, pitch, w, h, src, pitch, rx, ry].into_iter().enumerate() {
        vm.mem.set32(stack + 4 * k as i32, v);
    }
    assert!(pixels::blur32(&mut vm, Call { target: 0, b: 0, f: 0, stack }));
    let pass = |from: &[u8], r: i32, across: bool| -> Vec<u8> {
        let scale = 256.0 / ((r + 1) * (r + 1) * 255 + 1) as f32;
        (0..pitch * h)
            .map(|i| {
                let (x, y, c) = (i % pitch / 4, i / pitch, i % 4);
                let sum: i32 = (-r..=r)
                    .map(|k| {
                        let (x, y) = if across { ((x + k).clamp(0, w - 1), y) } else { (x, (y + k).clamp(0, h - 1)) };
                        i32::from(from[(y * pitch + x * 4 + c) as usize]) * (r + 1 - k.abs())
                    })
                    .sum();
                (sum as f32 * scale) as u8
            })
            .collect()
    };
    assert_eq!(vm.mem.vec(heap, (pitch * h) as usize), pass(&pass(&picture, rx, true), ry, false));
}

#[test]
fn a_library_beside_the_archives_has_a_handle() {
    let log = log();
    let mut vm = Vm::new(250, 800, 600, Box::new(Fake(log.clone(), Speaker(log))));
    let name = vm.mem.allocate(16).unwrap();
    vm.mem.write_cstr(name, b"a.dll");
    assert_ne!(vm.library_call("kernel32", "LoadLibraryA", &[name]), Some(0));
    vm.mem.write_cstr(name, b"a.txt");
    assert_eq!(vm.library_call("kernel32", "LoadLibraryA", &[name]), Some(0));
    assert_eq!(vm.library_call("kernel32", "NoSuchCall", &[]), None);
}
