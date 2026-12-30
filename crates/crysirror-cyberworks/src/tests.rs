// SPDX-License-Identifier: MPL-2.0
use super::*;
use script::Arg::{self, Address as A, Number as N};

fn command(op: i32, args: &[Arg]) -> Vec<u8> {
    let mut out = b"M#N".to_vec();
    out.extend(op.to_le_bytes());
    for arg in args {
        let (t, x) = match arg {
            N(x) => (b'N', x),
            A(x) => (b'A', x),
        };
        out.push(t);
        out.extend(x.to_le_bytes());
    }
    row(&out)
}
fn row(data: &[u8]) -> Vec<u8> {
    let mut out = (data.len() as u32).to_le_bytes().to_vec();
    out.extend(data);
    out
}
#[test]
fn boundaries_and_malformed_operands() {
    for bad in [
        vec![],
        vec![0; 4],
        vec![255; 4],
        row(&[0; 1025]),
        row(b"M?N1234"),
        row(b"M#N1234Z"),
        row(b"M#N1234N"),
        row(b"M#N1234S\x02\0\0\0x"),
        row(b"S\x01\0\0\0xy"),
    ] {
        assert!(Script::parse(&bad).is_err());
    }
    let s = [
        row(b"MLN\0\0\0\0"),
        row(b"M$N\x03\0\0\0N\x02\0\0\0"),
        row(b"S\x02\0\0\0ab"),
        row(b"M#N<\0\0\0S\x01\0\0\0x"),
    ]
    .concat();
    let p = Script::parse(&s).unwrap();
    assert_eq!(p.records.len(), 4);
    assert!(matches!(p.records[0].op, Instruction::Label(0)));
    assert!(matches!(p.records[1].op, Instruction::Layer(3)));
    assert!(matches!(p.records[2].op, Instruction::Text(2)));
    assert_eq!(p.records[3].string.as_deref(), Some(b"x".as_slice()));
    assert!(p.records[3].expect::<0>().is_err());
}
#[test]
fn assignment_and_signed_expression_rules() -> Result<()> {
    let mut vars = Vars::default();
    for (op, args, result) in [
        (3, vec![A(1), N(-19)], -19),
        (7, vec![A(1), A(1), N(4)], -4),
        (5, vec![A(1), N(1), A(1)], 5),
        (4, vec![A(1), A(1), A(1)], 10),
        (6, vec![A(1), A(1), N(-2)], -20),
        (7, vec![A(1), A(1), N(0)], 0),
        (4, vec![A(1), N(i32::MAX), N(1)], i32::MIN),
    ] {
        let p = Script::parse(&command(op, &args))?;
        vars.assign(op, &p.records[0])?;
        assert_eq!(vars.value(A(1)), result);
    }
    let p = Script::parse(&command(3, &[N(0), A(1)]))?;
    assert!(vars.assign(3, &p.records[0]).is_err());
    Ok(())
}
#[test]
fn comparison_and_repeated_nested_markers() -> Result<()> {
    let mut vars = Vars::default();
    vars.set(3, -7)?;
    for (op, want) in [
        (b'!', 1),
        (b'<', 1),
        (b'=', 5),
        (b'>', 5),
        (b'[', 1),
        (b']', 5),
    ] {
        let s = [
            command(8, &[A(3), N(op.into()), N(-1), N(1)]),
            command(8, &[N(1), N(61), N(0), N(2)]),
            command(9, &[N(2)]),
            command(10, &[N(2)]),
            command(9, &[N(1)]),
            command(10, &[N(1)]),
            command(10, &[N(1)]),
        ]
        .concat();
        let p = Script::parse(&s)?;
        assert_eq!(vars.branch(&p, &p.records[0], 1)?, want);
        assert_eq!(p.after_marker(4, 1, false)?, 6);
        assert_eq!(p.after_marker(6, 1, true)?, 7);
        assert!(p.after_marker(7, 1, true).is_err());
        assert!(index(&p, -1).is_err());
        assert!(index(&p, 7).is_err());
    }
    Ok(())
}
#[test]
fn a_page_wait_accepts_only_forward_input_or_its_auto_deadline() {
    let flags = Flags::default();
    let page = Wait::Page(None);
    for b in [0, buttons::MOUSE_RIGHT, buttons::WHEEL_UP, buttons::ESCAPE] {
        assert_eq!(page.resume(u64::MAX, b, &flags), None);
    }
    for b in [
        buttons::SPACE,
        buttons::ENTER,
        buttons::MOUSE_LEFT,
        buttons::WHEEL_DOWN,
    ] {
        assert_eq!(page.resume(0, b, &flags), Some(None));
    }
    assert_eq!(Wait::Page(Some(9)).resume(8, 0, &flags), None);
    assert_eq!(Wait::Page(Some(9)).resume(9, 0, &flags), Some(None));
}

#[test]
fn click_targets_and_timer_are_distinct() {
    let mut flags = Flags::default();
    let click = Wait::Click([2, 5, 8, 9]);
    for (b, pc) in [
        (buttons::MOUSE_LEFT, 2),
        (buttons::ENTER, 2),
        (buttons::MOUSE_RIGHT, 5),
        (buttons::WHEEL_DOWN, 8),
        (buttons::WHEEL_UP, 9),
    ] {
        assert_eq!(click.resume(0, b, &flags), Some(Some(pc)));
    }
    flags.lock_right = true;
    assert_eq!(click.resume(0, buttons::MOUSE_RIGHT, &flags), None);
    let timed = Wait::Timed {
        input: 2,
        timeout: 4,
        deadline: 100,
    };
    assert_eq!(timed.resume(99, 0, &flags), None);
    assert_eq!(timed.resume(99, buttons::SPACE, &flags), Some(Some(2)));
    flags.lock = true;
    assert_eq!(timed.resume(100, 0, &flags), Some(Some(4)));
    assert_eq!(click.resume(100, buttons::ENTER, &flags), None);
    assert_eq!(Wait::Delay(100).resume(100, 0, &flags), Some(None));
}

#[test]
fn table_bank_aliases_and_mixed_indices() -> Result<()> {
    let mut vars = Vars::default();
    let mut tables = Tables::default();
    vars.set(1, 7)?;
    vars.set(2, 42)?;
    for (op, args, expected) in [
        (124, [N(1), A(1), A(2)], 0),
        (125, [N(1), N(7), A(3)], 42),
        (125, [N(0), A(1), A(3)], 0),
        (124, [N(1), N(7), N(-2)], 0),
        (125, [N(1), A(1), A(3)], -2),
        (124, [N(1), N(7), N(0)], -2),
        (125, [N(1), A(1), A(3)], 0),
    ] {
        let p = Script::parse(&command(op, &args))?;
        tables.access(&mut vars, &p.records[0], op == 124)?;
        assert_eq!(vars.value(A(3)), expected);
    }
    Ok(())
}

#[test]
fn interpolation_and_unsigned_random_reduction() -> Result<()> {
    let mut vars = Vars::default();
    vars.set(5, -19)?;
    for (span, elapsed, result) in [(4, 1, -13), (4, 5, 8), (0, 0, i32::MIN)] {
        let p = Script::parse(&command(145, &[A(1), A(5), N(3), N(span), N(elapsed)]))?;
        vars.interpolate(&p.records[0])?;
        assert_eq!(vars.value(A(1)), result);
    }
    let p = Script::parse(&command(146, &[A(1), A(5), N(3)]))?;
    for (sample, expected) in [(0, -19), (21, 2), (22, 3), (23, -18)] {
        vars.random(&p.records[0], sample)?;
        assert_eq!(vars.value(A(1)), expected);
    }
    let p = Script::parse(&command(146, &[A(1), A(5), A(5)]))?;
    assert!(vars.random(&p.records[0], 4).is_err());
    let f = Flags::default();
    assert_eq!(Wait::Interval(5).resume(4, buttons::MOUSE_LEFT, &f), None);
    assert_eq!(Wait::Interval(5).resume(5, 0, &f), Some(None));
    Ok(())
}

#[test]
fn explicit_bank_boundaries_and_call_local_lifetime() -> Result<()> {
    let mut vars = Vars::with_banks(Some([3, 2]))?;
    for n in [-1, 0, 3, 4, 5, 6] {
        vars.set(n, n + 5)?;
    }
    assert_eq!(vars.value(A(6)), 0);
    vars.declare(1)?;
    vars.set(6, 8)?;
    let parent = vars.swap_locals(Default::default());
    assert_eq!(vars.value(A(6)), 0);
    vars.declare(1)?;
    vars.set(6, 90)?;
    vars.set(4, 47)?;
    vars.swap_locals(parent);
    assert_eq!([vars.value(A(6)), vars.value(A(4))], [8, 47]);
    vars.restart();
    assert_eq!(
        [-1, 0, 3, 4, 5, 6].map(|n| vars.value(A(n))),
        [4, 0, 0, 47, 10, 0]
    );
    assert!(Vars::default().declare(1).is_err());
    assert!(Vars::with_banks(Some([i32::MAX, 1])).is_err());
    Ok(())
}

#[test]
fn grid_rows_columns_and_both_destination_tags() -> Result<()> {
    let grids = [vec![vec![5, 7], vec![9, 11]]];
    let mut vars = Vars::default();
    vars.set(7, 1)?;
    for x in [A(7), N(1)] {
        for y in [A(7), N(1)] {
            for dest in [A(5), N(5)] {
                let p = Script::parse(&command(137, &[N(0), x, y, dest]))?;
                vars.grid(&grids, &p.records[0])?;
                assert_eq!(vars.value(A(5)), 11);
                assert!(vars.grid(&[], &p.records[0]).is_err());
            }
        }
    }
    for (x, y, want) in [(0, 1, 9), (1, 0, 7), (2, 0, 0), (-1, 0, 0), (0, 4, 0)] {
        let p = Script::parse(&command(137, &[N(0), N(x), N(y), A(5)]))?;
        vars.grid(&grids, &p.records[0])?;
        assert_eq!(vars.value(A(5)), want);
    }
    Ok(())
}

#[test]
fn win32_2018_dispatch_assigns_aliases_and_holes() {
    let ops: Vec<_> = (0..=170)
        .filter(|&op| script::native_handler(op).is_some())
        .collect();
    assert_eq!(ops.len(), 157);
    for id in [
        -1, 12, 14, 15, 20, 38, 78, 88, 89, 113, 133, 140, 141, 142, 169, 171, 9999,
    ] {
        assert_eq!(script::native_handler(id), None);
    }
    for (first, second) in [(4, 7), (18, 22), (41, 92), (90, 94)] {
        assert_eq!(
            script::native_handler(first),
            script::native_handler(second)
        );
    }
    assert_eq!(script::native_handler(31), Some(0x45c7a0));
}

#[test]
fn fixed_delay_and_read_advancement_have_separate_latches() -> Result<()> {
    let mut skip = skip::Skip::default();
    let wait = Wait::Fixed(120);
    assert_eq!(wait.resume(1, buttons::ENTER, &Flags::default()), None);
    assert_eq!(wait.resume(120, 0, &Flags::default()), Some(None));
    skip.advance();
    assert!(!skip.advancing());
    skip.page(1, 7, false)?;
    skip.advance();
    assert!(!skip.advancing());
    skip.page(1, 7, false)?;
    skip.advance();
    assert!(skip.advancing());
    skip.page(2, 7, false)?;
    assert!(!skip.advancing());
    skip.allow_advance();
    skip.advance();
    assert!(skip.advancing());
    skip.end();
    assert!(!skip.advancing());
    Ok(())
}

#[test]
fn old_records_have_one_string_tail_and_do_not_change_branch_pcs() -> Result<()> {
    let mut show = command(27, &[N(1), A(7), N(3), N(34), N(1)]);
    show[5] = b'$';
    let mut hide = command(27, &[N(0), N(2)]);
    hide[5] = b'$';
    let script = [
        row(b"S\xff\xff\x02\x82\xa0\x82\xa2\x01\x95\x5c"),
        show.clone(),
        row(b"MLN\0\0\0\0"),
        command(50, &[N(1), N(2), N(3)]),
        hide,
        command(43, &[N(5)]),
        command(49, &[N(9999)]),
        row(b"M#N<\0\0\0Sraw"),
        command(10, &[N(1)]),
    ]
    .concat();
    assert!(recognizes_scenario_2005(&script)?);
    assert!(recognizes_scenario(&script).is_err());
    let (s, _) = profile2005::parse(&script)?;
    assert_eq!(s.records.len(), 9);
    assert_eq!(
        profile2005::text(s.records[0].string.as_deref().unwrap())?,
        "表（あい）"
    );
    assert_eq!(
        s.records[1].expect()?,
        [N(1), N(0), A(7), N(3), N(34), N(1)]
    );
    assert_eq!(s.records[3].numbers()?, [1, 2, 3, 3]);
    assert_eq!(s.records[4].numbers()?, [0, 2, 1]);
    assert_eq!(s.records[5].numbers()?, [5, 0]);
    s.records[6].expect::<0>()?;
    assert_eq!(s.records[7].string.as_deref(), Some(b"raw".as_slice()));
    assert_eq!(s.after_marker(0, 1, true)?, 9);
    assert!(!recognizes_scenario_2005(&command(71, &[]))?);
    assert!(!recognizes_scenario_2005(&row(b"Splain"))?);
    let mut modern = command(27, &[N(1), N(0), N(1), N(3), N(34), N(1)]);
    modern[5] = b'$';
    for tail in [
        modern,
        command(43, &[N(1), N(0)]),
        command(50, &[N(1); 4]),
        command(112, &[N(1)]),
        command(78, &[]),
        command(116, &[]),
        row(b"S\x01\0\0\0a"),
        row(b"S\x01a\x02b"),
        row(b"S\x81"),
    ] {
        assert!(recognizes_scenario_2005(&[show.clone(), tail].concat()).is_err());
    }
    Ok(())
}

#[test]
#[ignore = "requires CYBERWORKS_2005_GAME containing Arc01.dat and Arc04.dat"]
fn installed_2005_scenario_abis() -> Result<()> {
    use crysirror_core::service::{AssetReader, MemoryAssetReader};
    use crysirror_resource::{DecodeContext, DependencyResolver, read_all};
    struct Scripts(Arc<dyn AssetReader>);
    impl DependencyResolver for Scripts {
        fn open(&self, path: &str) -> Result<Arc<dyn AssetReader>> {
            ensure!(path == "Arc04.dat", "unexpected 2005 scenario volume");
            Ok(self.0.clone())
        }
    }
    let root = std::path::PathBuf::from(
        std::env::var_os("CYBERWORKS_2005_GAME").context("CYBERWORKS_2005_GAME")?,
    );
    let open = |name: &str| -> Result<Arc<dyn AssetReader>> {
        let path = root.join(name);
        ensure!(path.metadata()?.len() <= 32 << 20, "test volume size");
        Ok(Arc::new(MemoryAssetReader(Arc::from(std::fs::read(path)?))))
    };
    let mut cx = DecodeContext::new(ClientId(1));
    cx.source_name = Some("Arc01.dat".into());
    cx.parameters
        .insert("cyberworks/dat".into(), json!({"data_files":["Arc04.dat"]}));
    cx.resolver = Some(Arc::new(Scripts(open("Arc04.dat")?)));
    let archive = crysirror_formats_arc::legacy_archive("cyberworks/dat")
        .context("missing Cyberworks reader")?
        .open(open("Arc01.dat")?, &cx)?;
    let mut seen = std::collections::BTreeSet::new();
    let (mut scenes, mut records, mut text, mut show, mut hide, mut labels) = (0, 0, 0, 0, 0, 0);
    for entry in archive
        .entries()
        .iter()
        .filter(|e| e.metadata["native_type"] == "a0")
    {
        let data = read_all(archive.open(entry.id, &cx)?.as_ref(), 8 << 20)?;
        let (script, unique) =
            profile2005::parse(&data).with_context(|| format!("scene {scenes}"))?;
        if scenes == 0 {
            assert!(unique);
        }
        scenes += 1;
        records += script.records.len();
        for r in &script.records {
            match r.op {
                Instruction::Command(op) => {
                    seen.insert(op);
                    if op == 50 {
                        let [left, right, down, up] = r.numbers()?;
                        assert_eq!(down, up);
                        for pc in [left, right, down] {
                            index(&script, pc)?;
                        }
                    } else if op == 1 {
                        index(&script, r.numbers::<1>()?[0])?;
                    }
                }
                Instruction::Text(_) => text += 1,
                Instruction::Label(_) => labels += 1,
                Instruction::Layer(_) => match r.args.first() {
                    Some(N(0)) => {
                        r.expect::<3>()?;
                        hide += 1;
                    }
                    Some(N(1)) => {
                        r.expect::<6>()?;
                        show += 1;
                    }
                    _ => bail!("unexpected 2005 layer selector"),
                },
            }
        }
    }
    let (mut layers, mut motions, mut frames, mut cels) = (0, 0, 0, 0);
    for entry in archive.entries() {
        match entry.metadata["native_type"].as_str() {
            Some("f0") => {
                let data = read_all(archive.open(entry.id, &cx)?.as_ref(), 1 << 20)?;
                stage::Definition::for_profile(&data, true)?;
                layers += 1;
            }
            Some("m0") => {
                let data = read_all(archive.open(entry.id, &cx)?.as_ref(), 8 << 20)?;
                let (n, m) = timeline::validate_2005(&data)?;
                motions += 1;
                frames += n;
                cels += m;
            }
            _ => {}
        }
    }
    assert_eq!((layers, motions, frames, cels), (216, 3, 24806, 29807));
    assert_eq!((scenes, records, seen.len()), (126, 90467, 63));
    assert_eq!((text, show, hide, labels), (41000, 5360, 970, 935));
    Ok(())
}

// One operand form per 431780 dispatch entry. These assertions cover parsing
// only. Effects, input and media need their separate behavior tests.
#[test]
fn old_command_and_layer_inventory() -> Result<()> {
    let mut commands = 0;
    for op in (0..=115).chain([10000]) {
        let args: &[Arg] = match op {
            0..=2
            | 9
            | 10
            | 15
            | 16
            | 18
            | 22
            | 23
            | 25
            | 27
            | 31
            | 32
            | 35
            | 39
            | 41
            | 43
            | 44
            | 46..=48
            | 77
            | 80
            | 81
            | 90
            | 92..=94
            | 106
            | 109
            | 114
            | 10000 => &[N(1)],
            11 | 37 | 72 | 79 | 96 | 105 | 113 | 115 => &[N(1), N(2)],
            36 | 40 | 50 | 91 | 100 | 110 | 111 => &[N(1), N(2), N(3)],
            12 | 20 => &[N(1), N(2), N(3), N(4)],
            112 => &[N(1), N(2), N(3), N(4), N(1000)],
            3 | 19 | 42 => &[A(1), N(2)],
            4..=7 => &[A(1), N(2), N(3)],
            8 => &[N(1), N(61), N(2), N(3)],
            28 => &[N(1), A(2), N(3)],
            63 | 64 => &[A(1)],
            78 => continue,
            _ => &[],
        };
        let mut data = command(op, args);
        if matches!(op, 59 | 60) {
            data.extend_from_slice(b"Sabc");
            data[..4].copy_from_slice(&11u32.to_le_bytes());
        }
        let (s, _) = profile2005::parse(&data).with_context(|| format!("2005 command {op}"))?;
        assert!(matches!(s.records[0].op,Instruction::Command(n) if n==op));
        commands += 1;
    }
    assert_eq!(commands, 116);
    for op in [-1, 78, 116, 9999, 10001] {
        assert!(profile2005::parse(&command(op, &[])).is_err());
    }
    for selector in 0..=3 {
        let len = if selector == 0 { 2 } else { 5 };
        let mut data = command(1, &[N(selector), N(1), N(0), N(0), N(1)][..len]);
        data[5] = b'$';
        let (s, _) = profile2005::parse(&data)?;
        assert!(matches!(s.records[0].op, Instruction::Layer(1)));
    }
    Ok(())
}

#[test]
fn startup_abi_follows_only_bounded_direct_scene_transfers() {
    let old = command(43, &[N(-1)]);
    let bootstrap = command(2, &[N(9)]);
    let mut visits = vec![];
    assert!(recognizes_startup_2005(&bootstrap, |id| {
        visits.push(id);
        match id {
            9 => Some(command(11, &[N(3), N(0)])),
            3 => Some(old.clone()),
            _ => None,
        }
    }));
    assert_eq!(visits, [9, 3]);
    for bytes in [
        command(71, &[]),
        command(2, &[N(0)]),
        command(11, &[N(3), N(1)]),
        [command(71, &[]), bootstrap.clone()].concat(),
    ] {
        assert!(!recognizes_startup_2005(&bytes, |_| panic!(
            "unreachable scene"
        )));
    }
    assert!(!recognizes_startup_2005(&bootstrap, |_| None));
    assert!(!recognizes_startup_2005(&bootstrap, |_| Some(
        bootstrap.clone()
    )));
    assert!(!recognizes_startup_2005(&bootstrap, |_| Some(command(
        43,
        &[N(-1), N(0)]
    ))));
    let mut count = 0;
    assert!(!recognizes_startup_2005(&bootstrap, |id| {
        count += 1;
        Some(command(0, &[N(id + 1)]))
    }));
    assert_eq!(count, 3);
}
