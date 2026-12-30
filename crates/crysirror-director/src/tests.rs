// SPDX-License-Identifier: MPL-2.0
use super::*;
use crysirror_resource::io::memory;
use crysirror_tasks::Cancellation;

fn u16_at(b: &mut [u8], p: usize, v: u16) {
    b[p..p + 2].copy_from_slice(&v.to_be_bytes())
}
fn u32_at(b: &mut [u8], p: usize, v: usize) {
    b[p..p + 4].copy_from_slice(&(v as u32).to_be_bytes())
}
fn score() -> Vec<u8> {
    let mut b = vec![0; 20];
    u32_at(&mut b, 4, 20);
    u16_at(&mut b, 12, 4);
    u16_at(&mut b, 14, 20);
    u16_at(&mut b, 16, 50);
    // Frame one defines a rectangle. Frame two patches its horizontal position.
    b.extend_from_slice(&[
        0, 22, 0, 16, 0, 40, 0, 2, 255, 0, 1, 0, 0, 1, 0, 4, 0, 8, 0, 12, 0, 16, 0, 8, 0, 2, 0, 50,
        0, 36,
    ]);
    let len = b.len();
    u32_at(&mut b, 0, len);
    b
}
fn container(le: bool, score: Vec<u8>) -> Vec<u8> {
    let mut cfg = vec![0; 80];
    u16_at(&mut cfg, 8, 120);
    u16_at(&mut cfg, 10, 160);
    u16_at(&mut cfg, 36, 0x45d);
    u16_at(&mut cfg, 54, 10);
    let mut b = vec![0; 116];
    b[0..4].copy_from_slice(b"RIFX");
    b[8..16].copy_from_slice(b"MV93imap");
    u32_at(&mut b, 16, 24);
    u32_at(&mut b, 24, 44);
    b[44..48].copy_from_slice(b"mmap");
    u32_at(&mut b, 48, 64);
    u16_at(&mut b, 52, 24);
    u16_at(&mut b, 54, 20);
    u32_at(&mut b, 56, 2);
    u32_at(&mut b, 60, 2);
    for (p, tag, data) in [(76, b"VWCF", cfg), (96, b"VWSC", score)] {
        let pos = b.len();
        b[p..p + 4].copy_from_slice(tag);
        u32_at(&mut b, p + 4, data.len());
        u32_at(&mut b, p + 8, pos);
        b.extend_from_slice(tag);
        b.extend_from_slice(&(data.len() as u32).to_be_bytes());
        b.extend(data);
        if le {
            for at in [p, p + 4, p + 8, pos, pos + 4] {
                b[at..at + 4].reverse()
            }
        }
    }
    let len = b.len();
    u32_at(&mut b, 4, len - 8);
    if le {
        for at in [0, 4, 8, 12, 16, 24, 44, 48, 56, 60] {
            b[at..at + 4].reverse()
        }
        b[52..54].reverse();
        b[54..56].reverse()
    }
    b
}
fn parse(bytes: Vec<u8>) -> Result<Movie> {
    Movie::load(&*memory(bytes), &Cancellation::default())
}
#[test]
fn both_endians_apply_persistent_score_changes() -> Result<()> {
    for le in [false, true] {
        let m = parse(container(le, score()))?;
        assert_eq!(m.config.size, [160, 120]);
        assert_eq!(m.frames[0].sprites[0].rect, [8, 4, 16, 12]);
        assert_eq!(m.frames[1].sprites[0].rect, [36, 4, 16, 12]);
        let mut state = State::default();
        let mut budget = 512;
        state.advance(&m, 99, InputFrame::default(), &mut budget)?;
        assert_eq!(state.frame, 0);
        state.advance(&m, 1, InputFrame::default(), &mut budget)?;
        assert_eq!(state.frame, 1);
        let mut restored: State = serde_json::from_slice(&serde_json::to_vec(&state)?)?;
        restored.advance(&m, 100, InputFrame::default(), &mut budget)?;
        assert_eq!(restored.frame, 0);
    }
    Ok(())
}
#[test]
fn malformed_indexes_and_deltas_fail() {
    let bytes = container(false, score());
    for len in 0..bytes.len() {
        assert!(parse(bytes[..len].to_vec()).is_err())
    }
    let mut broken = bytes;
    u32_at(&mut broken, 104, u32::MAX as usize);
    assert!(parse(broken).is_err());
    let mut s = score();
    u16_at(&mut s, 24, 1040);
    assert!(parse(container(true, s)).is_err());
}
#[test]
fn registration_and_packed_rows() -> Result<()> {
    let mut m = vec![0; 30];
    m[6] = 1;
    for (p, v) in [
        (0, 24),
        (8, 2),
        (10, 8),
        (12, 10),
        (14, 11),
        (16, 23),
        (26, 10),
        (28, 15),
    ] {
        u16_at(&mut m, p, v)
    }
    assert_eq!(movie::bitmap_size(&m)?, (13, 3, 2, [5, 2]));
    assert_eq!(
        &*movie::unpack_bits(&[253, 0xff, 1, 0x34, 0x20], 6)?,
        &[255, 255, 255, 255, 0x34, 0x20]
    );
    assert!(movie::unpack_bits(&[252, 0], 4).is_err());
    assert!(movie::unpack_bits(&[0], 4).is_err());
    Ok(())
}
fn event(op: &[u8]) -> Result<Movie> {
    let mut m = parse(container(false, score()))?;
    let mut b = vec![0; 134];
    u16_at(&mut b, 46, 3);
    u16_at(&mut b, 72, 1);
    u32_at(&mut b, 74, 92);
    u32_at(&mut b, 96, op.len());
    u32_at(&mut b, 100, 134);
    b.extend_from_slice(op);
    m.lingo = lingo::Scripts::parse(
        vec!["mouseup".into(), "go".into(), "v".into(), "put".into()],
        vec![(None, b)],
        &m.cast,
        m.config.version,
    )?;
    m.frames[0].sprites[0].script = 3;
    Ok(m)
}
#[test]
fn release_runs_compiled_handler_and_moves_playhead() -> Result<()> {
    // v = 7 * 6, put v, go frame 2
    let m = event(&[
        0x41, 7, 0x41, 6, 4, 0x4f, 2, 0x49, 2, 0x42, 1, 0x57, 3, 0x41, 2, 0x42, 1, 0x57, 1, 1,
    ])?;
    let mut s = State::default();
    let mut budget = 256;
    let click = InputFrame {
        buttons_pressed: buttons::MOUSE_LEFT,
        pointer_x: 8,
        pointer_y: 4,
        ..Default::default()
    };
    s.advance(
        &m,
        1,
        InputFrame {
            pointer_x: 24,
            ..click
        },
        &mut budget,
    )?;
    assert_eq!(s.events, 0);
    s.advance(&m, 1, click, &mut budget)?;
    assert_eq!((s.frame, s.click, s.events), (1, 1, 1));
    assert_eq!(s.output.back().unwrap(), "42");
    Ok(())
}
#[test]
fn unsupported_or_unbounded_script_is_not_silently_executed() -> Result<()> {
    for op in [&[0x26, 1][..], &[0x53, 0], &[0x44, 0], &[0x41, 1, 3, 7, 1]] {
        let m = event(op)?;
        let mut b = 32;
        assert!(
            State::default()
                .dispatch(&m, "mouseup", &[3], &mut b)
                .is_err()
        );
    }
    Ok(())
}

#[test]
#[ignore = "set DIRECTOR_TESTS to the external director-tests directory"]
fn published_score_and_lingo_movies() -> Result<()> {
    let root =
        std::path::PathBuf::from(std::env::var_os("DIRECTOR_TESTS").context("DIRECTOR_TESTS")?);
    let cancel = Cancellation::default();
    for (file, count) in [
        ("D4-win/clickon.dir", 1),
        ("D4-mac/oval-sizes.dir", 1),
        ("D4-mac/marker-jumps.dir", 20),
        ("D5-win/clickon.dir", 1),
        ("D5-mac/oval-sizes.dir", 1),
        ("D5-mac/marker-jumps.dir", 20),
    ] {
        let m = parse(std::fs::read(root.join(file))?).with_context(|| file)?;
        stage::Stage::prepare(&m, &cancel)?;
        assert_eq!(m.frames.len(), count);
        let mut state = State::default();
        for n in 0..12 {
            let mut budget = 1024;
            let input = if n == 1 {
                InputFrame {
                    pointer_x: if file.starts_with("D5") { 100 } else { 65 },
                    pointer_y: 40,
                    buttons_pressed: buttons::MOUSE_LEFT,
                    ..Default::default()
                }
            } else {
                InputFrame::default()
            };
            state.advance(&m, 500, input, &mut budget)?;

            if count == 20 && n == 0 {
                assert_eq!(state.frame + 1, 5)
            }
            if count == 20 && n == 1 {
                assert_eq!(state.frame + 1, 10)
            }
        }
        if file.contains("clickon") {
            assert!(state.output.iter().any(|s| s == "sprite 1"));
        } else if count == 1 {
            assert!(state.paused)
        } else {
            assert!(state.output.iter().any(|s| s == "step 1 arrived at 10"))
        }
    }
    Ok(())
}
#[test]
#[ignore = "needs external director-tests movies and reference transcripts"]
fn published_behavior_transcripts() -> Result<()> {
    let root =
        std::path::PathBuf::from(std::env::var_os("DIRECTOR_TESTS").context("DIRECTOR_TESTS")?);
    let mut matched = 0;
    for profile in [
        "D6-mac", "D6-win", "D7-mac", "D8-mac", "D8.5-mac", "D8-win", "D8.5-win", "D10-win",
    ] {
        for name in [
            "frame-events",
            "begin-end-sprite",
            "handler-scope",
            "put-variable",
            "do-case",
            "loose-scripts",
            "text-order",
            "sprite-hit",
            "field-box",
        ] {
            if matches!(profile, "D8-win" | "D8.5-win" | "D10-win") && name != "frame-events" {
                continue;
            }
            let file = format!("{profile}/{name}.dir");
            let m = parse(std::fs::read(root.join(&file))?).with_context(|| file.clone())?;
            stage::Stage::prepare(&m, &Cancellation::default())?;
            let mut state = State::default();
            for _ in 0..90 {
                state
                    .advance(&m, 200, InputFrame::default(), &mut 50_000)
                    .with_context(|| file.clone())?;
                if state.stopped {
                    break;
                }
                let save = serde_json::to_vec(&state)?;
                state = serde_json::from_slice(&save)?;
                assert!(state.valid(&m));
            }
            assert!(state.stopped, "{file} did not quit");
            let data = state
                .files
                .closed
                .get("events.txt")
                .with_context(|| file.clone())?;
            let expected = std::fs::read_to_string(root.join(format!("reference/{file}.txt")))?;
            assert_eq!(
                format!("-- \"{}\"", lingo::decode(data)),
                expected.trim(),
                "{file}"
            );
            matched += 1;
        }
    }
    assert_eq!(matched, 48);
    Ok(())
}
#[test]
#[ignore = "needs external director-tests text movie"]
fn field_editability_follows_score_and_updates_text() -> Result<()> {
    let root =
        std::path::PathBuf::from(std::env::var_os("DIRECTOR_TESTS").context("DIRECTOR_TESTS")?);
    let m = parse(std::fs::read(root.join("D4-win/editable-d4.dir"))?)?;
    stage::Stage::prepare(&m, &Cancellation::default())?;
    assert_eq!(m.fields[&1].text, "Hello world!");
    let mut state = State::default();
    for _ in 0..4 {
        state.advance(&m, 500, InputFrame::default(), &mut 1024)?
    }
    assert_eq!(state.fields[&3], "editable 111");
    Ok(())
}
#[test]
fn projector_uses_only_declared_movie_and_rejects_bad_addresses() -> Result<()> {
    for (header, absolute) in [
        (b"PJ93", true),
        (b"59JP", false),
        (b"00JP", true),
        (b"10JP", false),
    ] {
        let mut file = vec![0; 96];
        file[..2].copy_from_slice(b"MZ");
        file[32..36].copy_from_slice(header);
        file[36..40].copy_from_slice(&96u32.to_le_bytes());
        let mut movie = container(false, score());
        if absolute {
            for i in [24, 84, 104] {
                let n = movie::long(&movie, i)?;
                u32_at(&mut movie, i, n + 96);
            }
        }
        file.extend(movie);
        file.extend(32u32.to_le_bytes());
        assert_eq!(parse(file.clone())?.frames[1].sprites[0].rect[0], 36);
        file[36..40].copy_from_slice(&u32::MAX.to_le_bytes());
        assert!(probe(&*memory(file))?.is_none());
    }
    Ok(())
}
#[test]
fn pcm_buffers_are_bounded_and_track_loop_points() -> Result<()> {
    let mut b = vec![0; 36];
    u16_at(&mut b, 0, 2);
    u16_at(&mut b, 4, 1);
    u16_at(&mut b, 6, 0x8051);
    u32_at(&mut b, 10, 14);
    u32_at(&mut b, 18, 3);
    u16_at(&mut b, 22, 22050);
    u32_at(&mut b, 30, 3);
    b.extend([0, 128, 255]);
    let mut budget = 24;
    let s = media::sound(&b, &mut budget)?;
    assert_eq!(budget, 0);
    assert!(s.looping);
    assert_eq!(s.pcm.frames(), &[[-1.; 2], [0.; 2], [127. / 128.; 2]]);
    assert!(media::sound(&b, &mut budget).is_err());
    assert!(media::sound(&b[..38], &mut 24).is_err());
    u32_at(&mut b, 26, 1);
    assert!(media::sound(&b, &mut 24).is_err());
    Ok(())
}
#[test]
fn asset_links_cannot_leave_the_movie_root() -> Result<()> {
    fn link(name: &str) -> Vec<u8> {
        let mut b = vec![0; 50];
        u16_at(&mut b, 0, 2);
        u32_at(&mut b, 2, 42 + name.len() + 1);
        u32_at(&mut b, 8, 20);
        u16_at(&mut b, 28, 4);
        u32_at(&mut b, 46, name.len() + 1);
        b.push(name.len() as u8);
        b.extend(name.as_bytes());
        b
    }
    assert_eq!(media::linked_path(&link("clip.mov"))?, "clip.mov");
    for path in ["../clip.mov", "C:\\clip.mov", ":bad", ""] {
        assert!(media::linked_path(&link(path)).is_err())
    }
    Ok(())
}

#[test]
#[ignore = "external mouse capture movies"]
fn classic_mouse_targets_and_fileio() -> Result<()> {
    let root =
        std::path::PathBuf::from(std::env::var_os("DIRECTOR_TESTS").context("DIRECTOR_TESTS")?);
    for profile in ["D4-mac", "D5-mac"] {
        let file = format!("{profile}/release-over-sprite.dir");
        let m = parse(std::fs::read(root.join(&file))?)?;
        let mut state = State::default();
        let input = |ch: usize, down: bool| {
            let (x, y) = if ch == 0 {
                (1, 1)
            } else {
                let [x, y, w, h] = m.frames[0].sprites[ch - 1].rect;
                (x + w / 2, y + h / 2)
            };
            InputFrame {
                pointer_x: x,
                pointer_y: y,
                buttons_down: if down { buttons::MOUSE_LEFT } else { 0 },
                ..Default::default()
            }
        };
        let mut actual = String::new();
        let expected = std::fs::read_to_string(root.join(format!("reference/{file}.txt")))?;
        for (a, b) in [
            (1, 1),
            (1, 0),
            (1, 2),
            (2, 1),
            (2, 0),
            (3, 3),
            (3, 0),
            (0, 0),
            (4, 4),
        ] {
            for event in [input(a, true), input(b, false)] {
                state.advance(&m, 10, event, &mut 4096)?;
                actual.push_str(&format!(
                    "-- \"{}\"\n",
                    state.output.back().context("missing click")?
                ));
                assert!(expected.starts_with(&actual), "{profile} {actual}");
            }
        }
        assert!(
            state
                .files
                .closed
                .values()
                .any(|v| v.starts_with(b"sprite 1 mouseDown 1"))
        );
    }
    Ok(())
}
#[test]
fn application_subfile_is_read_as_data() -> Result<()> {
    let inner = container(false, score());
    let mut b = container(false, score());
    b[8..12].copy_from_slice(b"APPL");
    b[76..80].copy_from_slice(b"File");
    let n = b.len();
    u32_at(&mut b, 84, n);
    u32_at(&mut b, 80, inner.len());
    b.extend(inner);
    let size = b.len() - 8;
    u32_at(&mut b, 4, size);
    assert_eq!(parse(b.clone())?.frames.len(), 2);
    b[n + 8..n + 12].copy_from_slice(b"APPL");
    assert!(probe(&*memory(b))?.is_none());
    Ok(())
}

#[test]
#[ignore = "external QuickDraw test movies"]
fn patterned_quickdraw_frames() -> Result<()> {
    let root =
        std::path::PathBuf::from(std::env::var_os("DIRECTOR_TESTS").context("DIRECTOR_TESTS")?);
    for profile in ["D4-mac", "D5-mac", "D6-mac"] {
        let m = parse(std::fs::read(root.join(profile).join("shape-borders.dir"))?)?;
        assert_eq!(m.frames[0].sprites.len(), 24);
        stage::Stage::prepare(&m, &Cancellation::default())?;
    }
    Ok(())
}

#[test]
#[ignore = "external play-return movie"]
fn play_return_depends_on_invoking_event() -> Result<()> {
    let root =
        std::path::PathBuf::from(std::env::var_os("DIRECTOR_TESTS").context("DIRECTOR_TESTS")?);
    let m = parse(std::fs::read(root.join("D4-mac/play-return.dir"))?)?;
    let mut state = State::default();
    for _ in 0..240 {
        state.advance(&m, 16, InputFrame::default(), &mut 4096)?;
        if !state.output.is_empty() {
            break;
        }
    }
    assert_eq!(
        state.output.back().context("missing play result")?,
        "1:6 2:5 3:6 "
    );
    Ok(())
}

#[test]
fn dynamic_source_is_bounded_and_has_no_system_calls() -> Result<()> {
    let m = parse(container(false, score()))?;
    for (program, limit) in [
        ("repeat with i = 0 to 2147483647\rend repeat", 32),
        ("global hidden\rset hidden = 1", 100),
        ("case 1 of\r1: return", 100),
        ("exit repeat", 100),
        ("open \"other.exe\"", 100),
    ] {
        let mut state = State::default();
        let mut budget = limit;
        assert!(lingo::source::execute(&mut state, &m, &mut budget, program).is_err());
        assert!(state.files.closed.is_empty());
    }
    Ok(())
}

#[test]
#[ignore = "needs external director-tests start-movie movie"]
fn busy_timer_resumes_at_deadline_without_restarting_movie() -> Result<()> {
    let root =
        std::path::PathBuf::from(std::env::var_os("DIRECTOR_TESTS").context("DIRECTOR_TESTS")?);
    let m = parse(std::fs::read(root.join("D4-mac/start-movie.dir"))?)?;
    let mut state = State::default();
    for dt in [0, 1000, 999] {
        state.advance(&m, dt, InputFrame::default(), &mut 1_024)?;
        assert_eq!(state.frame, 0);
        assert!(state.pending() && state.starting);
        assert_eq!(state.events, 1);
        state = serde_json::from_slice(&serde_json::to_vec(&state)?)?;
        assert!(state.valid(&m));
    }
    state.advance(&m, 1, InputFrame::default(), &mut 1_024)?;
    assert!(!state.pending() && !state.starting);
    state.advance(&m, 500, InputFrame::default(), &mut 1_024)?;
    assert_eq!(state.frame, 1);
    Ok(())
}

#[test]
#[ignore = "needs external director-tests classic sprite movies"]
fn classic_bitmap_rollover_and_constraint() -> Result<()> {
    let root =
        std::path::PathBuf::from(std::env::var_os("DIRECTOR_TESTS").context("DIRECTOR_TESTS")?);
    for profile in ["D4-mac", "D5-mac"] {
        let file = format!("{profile}/sprite-hit.dir");
        let m = parse(std::fs::read(root.join(&file))?)?;
        stage::Stage::prepare(&m, &Cancellation::default())?;
        let mut state = State::default();
        for _ in 0..12 {
            state.advance(&m, 200, InputFrame::default(), &mut 50_000)?;
            if state.paused {
                break;
            }
        }
        let expected = std::fs::read_to_string(root.join(format!("reference/{file}.txt")))?;
        let transcript = state
            .output
            .iter()
            .map(|line| format!("-- \"{line}\""))
            .collect::<Vec<_>>()
            .join("\n");
        assert_eq!(transcript, expected.trim(), "{file}");
    }
    Ok(())
}

#[test]
fn classic_tempo_uses_score_and_unsigned_delay_byte() -> Result<()> {
    let mut m = parse(container(false, score()))?;
    let mut state = State::default();
    state.builtin(&m, "puppettempo", &[lingo::Value::Int(-5)])?;
    state.advance(&m, 4999, InputFrame::default(), &mut 1024)?;
    assert_eq!(state.frame, 0);
    state.advance(&m, 1, InputFrame::default(), &mut 1024)?;
    assert_eq!(state.frame, 1);
    m.frames[0].tempo = 3;
    m.frames[0].cached_fps = 3;
    state.builtin(&m, "puppettempo", &[lingo::Value::Int(15)])?;
    state.advance(&m, 100, InputFrame::default(), &mut 1024)?;
    assert_eq!(state.frame, 0);
    assert_eq!(state.puppet_tempo, None);
    assert_eq!(state.builtin(&m, "frametempo", &[])?, lingo::Value::Int(3));
    Ok(())
}

#[test]
#[ignore = "needs external director-tests classic tempo movie"]
fn tempo_movie_waits_for_input_after_dynamic_frame_queries() -> Result<()> {
    let root =
        std::path::PathBuf::from(std::env::var_os("DIRECTOR_TESTS").context("DIRECTOR_TESTS")?);
    let m = parse(std::fs::read(root.join("D4-mac/tempo.dir"))?)?;
    let mut state = State::default();
    for _ in 0..1000 {
        state
            .advance(&m, 50, InputFrame::default(), &mut 50_000)
            .with_context(|| format!("frame {}", state.frame + 1))?;
        if state.tempo == 128 {
            break;
        }
    }
    assert_eq!((state.frame + 1, state.tempo), (47, 128));
    state.advance(&m, 1000, InputFrame::default(), &mut 50_000)?;
    assert_eq!(state.frame + 1, 47);
    state.advance(
        &m,
        1,
        InputFrame {
            buttons_pressed: buttons::MOUSE_LEFT,
            ..Default::default()
        },
        &mut 50_000,
    )?;
    assert_eq!(state.frame + 1, 48);
    state.advance(&m, 500, InputFrame::default(), &mut 50_000)?;
    let log = &state.fields[&3];
    assert!(
        log.contains("3:") && log.contains("/6 ") && log.ends_with("end"),
        "{log}"
    );
    Ok(())
}
#[test]
#[ignore = "needs external director-tests classic PICT movie"]
fn picture_does_not_consume_the_adjacent_bitmap() -> Result<()> {
    let root =
        std::path::PathBuf::from(std::env::var_os("DIRECTOR_TESTS").context("DIRECTOR_TESTS")?);
    let m = parse(std::fs::read(root.join("D4-mac/picture-with-bitmaps.dir"))?)?;
    let pixels = pict::picture(&m.pictures[&2], 600, 400)?;
    for (x, y, expected) in [
        (50, 50, [255, 0, 0, 255]),
        (200, 30, [0, 0, 0, 255]),
        (320, 25, [0, 0, 255, 255]),
        (158, 158, [0, 0, 0, 255]),
        (270, 158, [255, 255, 255, 255]),
    ] {
        let i = (y * 600 + x) * 4;
        assert_eq!(pixels[i..i + 4], expected)
    }
    assert!(m.bitmaps.contains_key(&1));
    stage::Stage::prepare(&m, &Cancellation::default())?;
    Ok(())
}

#[test]
fn modern_tempo_cue_distinguishes_rate_from_delay() -> Result<()> {
    let mut m = parse(container(false, score()))?;
    m.config.version = 0x4c2;
    m.frames[0].tempo = 246;
    m.frames[0].tempo_cue = 25;
    m.frames[1].tempo = 247;
    m.frames[1].tempo_cue = 2;
    let mut state = State::default();
    for (dt, expected) in [(39, 0), (1, 1), (1999, 1), (1, 0)] {
        state.advance(&m, dt, InputFrame::default(), &mut 1024)?;
        assert_eq!((state.frame, state.frame_rate), (expected, 25));
    }
    m.frames[1].tempo = 0;
    state.advance(&m, 40, InputFrame::default(), &mut 1024)?;
    state.advance(&m, 40, InputFrame::default(), &mut 1024)?;
    assert_eq!(state.frame, 0);
    Ok(())
}

#[test]
#[ignore = "requires Windows D5 test movies"]
fn d5_windows_bitmap_and_palette() -> Result<()> {
    let root =
        std::path::PathBuf::from(std::env::var_os("DIRECTOR_TESTS").context("DIRECTOR_TESTS")?);
    for file in [
        "palette_duplication_test_d5.dir",
        "movie_castmember_test_d5.dir",
    ] {
        let m = parse(std::fs::read(root.join("D5-win").join(file))?)?;
        if file.starts_with("palette") {
            assert_eq!(m.frames[0].palette, 1);
            assert_eq!(m.palettes[&1][1], [0, 255, 255, 255]);
        } else {
            let img = crysirror_image::decode_standard(&m.ole_bitmaps[&6])?;
            assert_eq!([img.width, img.height], [189, 189]);
            // This embedded Paint document is entirely white. Check the
            // original BGR rows, excluding the one padding byte per scanline.
            let bmp = &m.ole_bitmaps[&6];
            assert!(
                bmp[54..54 + 568 * 189]
                    .chunks_exact(568)
                    .all(|row| row[..567].iter().all(|&n| n == 255))
            );
            assert!(img.rgba.iter().all(|&n| n == 255));
        }
        stage::Stage::prepare(&m, &Cancellation::default())?;
        let mut state = State::default();
        if file.starts_with("movie") {
            state.advance(&m, 100, InputFrame::default(), &mut 50_000)?;
            let (ch, path, rect) = nested::resolve(&m, &state)?.context("movie link")?;
            assert_eq!(
                (ch, path.as_str(), rect),
                (5, "10PLAN_M.DIR", [256, 174, 128, 132])
            );
            assert!(state.fields.values().any(|s| s == "1"));
            // Validate the parent's own button script even when the two
            // external movies are unavailable. No substitute child is loaded.
            let button = m.frames[state.frame]
                .sprites
                .iter()
                .find(|s| {
                    m.fields
                        .get(&s.member)
                        .is_some_and(|f| f.text.trim() == "Change Movie")
                })
                .with_context(|| {
                    format!(
                        "missing change button: {:?}",
                        m.fields
                            .iter()
                            .map(|(k, f)| (*k, &f.text))
                            .collect::<Vec<_>>()
                    )
                })?;
            let [x, y, w, h] = button.rect;
            let click = InputFrame {
                pointer_x: x + w / 2,
                pointer_y: y + h / 2,
                buttons_pressed: buttons::MOUSE_LEFT,
                ..Default::default()
            };
            state.advance(&m, 10, click, &mut 50_000)?;
            let (channel, leaf, next_rect) =
                nested::resolve(&m, &state)?.context("changed movie")?;
            assert_eq!(
                (channel, leaf.as_str(), next_rect),
                (ch, "04PLAN_M.DIR", rect)
            );
            continue;
        }
        for _ in 0..4 {
            state.advance(&m, 100, InputFrame::default(), &mut 50_000)?;
        }
        for y in [338, 311] {
            let input = InputFrame {
                pointer_x: 220,
                pointer_y: y,
                buttons_pressed: buttons::MOUSE_LEFT,
                ..Default::default()
            };
            state.advance(&m, 10, input, &mut 50_000)?;
        }
        let changes = state.save_movie.take().context("save click")?;
        assert_eq!(changes, BTreeMap::from([(4, 1)]));
        let original = std::fs::read(root.join("D5-win").join(file))?;
        let saved = movie::save::encode(&*memory(original), &changes)?;
        let restored = parse(saved)?;
        assert_eq!(restored.palettes[&4], restored.palettes[&1]);
        assert_eq!(restored.cast[&4], restored.cast[&1]);
        assert_eq!(m.cast[&4][6], 13);
        assert_eq!(restored.frames.len(), m.frames.len());
        stage::Stage::prepare(&restored, &Cancellation::default())?;
    }
    Ok(())
}

#[test]
#[ignore = "external shared library"]
fn shared_script_calls_and_clock() -> Result<()> {
    let root =
        std::path::PathBuf::from(std::env::var_os("DIRECTOR_TESTS").context("DIRECTOR_TESTS")?);
    let mut m = parse(std::fs::read(root.join("D4-win/INK1B-1.DIR"))?)?;
    m.name = "INK1B-1.DIR".into();
    let library = parse(std::fs::read(root.join("D4-win/SHARED.DIR"))?)?;
    m.lingo.import(library.lingo)?;
    let mut s = State::default();
    s.civil = Some(crysirror_core::service::CivilTime {
        client: ClientId(1),
        unix_ms: 0,
        utc_offset_seconds: 0,
        year: 2026,
        month: 12,
        day: 9,
        hour: 15,
        minute: 3,
        second: 45,
        millisecond: 0,
    });
    s.advance(&m, 1000, InputFrame::default(), &mut 100_000)?;
    assert!(s.paused);
    assert_eq!(s.capture.as_deref(), Some("INK1B-1"));
    assert!(
        s.output
            .iter()
            .any(|t| t.contains("2026-12-09T15:03:45") && t.contains("UTEndTest")),
        "{:?}",
        s.output
    );
    Ok(())
}

mod nested_playback;
