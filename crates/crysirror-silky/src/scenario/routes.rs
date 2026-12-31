//! Exercise the same Flow and checkpoint verifier as play. No PC, variable or
//! label is assigned by the test driver. Only legal host answers are supplied.
use super::*;
use std::path::PathBuf;
fn installed() -> Result<Scripts> {
    let root = PathBuf::from(std::env::var("FUYUKURU_SCRIPTS")?);
    let vo = PathBuf::from(std::env::var("FUYUKURU_VO")?);
    let mut scripts = Scripts::load(|n| Ok(std::fs::read(root.join(n))?))?;
    scripts.bind_tracks(|p| Ok(std::fs::read(vo.join(p.rsplit('/').next().unwrap()))?))?;
    Ok(scripts)
}

fn check_layout(f: &Flow) {
    // The presenter and the three-entry Log share hard breaks and wrap points.
    assert!(
        display::message_rows(&f.text).count() <= 3,
        "{}:{}",
        f.module,
        f.pages
    );
    assert!(f.speaker.chars().count() * 26 <= 817);
    assert!(!f.speaker.contains(['\n', '\u{fffd}']));
    assert!(!f.text.contains('\u{fffd}'));
    for (_, label) in &f.choices {
        assert!(!label.contains(['\n', '\u{fffd}']));
        assert!(
            label.chars().count() * 26 <= 858,
            "{}:{}",
            f.module,
            f.pages
        );
    }
}

fn verify(f: &Flow, s: &Scripts) -> Result<()> {
    let rec = Receipt::capture(f)?;
    let bytes = serde_json::to_vec(&rec)?;
    let loaded = serde_json::from_slice::<Receipt>(&bytes)?.restore(s)?;
    assert_eq!(serde_json::to_vec(&loaded)?, serde_json::to_vec(f)?);
    let mut bad: Value = serde_json::from_slice(&bytes)?;
    bad["route"]["inputs"] = json!([if f.history == [1] { 2 } else { 1 }]);
    assert!(serde_json::from_value::<Receipt>(bad)?.restore(s).is_err());
    Ok(())
}
#[test]
#[ignore = "requires external checked Fuyukuru script and VO corpus"]
fn installed_branch_waits_and_cold_restore() -> Result<()> {
    let s = installed()?;
    for movie in [None, Some(1), Some(0)] {
        for branch in [1, 2] {
            let mut f = Flow::new(781, movie.is_some());
            let mut order = Vec::<String>::new();
            let mut voiced = 0;
            let mut rolling = Data::default();
            let mut op = false;
            let mut run = false;
            let mut waits = 0;
            let mut ended = false;
            let mut returned = false;
            let mut prompt = None;
            let mut final_waits = Vec::new();
            for _ in 0..65000 {
                use Command::*;
                let event = f
                    .drive(&s)
                    .with_context(|| format!("{} {:?} page {}", f.module, f.vm.label, f.pages))?;
                let first = order.last() != Some(&f.module);
                if first {
                    order.push(f.module.clone());
                }
                let reply = match event {
                    Gallery(_) => bail!("story entered collection"),
                    Title if f.pages == 0 => Some(1),
                    Title => {
                        assert_eq!(branch, 2);
                        assert_eq!(f.module, "MAIN.MES");
                        assert_eq!(f.pages, 2533);
                        ended = true;
                        break;
                    }
                    Archive => {
                        verify(&f, &s)?;
                        rolling.rotate(&f)?;
                        None
                    }
                    Message => {
                        if f.pages == 135 {
                            assert_eq!(f.module, "FK002.MES");
                            assert!(!f.white);
                        }
                        if f.pages == 289 {
                            assert_eq!((f.module.as_str(), f.vm.label), ("FK002.MES", Some(155)));
                            assert!(f.bg.path.ends_with("/EV001.AKB"));
                            assert!(f.bg.overlay.as_deref().unwrap().ends_with("/EV001_H02.AKB"));
                            verify(&f, &s)?;
                        }
                        if f.pages == 316 {
                            assert_eq!(f.module, "FK003.MES");
                        }
                        if f.pages == 1509 {
                            assert_eq!(f.module, "FK004.MES");
                        }
                        if f.pages == 2309 {
                            assert_eq!((f.module.as_str(), f.vm.label), ("FK004.MES", Some(802)));
                            assert!(!f.speaker.is_empty() && !f.text.is_empty());
                            prompt = Some((f.speaker.clone(), f.text.clone()));
                        }
                        if f.module == "FK005.MES" {
                            final_waits.push((f.pages, f.vm.label));
                        }
                        if f.pages == 2310 {
                            assert!(returned);
                            assert_eq!(
                                f.module,
                                if branch == 1 {
                                    "FK004A.MES"
                                } else {
                                    "FK004B.MES"
                                }
                            );
                        }
                        if f.module == "FK003.MES" && f.track.is_some() {
                            assert!(f.voice.is_some());
                            voiced += 1;
                            if f.vm.label == Some(283) {
                                f.tick_track(&s.tracks, 5999, false)?;
                                assert_eq!(f.track.as_ref().unwrap().applied, [false]);
                                let before = f.planes[&0].clone();
                                verify(&f, &s)?;
                                f.tick_track(&s.tracks, 6000, false)?;
                                assert_eq!(f.track.as_ref().unwrap().applied, [true]);
                                assert_eq!((before.scale, f.planes[&0].scale), (50, 50));
                                assert_ne!(before.body, f.planes[&0].body);
                                assert_ne!(before.face, f.planes[&0].face);
                                verify(&f, &s)?;
                            }
                        }
                        if matches!(
                            f.pages,
                            134..=135 | 315..=316 | 1508..=1509 | 2309..=2310 | 2499..=2500 | 2533 | 2596..=2597
                        ) || (f.module == "FK004A.MES" && f.vm.label == Some(260))
                        {
                            verify(&f, &s)?;
                        }
                        if f.pages == 2597 {
                            assert_eq!(branch, 1);
                            assert_eq!(f.module, "FK005.MES");
                            assert_eq!(f.vm.label, Some(1));
                            verify(&f, &s)?;
                            f.turn(&s)?;
                            assert_eq!(f.vm.pc, 0x7ab);
                            ended = true;
                            break;
                        }
                        f.turn(&s)?;
                        continue;
                    }
                    Choice => {
                        assert_eq!((f.pages, f.vm.label), (2309, Some(803)));
                        assert_eq!(f.choices.iter().map(|t| t.0).collect::<Vec<_>>(), [1, 2]);
                        let (speaker, text) = prompt.take().context("missing previous line")?;
                        assert_eq!(f.speaker, speaker);
                        assert_eq!(f.text, text);
                        let waiting = Receipt::capture(&f)?;
                        assert!(f.select(0).is_err());
                        assert_eq!(Receipt::capture(&f)?, waiting);
                        for key in ["seed", "digest"] {
                            let mut bad = serde_json::to_value(&waiting)?;
                            let item = if key == "seed" {
                                &mut bad[key]
                            } else {
                                &mut bad[key][0]
                            };
                            *item = json!(item.as_u64().unwrap() ^ 1);
                            assert!(serde_json::from_value::<Receipt>(bad)?.restore(&s).is_err());
                        }
                        verify(&f, &s)?;
                        rolling.rotate(&f)?;
                        f.select(branch)?;
                        waits += 1;
                        continue;
                    }
                    Open(path) => {
                        op |= path.ends_with("/OP.VSD");
                        None
                    }
                    Loop(path) => {
                        assert!(path.ends_with("/RUN00.VSD"));
                        run = true;
                        None
                    }
                    Movie => {
                        f.movie_result(movie.context("unexpected movie")?)?;
                        continue;
                    }
                    Poll(_) | EffectBusy(_) | MusicBusy => Some(0),
                    Spin(_, reveal) => {
                        f.white = !reveal;
                        None
                    }
                    Cover { reveal, .. } => {
                        f.covered = !reveal;
                        None
                    }
                    Join(_) => {
                        f.finish_join()?;
                        None
                    }
                    Blend(_) => {
                        f.previous = None;
                        None
                    }
                    Surface(..) => {
                        f.finish_surface()?;
                        None
                    }
                    Frame if !f.history.is_empty() && !returned => {
                        assert_eq!(f.vm.pc, 0x58c);
                        assert_eq!(f.vm.vars.global_int(18)?, branch);
                        returned = true;
                        None
                    }
                    Staff | VoiceBusy | Pulse | ReverseSpin(_) | FadeIn(..) => {
                        panic!("unexpected late command")
                    }
                    Frame | Delay(_) | Music(_) | Fade(..) | StopAux(..) | Effect(..) | Close
                    | Impact | Slash(_) | Flash(..) => None,
                };
                f.reply(reply)?;
            }
            assert!(ended);
            assert_eq!(rolling.automatic.len(), if branch == 1 { 4 } else { 5 });
            let states = rolling
                .automatic
                .iter()
                .rev()
                .map(|r| r.route.as_ref().unwrap().label)
                .collect::<Vec<_>>();
            assert_eq!(
                states,
                if branch == 1 {
                    &[0, 0, 0, 803][..]
                } else {
                    &[0, 0, 0, 803, 0][..]
                }
            );
            let latest = &rolling.automatic[0];
            let mut loaded = latest.restore(&s)?;
            if branch == 2 {
                assert_eq!(loaded.module, "FK004C.MES");
                assert!(loaded.archiving);
                loaded.reply(None)?;
                assert_eq!(loaded.drive(&s)?, Command::Message);
                assert_eq!(loaded.pages, 2500);
            } else {
                assert_eq!(loaded.choices.len(), 2);
            }

            assert_eq!((voiced, waits), (9, 1));
            assert_eq!(f.history, [branch]);
            assert!(prompt.is_none());
            if branch == 1 {
                assert_eq!(final_waits, [(2596, Some(0)), (2597, Some(1))]);
            } else {
                assert!(final_waits.is_empty());
            }
            assert_eq!(op, movie.is_some());
            assert_eq!(run, movie.is_some() && branch == 1);
            assert_eq!(f.results, movie.map_or_else(Vec::new, |v| vec![v; 3]));
            assert!(f.looping.is_none());
            assert_eq!(
                &order[..6],
                [
                    "START.MES",
                    "MAIN.MES",
                    "FK001.MES",
                    "FK002.MES",
                    "FK003.MES",
                    "FK004.MES"
                ]
            );
            assert_eq!(
                &order[6..],
                if branch == 1 {
                    &["FK004A.MES", "FK005.MES"][..]
                } else {
                    &["FK004B.MES", "FK004C.MES", "MAIN.MES"][..]
                }
            );
        }
    }
    Ok(())
}

/// The original has two transfers to the same early exit and a third
/// choice whose lower answer calls a nested scenario. Check the actual
/// dispatch, not just the destination strings in the module table.
#[test]
#[ignore = "requires the external 1.01 installation and checked modules"]
fn installed_endings_progress_and_nested_restore() -> Result<()> {
    let mut scripts = installed()?;
    let root = PathBuf::from(std::env::var("FUYUKURU_INSTALL")?);
    let exe = std::fs::read(root.join(spec::JAPANESE))?;
    spec::verify(spec::JAPANESE, &exe)?;
    scripts.catalogue = spec::cg_index(&crysirror_resource::pe::PeData::parse(&exe)?)?;
    assert_eq!(scripts.catalogue.len(), 520);
    for (route, pages, images, movie) in [
        (&[2][..], 2533, 52, Some(1)),
        (&[1, 1], 10853, 276, Some(0)),
        (&[1, 2, 1], 22115, 517, Some(0)),
        (&[1, 2, 2], 22125, 517, Some(1)),
        (&[1, 2, 1], 22115, 517, None),
    ] {
        let mut f = Flow::new(5489, movie.is_some());
        let mut nested = 0;
        let mut exit = false;
        let mut finished = false;
        let mut ack = None;
        let mut prompt = None;
        let mut staff = 0;
        let mut ending_movies = Vec::new();
        let mut last_module = String::new();
        let mut chapter = false;
        let mut patched_bases = Vec::new();
        let mut shake_edges = Vec::new();
        let mut shaking = false;
        for _ in 0..65000 {
            use Command::*;
            let event = f.drive(&scripts).with_context(|| {
                format!(
                    "{route:?} at {} {} {:?} pc={:#x}",
                    f.pages, f.module, f.vm.label, f.vm.pc
                )
            })?;
            if let Some(patch) = &f.bg.alpha_patch {
                assert_eq!(f.module, "FK035.MES");
                assert_eq!(patch, "silky/layer/AFTERTHAT2.AKB");
                assert_eq!(f.pages, pages - 515);
                if patched_bases.last() != Some(&f.bg.path) {
                    patched_bases.push(f.bg.path.clone());
                }
            }
            if shaking != (f.shake == Some(2)) {
                shaking = !shaking;
                assert_eq!(f.module, "FK008.MES");
                shake_edges.push((f.pages, shaking));
            }
            let answer = match event {
                Gallery(_) => bail!("story entered collection"),
                Title if f.pages == 0 => Some(1),
                Title => {
                    assert_eq!(f.module, "MAIN.MES");
                    assert_eq!(f.pages, pages);
                    assert_eq!(f.history, route);
                    assert_eq!(exit, route.len() < 3);
                    assert_eq!(nested, if route == [1, 2, 2] { 12 } else { 0 });
                    assert_eq!(chapter, route.len() == 3);
                    assert_eq!(staff, usize::from(movie.is_none()));
                    if exit {
                        assert!(patched_bases.is_empty());
                    } else {
                        assert_eq!(
                            patched_bases,
                            ["silky/layer/BLACK.AKB", "silky/layer/BG17.AKB"]
                        );
                    }
                    if route == [2] {
                        assert!(shake_edges.is_empty());
                    } else {
                        assert_eq!(shake_edges, [(6239, true), (6243, false)]);
                    }
                    assert_eq!(last_module, if exit { "FK004C.MES" } else { "FK035.MES" });
                    if !exit && movie.is_some() {
                        assert_eq!(ending_movies, ["STRING03.VSD", "STRING04.VSD", "ED.VSD"]);
                    } else {
                        assert!(ending_movies.is_empty());
                    }
                    assert_eq!(f.earned.cg.len(), images);
                    assert_eq!(f.earned.music & (1 << 22) != 0, route.len() == 3);
                    if route.len() == 3 {
                        assert_eq!((f.earned.music, f.earned.scenes), (0x7fffff, 0x1ff));
                        assert!((49..52).all(|n| !f.earned.cg.contains(&n)));
                        assert!((517..520).all(|n| f.earned.cg.contains(&n)));
                    }
                    let n = if route.len() == 3 { 6 } else { 3 };
                    assert_eq!(f.results, movie.map_or_else(Vec::new, |v| vec![v; n]));
                    finished = true;
                    break;
                }
                Choice => {
                    check_layout(&f);
                    let i = f.history.len();
                    assert_eq!(
                        (f.pages, f.vm.label.unwrap(), f.earned.cg.len()),
                        [(2309, 803, 47), (10789, 264, 275), (17860, 179, 348)][i]
                    );
                    assert_eq!(f.module, ["FK004.MES", "FK012.MES", "FK028.MES"][i]);
                    let (speaker, text) = prompt.take().context("missing choice prompt")?;
                    assert_eq!((&f.speaker, &f.text), (&speaker, &text));
                    assert_eq!(f.choices.iter().map(|p| p.0).collect::<Vec<_>>(), [1, 2]);
                    let wait = Receipt::capture(&f)?;
                    for bad in [0, 3] {
                        assert!(f.select(bad).is_err());
                        assert_eq!(Receipt::capture(&f)?, wait);
                    }
                    verify(&f, &scripts)?;
                    f.select(route[i])?;
                    ack = Some(route[i]);
                    continue;
                }
                Frame if ack.is_some() => {
                    assert_eq!(f.vm.vars.global_int(18)?, ack.take().unwrap());
                    None
                }
                Message => {
                    ensure!(
                        display::message_rows(&f.text).count() <= 3,
                        "text exceeds message area at {}",
                        f.pages
                    );
                    check_layout(&f);
                    exit |= f.module == "FK004C.MES";
                    last_module.clone_from(&f.module);
                    if [2309, 10789, 17860].contains(&f.pages) {
                        assert!(!f.text.is_empty());
                        prompt = Some((f.speaker.clone(), f.text.clone()));
                        verify(&f, &scripts)?;
                    }
                    if f.module == "FK028A.MES" {
                        assert_eq!(route, [1, 2, 2]);
                        assert_eq!((f.pages, f.vm.label), (17861 + nested, Some(nested as i32)));
                        assert_eq!(f.vm.context()["scenarios"][0][0], "FK028.MES");
                        nested += 1;
                    }
                    if route == [1, 2, 2] && f.pages == 17873 {
                        assert_eq!((f.module.as_str(), f.vm.label), ("FK028.MES", Some(182)));
                        assert_eq!(f.vm.context()["scenarios"], json!([]));
                    }
                    if f.module == "FK005.MES" && matches!(f.vm.label, Some(938 | 940 | 942)) {
                        let a = (f.vm.label != Some(938)).then_some("silky/layer/EV023_H02.AKB");
                        let b = (f.vm.label != Some(942)).then_some("silky/layer/EV023_H20.AKB");
                        assert_eq!(f.bg.path, "silky/layer/EV023.AKB");
                        assert_eq!((f.bg.overlay.as_deref(), f.bg.overlay2.as_deref()), (a, b));
                        verify(&f, &scripts)?;
                    }
                    if f.pages == pages
                        || matches!(f.pages, 2310 | 2596..=2598 | 10790 | 17861 | 17872..=17873)
                        || f.text.is_empty()
                    {
                        verify(&f, &scripts)?;
                    }
                    f.turn(&scripts)?;
                    continue;
                }
                Archive => {
                    if f.vm.label == Some(304) {
                        assert_eq!((f.module.as_str(), f.pages), ("FK019.MES", 14210));
                        assert!(!chapter);
                        chapter = true;
                        verify(&f, &scripts)?;
                    }
                    None
                }
                Movie => {
                    f.movie_result(movie.context("unexpected movie")?)?;
                    continue;
                }
                Staff => {
                    assert!(movie.is_none());
                    assert_eq!(f.module, "FK035.MES");
                    assert_eq!(f.music.as_deref(), Some("silky/music/ED.WAV"));
                    staff += 1;
                    Some(0)
                }
                Open(path) if f.module == "FK035.MES" => {
                    ending_movies.push(path.strip_prefix("silky/movie/").unwrap().to_owned());
                    None
                }
                VoiceBusy | Poll(_) | EffectBusy(_) | MusicBusy => Some(0),
                Cover { reveal, .. } => {
                    f.covered = !reveal;
                    None
                }
                ReverseSpin(_) => {
                    f.white = false;
                    None
                }
                Spin(_, r) => {
                    f.white = !r;
                    None
                }
                Blend(_) => {
                    f.previous = None;
                    None
                }
                Join(_) => {
                    f.finish_join()?;
                    None
                }
                Surface(..) => {
                    f.finish_surface()?;
                    None
                }
                Frame | Open(_) | Loop(_) | Delay(_) | Music(_) | Fade(..) | StopAux(..)
                | Effect(..) | Close | Impact | Slash(_) | Flash(..) | Pulse | FadeIn(..) => None,
            };
            f.reply(answer)?;
        }
        assert!(finished && ack.is_none() && prompt.is_none());
    }
    Ok(())
}
#[test]
#[ignore = "requires the external reviewed Fuyukuru 1.01 script and VO corpus"]
fn installed_scenes_return_and_jump_only_in_their_own_session() -> Result<()> {
    let s = installed()?;
    for (id, expected) in [571, 850, 1145, 1162, 969, 987, 696, 805, 554]
        .into_iter()
        .enumerate()
    {
        let mut f = Flow::recall(&s, 5489, true, id as u8)?;
        let mut back = false;
        let mut voices = 0;
        let mut vo = false;
        for _ in 0..6000 {
            use Command::*;
            let cmd = f.drive(&s)?;
            let reply = match cmd {
                Message => {
                    check_layout(&f);
                    assert_eq!(f.module, format!("FK_SCENE_{:02}.MES", id + 1));
                    voices += usize::from(f.voice.is_some());
                    let check = f.pages == 1 || f.pages == expected || (!vo && f.track.is_some());
                    vo |= f.track.is_some();
                    if check {
                        let r = Receipt::capture(&f)?;
                        let restored = r.restore_in(&s, Some(id as u8))?;
                        assert_eq!(serde_json::to_vec(&restored)?, serde_json::to_vec(&f)?);
                        assert!(r.restore_in(&s, Some((id as u8 + 1) % 9)).is_err());
                        assert!(r.restore(&s).is_err());
                    }
                    f.turn(&s)?;
                    continue;
                }
                Gallery(1) => {
                    assert_eq!(f.module, "OMAKE.MES");
                    assert_eq!(f.pages, expected);
                    assert!(f.history.is_empty());
                    back = true;
                    break;
                }
                VoiceBusy | Poll(_) | MusicBusy | EffectBusy(_) => Some(0),
                Cover { reveal, .. } => {
                    f.covered = !reveal;
                    None
                }
                Blend(_) => {
                    f.previous = None;
                    None
                }
                Join(_) => {
                    f.finish_join()?;
                    None
                }
                Surface(..) => {
                    f.finish_surface()?;
                    None
                }
                Frame | Delay(_) | Music(_) | Fade(..) | StopAux(..) | Effect(..) | Close
                | FadeIn(..) | Pulse | Impact | Slash(_) | Flash(..) => None,
                other => bail!("unexpected scene {} command {other:?}", id + 1),
            };
            f.reply(reply)?;
        }
        assert!(back && voices > 0);
        assert_eq!(vo, id == 3);
    }
    Ok(())
}
