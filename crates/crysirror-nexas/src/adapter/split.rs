// SPDX-License-Identifier: MPL-2.0
//! Function numbers of the program that runs files with script functions
//! (timestamp 0x4ea646ab, table at 0x57a670, 426 entries). Most entries are the
//! functions of the older program under a new number. Those keep one
//! implementation: this file gives them their old number and argument order.
//! The other entries, mostly about text and the pointer, are answered here.
use super::*;

/// First number here, first number in the older program, how many follow.
const SAME: [(u16, u16, u16); 51] = [
    (0, 0, 2),
    (2, 10, 1),
    (3, 14, 1),
    (4, 12, 1),
    (5, 15, 2),
    (9, 46, 1),
    (10, 50, 1),
    (12, 17, 2),
    (18, 2, 3),
    (27, 33, 1),
    (39, 161, 7),
    (46, 13, 1),
    (47, 65, 3),
    (52, 38, 2),
    (58, 362, 6),
    (64, 22, 1),
    (66, 24, 2),
    (71, 350, 12),
    (83, 168, 2),
    (85, 171, 1),
    (87, 343, 2),
    (90, 345, 2),
    (95, 21, 1),
    (96, 32, 1),
    (97, 42, 2),
    (99, 40, 2),
    (101, 35, 2),
    (106, 174, 11),
    (118, 186, 28),
    (146, 214, 26),
    (173, 240, 27),
    (200, 267, 14),
    (215, 282, 6),
    (223, 288, 28),
    (251, 316, 16),
    (268, 332, 11),
    (281, 68, 9),
    (291, 77, 1),
    (293, 78, 31),
    (325, 109, 19),
    (344, 128, 6),
    (350, 134, 8),
    (358, 142, 2),
    (361, 144, 17),
    (388, 402, 2),
    (390, 372, 10),
    (403, 368, 3),
    (416, 30, 1),
    // Music has one channel here. The older numbers alternate between two.
    (378, 382, 1),
    (386, 398, 1),
    (387, 400, 1),
];

fn known(number: u16) -> Option<u16> {
    if (379..=385).contains(&number) {
        return Some(384 + 2 * (number - 379));
    }
    SAME.iter()
        .find(|(first, _, count)| (*first..first + count).contains(&number))
        .map(|(first, old, _)| old + (number - first))
}

/// Channel of the voices that a script plays by their file name.
const VOICE: u32 = 82;

pub(super) enum Call {
    Known(u16, Vec<Argument>),
    Value(i32),
    Text(Vec<u8>),
    Wait(Wait),
}

/// Bytes of the first `count` characters of a CP932 text.
fn offset(text: &[u8], count: i32) -> usize {
    let mut at = 0;
    for _ in 0..count {
        match text.get(at) {
            Some(0x81..=0x9f | 0xe0..=0xfc) => at += 2,
            Some(_) => at += 1,
            None => break,
        }
    }
    at.min(text.len())
}

/// The character index of a text inside another one, or -1.
fn find(text: &[u8], part: &[u8]) -> i32 {
    let mut index = 0;
    let mut at = 0;
    while at + part.len() <= text.len() {
        if text[at..].starts_with(part) {
            return index;
        }
        at += offset(&text[at..], 1).max(1);
        index += 1;
    }
    -1
}

fn range(text: &[u8], [start, count]: [i32; 2]) -> std::ops::Range<usize> {
    let start = offset(text, start);
    start..start + offset(&text[start..], count)
}

/// A picture object without a picture.
fn empty(s: &mut Session, slot: Argument, [x, y, flags]: [i32; 3]) -> Result<()> {
    let [id] = integer(&[slot])?;
    ensure!((0..512).contains(&id), "bad sprite slot");
    let mut picture = Sprite::plain([x, y, 0, 0], serde_json::Value::Null, flags);
    picture.parts.clear();
    s.screen.sprites.insert(id, picture);
    s.sprite_sources.remove(&id);
    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub(super) fn call(
    s: &mut Session,
    assets: &Assets,
    host: &mut dyn HostServices,
    client: ClientId,
    number: u16,
    mut args: Vec<Argument>,
    names: Names<'_>,
) -> Result<Call> {
    ensure!(
        !names.script.renumbered,
        "the function numbers of NeXAS VER-1.00 are not known"
    );
    let a = &args[..];
    let word = |value| Argument { tag: 0, value };
    // The program goes on without a picture that no archive has.
    if number == 281 && a.len() == 9 && assets.path("system", &filename(names, a[1])?).is_err() {
        let [x, y, flags] = integer(&a[2..5])?;
        empty(s, a[0], [x, y, flags])?;
        return Ok(Call::Value(0));
    }
    if let Some(old) = known(number) {
        // Only the order or the number of the arguments differs.
        match number {
            // The last one says that the movie may be skipped.
            3 => {
                ensure!(args.len() == 4, "bad movie request");
                args.pop();
            }
            84 => {
                let [first, cancel, save, time] = integer(a)?;
                args = [first, cancel, time, save].map(word).into();
            }
            85 => {
                ensure!(a.len() == 6, "bad button menu");
                names.raw(a[0])?;
                let [group, first, cancel, save, time] = integer(&a[1..])?;
                args = [group, first, cancel, time, save].map(word).into();
            }
            87 => args.push(word(0)),
            // The name of a button group was added.
            323 => {
                ensure!(a.len() == 5, "bad picture button");
                names.raw(a[1])?;
                args.remove(1);
                args.push(word(0));
            }
            _ => {}
        }
        return Ok(Call::Known(old, args));
    }
    // Entries without a function return zero.
    let mut value = 0;
    match number {
        // Edge effects while the menu speed changes: no visible part here.
        7 | 8 => {
            integer::<0>(a)?;
        }
        // Whether saving and the way back to the title are allowed, and the
        // message for the player if not.
        14 | 16 => {
            integer::<1>(a)?;
        }
        15 | 17 => {
            ensure!(a.len() == 1, "bad menu message");
            filename(names, a[0])?;
        }
        21 => {
            let [kind, mask] = integer(a)?;
            let old = match kind {
                1 => 5,
                2 => 6,
                4 => 7,
                8 => 8,
                _ => bail!("unsupported NeXAS extra menu {kind}"),
            };
            return Ok(Call::Known(old, vec![word(mask)]));
        }
        24 => {
            let old = if integer::<1>(a)? == [0] { 45 } else { 44 };
            return Ok(Call::Known(old, Vec::new()));
        }
        // Going on with the latest save at once is an option of the program's
        // own settings, which is off.
        25 => {
            integer::<1>(a)?;
        }
        // The way back to the previous choice is not offered.
        29 => {
            ensure!(a.len() == 2, "bad return message");
            integer::<1>(&a[..1])?;
        }
        // The settings for automatic saves. They are on.
        30 => value = i32::from((0..3).contains(&integer::<1>(a)?[0])),
        // Loads a table for function 33.
        31 => {
            ensure!(a.len() == 2, "bad table request");
            integer::<1>(&a[..1])?;
            assets.path("config", &filename(names, a[1])?)?;
        }
        32 => {
            integer::<1>(a)?;
        }
        35 => {
            ensure!(a.len() == 1, "bad file question");
            let name = filename(names, a[0])?;
            value = i32::from(assets.known(&name) || assets.voice(&name).is_some());
        }
        // The mouse pointer of the program.
        50 | 51 => {
            integer::<0>(a)?;
        }
        54..=56 => {
            integer::<0>(a)?;
            let [x, y] = [s.input.pointer_x, s.input.pointer_y];
            let [w, h] = assets.canvas.map(|n| n as i32);
            value = match number {
                54 => i32::from((0..w).contains(&x) && (0..h).contains(&y)),
                55 => x,
                _ => y,
            };
        }
        57 => {
            let button = match integer(a)? {
                [0] => buttons::MOUSE_LEFT,
                [1] => buttons::MOUSE_RIGHT,
                _ => 0,
            };
            value = i32::from(s.input.buttons_pressed & button != 0);
        }
        65 => {
            integer::<0>(a)?;
            value = s.event;
        }
        // Shown after the program has skipped to the next choice.
        103 => {
            ensure!(a.len() == 1, "bad skip message");
            filename(names, a[0])?;
        }
        104 | 105 => {
            integer::<0>(a)?;
        }
        // A cross-fade that also closes the message window.
        172 => {
            integer::<2>(a)?;
            s.screen.dialogue = None;
            return Ok(Call::Known(192, args));
        }
        417 => {
            ensure!(a.len() == 1, "bad voice request");
            let name = filename(names, a[0])?;
            if let Some(path) = assets.voice(&name) {
                return Ok(Call::Wait(play(host, client, path, VOICE, false, 100)?));
            }
        }
        418 => {
            integer::<0>(a)?;
            host.submit_audio(
                client,
                AudioRequest::Stop {
                    channel: VOICE,
                    fade_ms: 0.,
                },
            )?;
        }
        419 => {
            integer::<0>(a)?;
            return Ok(Call::Wait(Wait::Playing(vec![VOICE])));
        }
        420 => {
            integer::<0>(a)?;
            value = i32::from(host.audio_playing(client, VOICE)?);
        }
        421..=425 => {
            let text = names.raw(*a.first().context("missing text")?)?;
            let rest = &a[1..];
            match number {
                421 => {
                    let [index, part] = rest else {
                        bail!("bad text insertion")
                    };
                    let at = offset(text, integer::<1>(&[*index])?[0]);
                    let mut text = text.to_vec();
                    text.splice(at..at, names.raw(*part)?.iter().copied());
                    return Ok(Call::Text(text));
                }
                422 => {
                    let mut text = text.to_vec();
                    text.drain(range(&text, integer(rest)?));
                    return Ok(Call::Text(text));
                }
                423 => return Ok(Call::Text(text[range(text, integer(rest)?)].to_vec())),
                424 => {
                    let [part] = rest else {
                        bail!("bad text search")
                    };
                    value = find(text, names.raw(*part)?);
                }
                _ => {
                    integer::<0>(rest)?;
                    let mut at = 0;
                    while at < text.len() {
                        at += offset(&text[at..], 1).max(1);
                        value += 1;
                    }
                }
            }
        }
        // Overlay movies of the fights (speed lines, flashes). The object takes
        // its place in the picture list, but shows nothing.
        292 => {
            ensure!(a.len() == 5, "bad effect movie arguments");
            filename(names, a[1])?;
            empty(s, a[0], integer(&a[2..])?)?;
        }
        11 | 37 | 38 | 214 | 324 => {}
        _ => bail!("unsupported NeXAS function {number}"),
    }
    Ok(Call::Value(value))
}

#[test]
fn numbers_follow_the_older_program() {
    for (number, old) in [
        (0, 0),
        (20, 4),
        (62, 366),
        (82, 361),
        (124, 192),
        (171, 239),
        (199, 266),
        (292, 0),
        (322, 107),
        (379, 384),
        (385, 396),
        (386, 398),
        (389, 403),
        (425, 0),
    ] {
        assert_eq!(known(number).unwrap_or(0), old, "{number}");
    }
    let mut seen = std::collections::BTreeSet::new();
    assert!((0..426).filter_map(known).all(|old| seen.insert(old)));
}

#[test]
fn texts_are_counted_in_characters() {
    // "燕@AB" in CP932. The second byte of a character may be an "@".
    let name = b"\x89\x8d@AB";
    assert_eq!(find(name, b"@"), 1);
    assert_eq!(find(b"\x83@A", b"@"), -1);
    assert_eq!(find(b"@v1", b"@v"), 0);
    assert_eq!(find(b"", b"@"), -1);
    assert_eq!(&name[range(name, [2, 1])], b"A");
    assert_eq!(&name[range(name, [0, 2])], b"\x89\x8d@");
    assert_eq!(range(name, [9, 9]), 5..5);
    assert_eq!(offset(b"\x81", 3), 1);
}
