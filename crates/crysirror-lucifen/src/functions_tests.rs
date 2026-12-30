// SPDX-License-Identifier: MPL-2.0
//! Every native function of both interpreters has an answer.
use crate::{
    Config, Generation,
    player::{Boot, Files, Halt, Names, Player},
    save::Flags,
    store::Store,
};
use crysirror_core::{
    Error, Result,
    path::{Mount, VfsPath},
    service::{
        ClientStorage, FileSystem, FontHandle, FontInfo, FontJob, FontLibrary, FontLoadSpec, FontLoadState, HostServices,
    },
    state::{ClientId, Command},
};
use std::sync::Arc;

struct Nothing;
impl ClientStorage for Nothing {
    fn read(&self, _: &VfsPath) -> Result<Vec<u8>> {
        Err(Error::NotFound)
    }
    fn write_atomic(&self, _: &VfsPath, _: &[u8]) -> Result<()> {
        Ok(())
    }
    fn remove(&self, _: &VfsPath) -> Result<()> {
        Ok(())
    }
    fn list(&self, _: Mount, _: &str) -> Result<Vec<String>> {
        Ok(vec![])
    }
}
impl FileSystem for Nothing {
    fn read(&mut self, _: ClientId, _: &VfsPath) -> Result<Vec<u8>> {
        Err(Error::NotFound)
    }
    fn write_atomic(&mut self, _: ClientId, _: &VfsPath, _: &[u8]) -> Result<()> {
        Ok(())
    }
}
impl HostServices for Nothing {
    fn now_ms(&self) -> u64 {
        0
    }
    fn submit(&mut self, _: ClientId, _: &[Command]) -> Result<()> {
        Ok(())
    }
}

/// Fonts without a face; only empty texts can be drawn.
struct Blank;
impl FontLibrary for Blank {
    fn begin(&self, _: FontLoadSpec) -> Result<FontJob> {
        Err(Error::Unsupported("no face"))
    }
    fn status(&self, _: FontJob) -> Result<FontLoadState> {
        Err(Error::Unsupported("no face"))
    }
    fn is_loaded(&self, _: &str) -> Result<bool> {
        Ok(true)
    }
    fn release_job(&self, _: FontJob) -> Result<()> {
        Ok(())
    }
    fn release_font(&self, _: FontHandle) -> Result<()> {
        Ok(())
    }
    fn resolve(&self, _: &str) -> Result<Option<FontInfo>> {
        Ok(None)
    }
    fn line_height_for_em(&self, _: &str, em: f32) -> Result<f32> {
        Ok(em)
    }
}

fn player(generation: Generation) -> Player {
    let storage: Arc<dyn ClientStorage> = Arc::new(Nothing);
    let boot = Boot {
        machine: crate::tests::machine(),
        store: Store::load(storage.clone(), &Default::default()).unwrap(),
        flags: Flags::default(),
    };
    let config = Config {
        entry: "MAIN".into(),
        canvas: [800, 600],
        generation,
        program: "GAME.EXE".into(),
        identity: "GAME".into(),
    };
    let pool = crysirror_tasks::TaskPool::new("lucifen-test", 1, 4).unwrap();
    Player::new(ClientId(1), config, Files::new(Arc::new(Names::new(storage)), pool), boot).unwrap()
}

#[test]
fn no_function_is_missing() {
    let mut all = vec![];
    for (generation, count) in [(Generation::First, 798), (Generation::Second, 804)] {
        let mut missing = vec![];
        for id in 3..count {
            // Zeroed arguments, on a player of its own.
            let mut player = player(generation);
            let arguments = player.machine.memory.store(&[0; 128]).unwrap();
            if let Err(Halt::Fail(error)) = player.syscall(&mut Nothing, id, arguments) {
                let text = format!("{error:#}");
                if text.contains("is not implemented") || text.contains("unknown native") {
                    missing.push(format!("{id:x}"));
                }
            }
        }
        if !missing.is_empty() {
            all.push(format!("{generation:?}: {missing:?}"));
        }
    }
    assert!(all.is_empty(), "{all:?}");
}

#[test]
fn the_leader_of_a_group_is_number_zero() {
    let mut player = player(Generation::First);
    let mut call = |id: u32, a: &[i32]| {
        let mut arguments = [0; 128];
        for (to, value) in arguments.chunks_exact_mut(4).zip(a) {
            to.copy_from_slice(&value.to_le_bytes());
        }
        let at = player.machine.memory.store(&arguments).unwrap();
        player.syscall(&mut Nothing, id, at).ok().unwrap()
    };
    let cells = call(0xE3, &[120, 20, 32]);
    let leader = call(0x2AA, &[0, 0, cells, 2, 0xFFFF]);
    let other = call(0x2AA, &[0, 30, cells, 2, 0, leader, 2, 0]);
    let mut checked = |place| {
        assert_eq!(call(0x2DE, &[leader, place]), i32::from(place > 1) * 2);
        [call(0x2DA, &[leader]), call(0x2DA, &[other]), call(0x2DF, &[other])]
    };
    assert_eq!(checked(1), [0, 1, 1]);
    assert_eq!(checked(0), [1, 0, 0]);
    assert_eq!(checked(2), [1, 0, 0]);
}

#[test]
fn a_choice_stays_where_it_was_put() {
    let mut player = player(Generation::First);
    player.library = Some(Arc::new(Blank));
    let mut call = |id: u32, a: &[i32]| {
        let bytes: Vec<u8> = a.iter().chain(&[0; 32]).flat_map(|n| n.to_le_bytes()).collect();
        let at = player.machine.memory.store(&bytes).unwrap();
        match player.syscall(&mut Nothing, id, at) {
            Ok(value) => (value, player.widgets.list.values().map(|w| w.at[1]).next()),
            Err(Halt::Fail(error)) => panic!("SYS{id:X}: {error:#}"),
            Err(Halt::Wait) => panic!("SYS{id:X} waits"),
        }
    };
    let font = call(0xA3, &[0, 20]).0;
    let (choice, _) = call(0x2B3, &[40, 300, 700, 30, 0, font, 0]);
    for _ in 0..3 {
        for top in [285, 270, 255] {
            assert_eq!(call(0x309, &[choice, 0, -1, -1]), (0, Some(top)));
        }
        assert_eq!(call(0x2EA, &[choice]), (1, Some(300)));
    }
}

#[test]
fn a_pixel_gives_the_colour_that_is_left_out() {
    let mut player = player(Generation::First);
    let mut call = |id: u32, a: &[i32]| {
        let bytes: Vec<u8> = a.iter().chain(&[0; 32]).flat_map(|n| n.to_le_bytes()).collect();
        let at = player.machine.memory.store(&bytes).unwrap();
        player.syscall(&mut Nothing, id, at).ok().unwrap()
    };
    let bitmap = call(0xE3, &[4, 4, 32]);
    call(0x13E, &[bitmap, 0xFF00, 0xFFFF]);
    assert_eq!(call(0xF2, &[bitmap, 9, 0]), 1);
    assert_eq!(call(0xF2, &[bitmap, 3, 3]), 0);
    assert_eq!(player.stage.surfaces[&bitmap].key, Some([0, 255, 0]));
}

#[test]
fn a_hidden_screen_keeps_what_is_drawn_to_it() {
    let mut player = player(Generation::First);
    let mut call = |id: u32, a: &[i32]| {
        let bytes: Vec<u8> = a.iter().chain(&[0; 32]).flat_map(|n| n.to_le_bytes()).collect();
        let at = player.machine.memory.store(&bytes).unwrap();
        player.syscall(&mut Nothing, id, at).ok().unwrap()
    };
    let screen = call(0xEA, &[4, 4, 32]);
    call(0x13E, &[screen, 0xFF00, 0xFFFF]);
    let copy = player.source(screen).unwrap();
    assert_eq!(copy.sample(1, 1).colour[..3], [0, 255, 0]);
    // An update puts the empty view over it.
    player.stage.refresh(screen);
    assert_ne!(player.source(screen).unwrap().sample(1, 1).colour[..3], [0, 255, 0]);
}
