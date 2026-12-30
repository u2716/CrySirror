// SPDX-License-Identifier: MPL-2.0
use super::install::{Driver, Files};
use super::*;
use crate::{
    keys as key,
    script::{Script, Token, Value, calculate},
    settings::{Font, Profile, Settings},
    stage::{Content, Glide, Stage},
    text::{Put, Setter},
    vm::Player,
    zones::{Touch, Zone, Zones},
};
use anyhow::Context;
use crysirror_core::service::buttons;
use std::collections::BTreeMap;

fn fixture() -> Vec<u8> {
    let mut bytes = b"YKS001\0\0".to_vec();
    for word in [
        48u32, 0, 48, 3, 60, 2, 92, 10, 0, 0, 0, 1, 1, 0, 0, 0, 0, 5, 0, 7, 0,
    ] {
        bytes.extend(word.to_le_bytes())
    }
    bytes.extend(b"StrOut\0Hi\0");
    bytes
}
#[test]
fn native_yks_literal_tables() -> Result<()> {
    let bytes = fixture();
    let script = Script::parse(&bytes)?;
    assert!(matches!(script.token(0)?,Token::Function(name) if name=="StrOut"));
    assert!(matches!(script.token(2)?,Token::Constant(Value::Text(value)) if value=="Hi"));
    for i in 0..bytes.len() {
        assert!(Script::parse(&bytes[..i]).is_err());
    }
    for i in [16, 20, 24, 28, 32, 36, 48, 52, 56, 60, 64, 76, 84] {
        let mut invalid = bytes.clone();
        invalid[i..i + 4].fill(255);
        assert!(Script::parse(&invalid).is_err(), "offset {i}");
    }
    Ok(())
}
#[test]
fn comparison_and_wrapping() -> Result<()> {
    use Value::Num;
    let two = |a: i32, op: &str, b: i32| calculate(&[Num(a), Num(b)], &[op]);
    assert_eq!(two(i32::MAX, "+", 1)?, Some(Num(i32::MIN)));
    assert_eq!(two(4, "=", 4)?, Some(Num(1)));
    assert_eq!(two(4, "<", 4)?, Some(Num(0)));
    Ok(())
}

/// Writes a script from a source of one token a word: `@name` calls with the
/// arguments up to `;`, `#name` and braces are control words, `$bank:3` and
/// `$bank$:3` are variables, digits and quoted texts are constants.
fn assemble(source: &str) -> Vec<u8> {
    let mut pool: Vec<u8> = vec![0; 4];
    let mut rows: Vec<[u32; 4]> = vec![];
    let mut code: Vec<u32> = vec![];
    let text = |pool: &mut Vec<u8>, value: &str| {
        let at = pool.len() as u32;
        pool.extend(encoding_rs::SHIFT_JIS.encode(value).0.as_ref());
        pool.push(0);
        at
    };
    let mut calls: Vec<usize> = vec![];
    // The cell bare literals and `&bank` share.
    pool.extend([0; 4]);
    for word in source.split_whitespace() {
        if word == ";" {
            let at = calls.pop().unwrap();
            code[at] = (code.len() - at - 1) as u32;
            continue;
        }
        let row = if let Some(name) = word.strip_prefix('@') {
            [0, text(&mut pool, name), 0, 0]
        } else if let Some(name) = word.strip_prefix('"') {
            [5, 0, text(&mut pool, name.trim_end_matches('"')), 0]
        } else if let Some(name) = word.strip_prefix('$') {
            let (bank, index) = name.split_once(':').unwrap();
            let (kind, bank) = match bank.strip_suffix('$') {
                Some(bank) => (9, bank),
                None => (8, bank),
            };
            let name = text(&mut pool, bank);
            pool.resize(pool.len().next_multiple_of(4), 0);
            let at = pool.len() as u32;
            pool.extend(index.parse::<i32>().unwrap().to_le_bytes());
            [kind, name, 0, at]
        } else if let Some(bank) = word.strip_prefix('&') {
            [8, text(&mut pool, bank), 0, 4]
        } else if word == "0" && calls.is_empty() {
            [4, 0, 4, 0]
        } else if let Ok(number) = word.parse::<i32>() {
            pool.resize(pool.len().next_multiple_of(4), 0);
            let at = pool.len() as u32;
            pool.extend(number.to_le_bytes());
            [4, 0, at, 0]
        } else {
            [1, text(&mut pool, word), 0, 0]
        };
        code.push(rows.len() as u32);
        if word.starts_with('@') {
            calls.push(code.len());
            code.push(0);
        }
        rows.push(row);
    }
    assert!(calls.is_empty());
    let index = 48 + code.len() * 4;
    let data = index + rows.len() * 16;
    let mut bytes = b"YKS001\0\0".to_vec();
    let header = [
        48,
        0,
        48,
        code.len(),
        index,
        rows.len(),
        data,
        pool.len(),
        0,
        0,
    ];
    for word in header.map(|n| n as u32).into_iter().chain(code) {
        bytes.extend(word.to_le_bytes());
    }
    for word in rows.into_iter().flatten() {
        bytes.extend(word.to_le_bytes());
    }
    bytes.extend(pool);
    bytes
}

struct Run {
    host: Driver,
    player: Player,
}
impl Run {
    fn new(scripts: &[(&str, &str)]) -> Result<Self> {
        let files = scripts
            .iter()
            .map(|(name, source)| (name.to_string(), assemble(source)))
            .collect();
        let config = Config {
            roots: vec![String::new()],
            entry: "start.yks".into(),
            canvas: [640, 480],
        };
        Ok(Self {
            host: Driver::new(Files::memory(files)),
            player: Player::new(ClientId(1), config)?,
        })
    }
    fn step(&mut self, pressed: u64, at: [i32; 2]) -> Result<()> {
        let input = InputFrame {
            buttons_pressed: pressed,
            buttons_down: pressed,
            pointer_x: at[0],
            pointer_y: at[1],
        };
        self.host.clock += 16;
        self.player.tick(&mut self.host, input, 4096)?;
        Ok(())
    }
    /// Runs until the player waits for `name`, or ends.
    fn until(&mut self, name: &str) -> Result<()> {
        for _ in 0..2000 {
            let wait = self.player.waits.last().map(wait::Wait::name);
            if wait == Some(name) || self.player.halted {
                return Ok(());
            }
            if VmAdapter::preparation_pending(&self.player) {
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
            self.step(0, [-1, -1])?;
        }
        anyhow::bail!("no {name}: {:?}", String::from_utf8(self.player.diagnostics()))
    }
    fn flag(&self, index: i32) -> i32 {
        let slot = script::Slot::Named("Flag".into(), index, false);
        self.player.shared.get(&slot).map_or(0, Value::integer)
    }
}

const TEXT: &str = "@DefaultFontSet 0 \"face\" 20 0 ; @GraphicTextRect 0 0 0 640 480 ;
    @GraphicLoad 0 \"\" ; @GraphicTextRect 0 10 10 210 110 ; @TextWindowSet 0 ;
    @SelectPosition 0 ;";

#[test]
fn branches_and_calls() -> Result<()> {
    let mut run = Run::new(&[
        (
            "start.yks",
            "$Flag:1 @= 2 + 3 ;
             @If $Flag:1 ; { $Flag:2 @= 7 ; } else { $Flag:2 @= 8 ; }
             @If 0 ; { $Flag:3 @= 7 ; } else { $Flag:3 @= 8 ; }
             @ScriptCall \"empty.yks\" ;
             $Flag:4 @ScriptCall \"sub.yks\" ; $Flag:5 @= 9 ;",
        ),
        ("sub.yks", "$Flag:6 @= 1 ; @Return 44 ; $Flag:6 @= 2 ;"),
        // Games ship scripts without a single instruction.
        ("empty.yks", ""),
    ])?;
    run.until("never")?;
    let flags = [1, 2, 3, 4, 5, 6].map(|i| run.flag(i));
    assert_eq!(flags, [5, 7, 8, 0, 9, 1]);
    Ok(())
}

#[test]
fn a_written_literal_indexes_the_variable_that_shares_its_cell() -> Result<()> {
    // `&Flag` is a variable whose index is the literal before it.
    let mut run = Run::new(&[(
        "start.yks",
        "$Flag:7 @= 70 ; $Flag:1 @= 5 ;
         0 @= $Flag:1 + 2 ; $Flag:2 @= &Flag ; &Flag @= 71 ;
         0 @= 9 ; &Flag @= 90 ;",
    )])?;
    run.until("never")?;
    assert_eq!([2, 7, 9, 0].map(|i| run.flag(i)), [70, 71, 90, 0]);
    Ok(())
}

#[test]
fn a_choice_runs_its_own_block() -> Result<()> {
    let source = format!(
        "{TEXT} $Flag:1 @Select ; {{
            @Case \"one\" ; {{ $Flag:2 @= 1 ; }}
            @Case2 0 \"no\" ; {{ $Flag:2 @= 9 ; }}
            @MouseCase 300 300 400 400 ; {{ $Flag:2 @= 2 ; }}
            @MouseKeyCase 2 -9999 -9999 9999 9999 -1 -1 -1 -1 -1 -1 ; {{ $Flag:2 @= 3 ; }}
        }} $Flag:3 @= 5 ;"
    );
    for (keys, at, number, block) in [
        ([buttons::MOUSE_LEFT, 0, 0], [350, 350], 2, 2),
        ([buttons::MOUSE_RIGHT, 0, 0], [350, 350], 3, 3),
        ([buttons::DOWN, buttons::ENTER, 0], [-1, -1], 1, 1),
        ([buttons::DOWN, buttons::DOWN, buttons::ENTER], [-1, -1], 2, 2),
    ] {
        let mut run = Run::new(&[("start.yks", &source)])?;
        run.until("select")?;
        run.step(0, [-1, -1])?;
        for key in keys {
            if !run.player.halted {
                run.step(key, at)?;
            }
        }
        run.until("never")?;
        assert_eq!([1, 2, 3].map(|i| run.flag(i)), [number, block, 5]);
    }
    Ok(())
}

#[test]
fn a_timed_block_interrupts_a_selection() -> Result<()> {
    let source = format!(
        "{TEXT} $Flag:1 @Select 400 ; {{
            @MouseCase 300 300 400 400 ; {{ $Flag:2 @= 2 ; }}
            @TimeInterrupt 100 ; {{ $Flag:4 @= 6 ; @Wait 5000 ; }}
        }} $Flag:3 @= 5 ;"
    );
    let mut run = Run::new(&[("start.yks", &source)])?;
    run.until("never")?;
    assert_eq!([1, 2, 3, 4].map(|i| run.flag(i)), [0, 0, 5, 6]);
    assert!(run.host.clock < 2000);
    Ok(())
}

#[test]
fn text_is_kept_and_a_save_continues_from_it() -> Result<()> {
    let source = format!(
        "{TEXT} @DefaultTextWindowGroup 0 ; @GlobalNothing ; @TextSpeedSet 0 ;
        $Flag:1 @= 3 ; @StrOut \"abc\" ; @KeyWait ; @PF ;
        $Flag:1 @= 4 ; @StrOut \"next\" ; @KeyWait ;"
    )
    .replace("@GlobalNothing ;", "");
    let mut run = Run::new(&[("start.yks", &source)])?;
    run.until("key")?;
    run.step(0, [-1, -1])?;
    let at = run.player.frame()?.pc;
    let wait_at = at - 2;
    run.player.autosave = Some(Arc::new(save::Checkpoint::take(&mut run.player, wait_at)?));
    let flow = save::save(&mut run.player, &mut run.host, 7, "note".into())?;
    let vm::Flow::Wait(wait) = flow else {
        anyhow::bail!("a save takes time")
    };
    run.player.waits.push(wait);
    run.until("key")?;
    assert_eq!(run.player.slots.heads[&7].comment, "note");
    run.step(buttons::MOUSE_LEFT, [5, 5])?;
    run.until("key")?;
    assert_eq!(run.flag(1), 4);
    assert_eq!(run.player.history.len(), 1);
    let load = save::begin_load(&run.player, 7)?;
    run.player.waits.push(load);
    run.until("never").ok();
    assert_eq!(run.flag(1), 3);
    assert_eq!(run.player.stage.layer(0).context("layer")?.text(), "abc");
    Ok(())
}

#[test]
fn a_transition_starts_from_what_was_drawn_before_the_stop() -> Result<()> {
    let source = format!(
        "{TEXT} @TextSpeedSet 0 ; @StrOut \"abc\" ; @KeyWait ;
        @PF ; @DrawStop ; @StrOut \"next\" ; @Transition 2 500 ;
        @DrawStop ; @StrOut \"more\" ; @Transition 2 500 ; @KeyWait ;"
    );
    let mut run = Run::new(&[("start.yks", &source)])?;
    run.until("key")?;
    run.step(0, [-1, -1])?;
    run.host.sent.clear();
    run.step(buttons::MOUSE_LEFT, [5, 5])?;
    run.until("transition")?;
    let [(cleared, first), (faded, second)] = run.host.sent.as_slice() else {
        anyhow::bail!("{:?}", run.host.sent)
    };
    assert_eq!(first["layers"][0]["op"], "remove");
    assert_eq!(second["layers"][0]["op"], "transition");
    assert_eq!(second["layers"][1]["op"], "put");
    // The cleared page is a frame of its own, which the fade starts from.
    assert!(cleared < faded);
    let faded = *faded;
    run.host.sent.clear();
    run.until("key")?;
    // So is the end of a fade that another one follows.
    assert_eq!(run.host.sent[0].1["layers"][0]["op"], "transition");
    assert!(run.host.sent[0].0 > faded);
    Ok(())
}

#[test]
fn history_entries_keep_their_distance() -> Result<()> {
    let source = format!(
        "{TEXT} @GraphicLoad 1 \"\" ; @GraphicTextRect 1 50 13 400 40 ; @FontSet 1 0 ;
        @GraphicLoadHide 9 \"\" ; @HistoryWindowSet 9 75 40 600 400 ;
        @DefaultTextWindowGroup 1 0 ; @TextSpeedSet 0 ;
        @StrOut 1 \"name\" ; @StrOut \"one\" ; @PF ; @StrOut \"two\" ; @PF ; @HistoryMode ;"
    );
    let mut run = Run::new(&[("start.yks", &source)])?;
    run.until("history")?;
    run.step(0, [-1, -1])?;
    let layer = run.player.stage.layer(9).context("layer")?;
    let places: Vec<_> = layer
        .items
        .iter()
        .filter_map(|item| match &item.content {
            Content::Text(_, glyphs) => Some(glyphs[0].at),
            _ => None,
        })
        .collect();
    // A name sits right over its words; thirty pixels part the entries.
    assert_eq!(places, [[75, 40], [75, 60], [75, 110]]);
    Ok(())
}

/// Every operation either original registers, `if` twice.
const NATIVE: &str = include_str!("native_ops.txt");

#[test]
fn every_native_operation_is_known() -> Result<()> {
    let mut run = Run::new(&[("start.yks", "@Wait 100000 ;")])?;
    run.until("time")?;
    let mut count = 0;
    let args: Vec<Value> = [0, 0, 0, 1, 1, 0, 0].map(Value::Num).to_vec();
    for op in NATIVE.split_whitespace().filter(|op| *op != "=") {
        for args in [&args[..0], &args] {
            let frame = run.player.frames[0].clone();
            let result = run.player.call(&mut run.host, op, args, 0, false);
            if let Err(error) = result {
                let error = format!("{error:#}");
                assert!(!error.contains("unknown Yuka operation"), "{error}");
            }
            run.player.frames = vec![frame];
            run.player.text_box = None;
        }
        count += 1;
    }
    assert_eq!(count, 356);
    for op in ops::INTERRUPT {
        assert!(NATIVE.split_whitespace().any(|name| name == *op), "{op}");
    }
    Ok(())
}

#[test]
fn lines_wrap_and_marks_hang() {
    let profile = Profile::parse(b"");
    let mut settings = Settings::new(&profile);
    settings.fonts.insert(0, Font::default());
    let mut stage = Stage::new([640, 480]);
    let layer = stage.make(0);
    // Four full-width characters fit, for two lines.
    layer.pen.rect = [0, 0, 100, 60];
    let setter = Setter {
        settings: &settings,
        profile: &profile,
        flag: &|_| 0,
        now: 0,
    };
    let text: Vec<char> = "あいうえ。おかきくけこ".chars().collect();
    let mut used = 0;
    let mut full = false;
    while used < text.len() {
        match setter.put(&mut stage, 0, &text[used..], false) {
            Put::Used(n) => used += n,
            Put::Full => {
                full = true;
                break;
            }
        }
    }
    let Some(Content::Text(_, glyphs)) = stage.layer(0).map(|l| l.items[0].content.clone()) else {
        panic!("no text")
    };
    let mark = glyphs.iter().find(|glyph| glyph.character == '。').unwrap();
    assert_eq!(mark.at[1], 0, "a full stop stays on its line");
    let next = glyphs.iter().find(|glyph| glyph.character == 'お').unwrap();
    assert_eq!(next.at, [0, 24]);
    assert!(full, "the third line does not fit");
}

#[test]
fn zones_follow_arrows_and_the_last_hit_wins() {
    let settings = Settings::new(&Profile::parse(b""));
    let mut stage = Stage::new([640, 480]);
    let zone = |rect| Zone {
        rect: Some(rect),
        ..Zone::default()
    };
    let mut zones = Zones {
        list: vec![
            zone([0, 0, 100, 34]),
            zone([0, 35, 100, 70]),
            zone([200, 0, 300, 34]),
            zone([0, 0, 10, 10]),
        ],
        ..Zones::default()
    };
    let mut go = |pressed: key::Bits, at| {
        let touch = Touch {
            down: pressed,
            pressed,
            at,
        };
        let answer = zones.poll(&mut stage, &settings, touch, true, 0);
        (answer.fired, zones.current)
    };
    assert_eq!(go(0, [34, 34]), (None, Some(0)));
    assert_eq!(go(key::DOWN, [34, 34]), (None, Some(1)));
    assert_eq!(go(key::UP, [34, 34]).1, Some(0));
    assert_eq!(go(key::RIGHT, [34, 34]), (None, Some(2)));
    assert_eq!(go(key::ENTER, [34, 34]), (Some(2), Some(2)));
    assert_eq!(go(key::MOUSE_LEFT, [5, 5]), (Some(3), Some(3)));
    assert_eq!(go(key::MOUSE_LEFT, [500, 5]).0, None);
}

#[test]
fn glides_stop_at_their_target() {
    let mut stage = Stage::new([640, 480]);
    stage.advance(1000, 1.0, &mut || 0);
    let layer = stage.make(3);
    layer.visible = true;
    layer.transmittance = Glide::still(1000.0);
    layer.transmittance.to(0.0, 100);
    layer.scroll_to([50, 0], 100.0);
    stage.advance(1050, 1.0, &mut || 0);
    assert_eq!(stage.layers[&3].transmittance.value, 500.0);
    assert_eq!(stage.layers[&3].at, [25.0, 0.0]);
    stage.advance(1300, 1.0, &mut || 0);
    assert_eq!(stage.layers[&3].transmittance, Glide::still(0.0));
    assert_eq!(stage.layers[&3].at, [50.0, 0.0]);
    assert!(!stage.layers[&3].scrolling());
}

#[test]
fn native_dates() {
    let time = crysirror_core::service::CivilTime::from_unix_ms(ClientId(1), 0, 9 * 3600).unwrap();
    let date = save::date("%4.4d/%2.2d/%2.2d %2.2d:%2.2d", &[1, 3, 4, 12, 13], &time);
    assert_eq!(date, "1970/01/01 09:00");
    assert_eq!(save::date("%02d%%%3d", &[2, 4], &time), "70%  1");
}

#[test]
fn transitions_change_every_pixel_in_order() {
    let mut names = BTreeMap::new();
    for kind in 1..=32 {
        let plan = effect::plan(kind, [64, 48], None, &mut || 5);
        let name = match plan {
            effect::Plan::Cut => "cut",
            effect::Plan::Fade => "fade",
            effect::Plan::Rule { rgba, .. } => {
                assert_eq!(rgba.len(), 64 * 48 * 4);
                "rule"
            }
            effect::Plan::Leave(pieces) => {
                let area: i32 = pieces.iter().map(|p| p.window[2] * p.window[3]).sum();
                assert_eq!(area, 64 * 48);
                "leave"
            }
        };
        *names.entry(name).or_insert(0) += 1;
    }
    assert_eq!(names, BTreeMap::from([("fade", 1), ("leave", 6), ("rule", 25)]));
}

#[test]
fn volumes_follow_the_native_curves() {
    let near = |a: f32, b: f32| assert!((a - b).abs() < 1e-3, "{a} {b}");
    let curve = Profile::parse(b"SoundVolumeType = 1");
    near(curve.sound_gain(1.0), 1.0);
    near(curve.sound_gain(0.5), 0.5f32.powf(1.25));
    near(curve.movie_gain(0.5), 0.5f32.powf(5.0 / 3.0));
    near(curve.sound_gain(0.0), 0.0);
    // Without the setting a tenth of the range is ten decibels.
    near(Profile::parse(b"").sound_gain(0.8), 0.1);
}

#[test]
fn a_save_brings_its_last_selection_along() -> Result<()> {
    let choice = |n: i32| {
        format!("$Flag:1 @= {n} ; @Select ; {{ @MouseCase 0 0 99 99 ; {{ $Flag:2 @= {n} ; }} }}")
    };
    let source = format!(
        "{TEXT} {} @SaveDataSave 5 \"\" ; @Wait 500 ; {} @SaveDataLoad 5 ;",
        choice(1),
        choice(2)
    );
    for (ini, expected) in [("SaveDataIntoSelectPointData = 1", 1), ("", 2)] {
        let mut run = Run::new(&[("start.yks", &source)])?;
        run.host = Driver::new(Files::memory(
            [
                ("start.yks".to_owned(), assemble(&source)),
                ("default.ini".to_owned(), ini.as_bytes().to_vec()),
            ]
            .into(),
        ));
        for n in 1..=2 {
            // The selection writes its slot, then opens.
            run.until("save")?;
            run.until("select")?;
            run.step(0, [-1, -1])?;
            assert_eq!(run.flag(1), n);
            run.step(buttons::MOUSE_LEFT, [50, 50])?;
            if n == 1 {
                run.until("time")?;
            }
        }
        run.until("load")?;
        run.until("time")?;
        assert_eq!(run.flag(1), 1);
        // Going back leads to the selection before the save, not to the later one.
        let load = save::begin_load(&run.player, save::SELECTION)?;
        run.player.waits.push(load);
        run.until("select")?;
        assert_eq!(run.flag(1), expected);
    }
    Ok(())
}
