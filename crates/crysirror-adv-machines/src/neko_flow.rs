// SPDX-License-Identifier: MPL-2.0
//! ADVScript2 flow factory. Ordinals address native std::map keys, not file order.
use super::*;
use crate::scene::{Layers, Scene};
use crysirror_core::service::{InputFrame, buttons};
use serde_json::json;

#[path = "neko_flow_credits.rs"]
mod credits;
#[path = "neko_flow_native.rs"]
mod native;
pub(super) use native::{Chapter, Route};
#[path = "neko_flow_select.rs"]
mod select;
#[path = "neko_flow_title_2017.rs"]
mod title;
use credits::Credits;
use select::Selection;

#[derive(Default)]
pub(super) struct Macros([Vec<u32>; 2]);

#[derive(Default, Serialize, Deserialize)]
pub(super) struct Flags {
    banks: [BTreeMap<u32, i32>; 2],
    scenario_status: Option<u32>,
    #[serde(default)]
    modal: Option<Modal>,
    #[serde(default)]
    no_exit_confirmation: bool,
    #[serde(default)]
    no_load_confirmation: bool,
    #[serde(default)]
    no_help: bool,
}

impl Flags {
    pub(super) fn scenario(&self, index: u32) -> i32 {
        self.banks[1].get(&index).copied().unwrap_or_default()
    }
}

#[derive(Serialize, Deserialize)]
enum Modal {
    Select(Selection),
    Title(title::Title),
    Credits(Credits),
    Return {
        view: bool,
        frames: u32,
    },
    ExternalScene {
        definition: String,
        mode: i32,
        frames: u32,
    },
}

impl Script {
    pub(super) fn flow_step(&self, id: u32, node: &Node, s: &mut State) -> Result<Output> {
        let a = &node.args;
        let flags = &mut s.neko.flags;
        ensure!(flags.modal.is_none(), "Neko flow reentered a modal scene");
        match node.op {
            // CTalkEnd 45EEE0. With a nonzero mode the timer is the
            // transition *into* scene 5, not the duration of the roll.
            2 if a[0] != 0 => {
                let frames = a[1]
                    .checked_mul(60)
                    .filter(|&x| x >= 0)
                    .context("invalid staff roll transition")?
                    / 1000;
                flags.modal = Some(Modal::Credits(Credits::new(frames as u32)));
                s.scene.dirty = true;
                Ok(Output::NekoCredits)
            }
            // CTalkEnd 45EF49 switches the outer scene to 28 in 30 ticks.
            // CViewTalkEnd 45EFD0 -> 408000 queues a separate replay exit.
            2 | 22 => {
                let view = node.op == 22;
                if view {
                    s.neko.play_view = false;
                }
                flags.modal = Some(Modal::Return { view, frames: 0 });
                s.scene.dirty = true;
                Ok(if view {
                    Output::Frame
                } else {
                    Output::NekoReturn(false)
                })
            }
            3 | 20 => {
                let path = sjis(&self.bytes[node.strings[1].clone()])?.replace('\\', "/");
                VfsPath::new(Mount::Asset, &path)?;
                let selection = if node.op == 3 {
                    Selection::new(a)?
                } else {
                    let index = self.macros.resolve(0, a[0])?;
                    Selection::view(flags.banks[0].get(&index).copied().unwrap_or_default())
                };
                // Bind the two native buttons to the same successor. The
                // subsequent CResultSelect reads their zero-based UI index.
                ensure!(s.scene.choices.is_empty(), "stale Neko choices");
                for _ in 0..2 {
                    s.scene.choices.push((path.clone(), node.next));
                }
                s.scene.choose()?;
                flags.modal = Some(Modal::Select(selection));
                Ok(Output::NekoChoice(path))
            }
            // CCallFlowChart 45DFA0 literally returns 0. Unlike returns 1/2,
            // 45CD0C..45CDCF yields without moving the flow iterator.
            30 => {
                s.pc = id;
                Ok(Output::Frame)
            }
            // 45E9E8 -> 677200 -> 45E5B0: CFLCControll does NOT make
            // the presence check in CFLCChecker. Preserve the raw string
            // and signed mode for the scene; no file or device I/O here.
            // 414D50 -> 4149F0 consumes +76684 and +28D6C on scene entry.
            40 => {
                let definition = sjis(&self.bytes[node.strings[1].clone()])?;
                flags.modal = Some(Modal::ExternalScene {
                    definition,
                    mode: a[0],
                    frames: 0,
                });
                s.scene.dirty = true;
                Ok(Output::Frame)
            }
            // CFLCChecker 45E520 first probes the USB device (4D06D0).
            // No HID backend is mounted. This path precedes all flag tests.
            41 => {
                s.pc = node.next;
                Ok(Output::Continue)
            }
            _ => unreachable!(),
        }
    }
}

fn player_table(
    fs: &dyn ClientStorage,
    parse: fn(&[u8]) -> Result<Option<Vec<String>>>,
) -> Result<Option<Vec<String>>> {
    let mut found = None;
    for path in fs.list(Mount::Asset, "")? {
        if !path.to_ascii_lowercase().ends_with(".exe") {
            continue;
        }
        let Ok(exe) = read(fs, &path) else { continue };
        let Ok(pe) = crysirror_resource::pe::PeData::parse(&exe) else {
            continue;
        };
        for section in pe
            .sections()
            .iter()
            .filter(|s| s.name.starts_with(b".rdata\0"))
        {
            let data = pe.rva_slice(section.rva, section.file_size as usize)?;
            if let Some(names) = parse(data)? {
                ensure!(found.is_none(), "ambiguous Neko scene resource table");
                found = Some(names);
            }
        }
    }
    Ok(found)
}

impl ContextState {
    // nekopack/masked-bmp is a path-based decoder. It opens the sibling
    // BMP relative to the ALP through the existing resource service.
    pub(crate) fn flow_image(fs: &dyn ClientStorage, path: String) -> Result<String> {
        VfsPath::new(Mount::Asset, &path)?;
        if let Some(stem) = path.strip_suffix(".bmp") {
            let mask = format!("{stem}.alp");
            if fs.exists(&VfsPath::new(Mount::Asset, &mask)?) {
                return Ok(mask);
            }
        }
        Ok(path)
    }

    pub(crate) fn valid_flow(&self, scene: &Scene, canvas: [u32; 2]) -> bool {
        match &self.flags.modal {
            None => true,
            Some(Modal::Select(menu)) => self.flow && menu.valid(scene, canvas),
            Some(Modal::Title(title)) => self.flow && title.valid(),
            Some(Modal::Credits(roll)) => self.flow && roll.valid(),
            Some(Modal::Return { frames, .. }) => self.flow && *frames <= 30,
            Some(Modal::ExternalScene {
                definition, frames, ..
            }) => {
                self.flow
                    && *frames <= 30
                    && definition.len() <= 3 * 65536
                    && !definition.contains('\0')
            }
        }
    }

    pub(super) fn advance_flow(&mut self, scene: &mut Scene, _dt: u32) {
        // Like the shake/sand counters, these are native presentation ticks.
        match &mut self.flags.modal {
            None => return,
            Some(Modal::Select(menu)) => {
                scene.dirty |= menu.tick();
                return;
            }
            Some(Modal::Title(title)) => {
                scene.dirty |= title.tick();
                return;
            }
            Some(Modal::Credits(roll)) => roll.tick(),
            Some(Modal::ExternalScene { frames, .. } | Modal::Return { frames, .. }) => {
                *frames = (*frames + 1).min(30)
            }
        }
        scene.dirty = true;
    }

    pub(crate) fn flow_input(
        &mut self,
        scene: &mut Scene,
        frame: &InputFrame,
        keys: u64,
    ) -> Result<bool> {
        match &mut self.flags.modal {
            None => return Ok(true),
            Some(Modal::Select(menu)) => {
                if !menu.input(scene, frame, keys)? {
                    return Ok(false);
                }
                scene.choices.clear();
                scene.choosing = false;
            }
            Some(Modal::Title(title)) => {
                title.input(scene, self.canvas, frame, keys, &mut self.flags.banks[0])?;
                self.flags.no_exit_confirmation = title.no_exit_confirmation();
                self.flags.no_load_confirmation = title.no_load_confirmation();
                self.flags.no_help = title.no_help();
                return Ok(false);
            }
            Some(Modal::Credits(roll)) => {
                if !roll.input(keys) {
                    return Ok(false);
                }
            }
            Some(Modal::ExternalScene { frames, mode, .. }) => {
                if *frames < 30 {
                    return Ok(false);
                }
                // 45E5EE schedules outer scene 4 with 46667B(1, 30).
                // Never fall through to the next FLOW node at the boundary.
                anyhow::bail!("unsupported Neko external FeeLinC scene 4 (mode {mode})");
            }
            Some(Modal::Return { view, frames }) => {
                if *frames < 30 {
                    return Ok(false);
                }
                // 440fab..44102c writes the pre-replay snapshot. 408196
                // reads it and 40821c..4083ea restores up to ten auxiliary
                // scene states. A raw replay FLOW is missing this caller.
                if *view {
                    anyhow::bail!(
                        "Neko replay return requires the play_view save and scene menu (408000)"
                    );
                }
                anyhow::bail!("Neko title scene 28 assets not bound");
            }
        }
        self.flags.modal = None;
        scene.dirty = true;
        Ok(true)
    }

    pub(crate) fn draw_flow(&self, layers: &mut Layers, canvas: [u32; 2]) {
        match &self.flags.modal {
            None => {}
            Some(Modal::Select(menu)) => menu.draw(layers),
            Some(Modal::Title(title)) => title.draw(layers, canvas),
            Some(Modal::Credits(roll)) => roll.draw(layers, canvas),
            Some(Modal::ExternalScene { frames, .. } | Modal::Return { frames, .. }) => {
                blackout(layers, canvas, *frames, 30)
            }
        }
    }
}

fn blackout(layers: &mut Layers, [w, h]: [u32; 2], frame: u32, ticks: u32) {
    let alpha = (u64::from(frame) * 255 / u64::from(ticks.max(1))).min(255);
    layers.insert(
        91010,
        json!({"id":91010,"order":[90010,0],"rect":[0,0,w,h],
        "paint":{"kind":"solid","color":[0,0,0,alpha]}}),
    );
}

fn slot(n: i32) -> Result<u32> {
    ensure!((0..10_000).contains(&n), "invalid Neko flag index {n}");
    Ok(n as u32)
}
impl Macros {
    pub(super) fn parse(bytes: &[u8]) -> Result<Self> {
        // Compare the original CP932 bytes. A Unicode collation changes ordinals.
        let mut groups: [BTreeMap<&[u8], u32>; 2] = Default::default();
        let mut section = None;
        for line in bytes.split(|c| *c == b'\n') {
            let mut words = line
                .split(|c| c.is_ascii_whitespace() || *c == 0)
                .filter(|s| !s.is_empty());
            let Some(name) = words.next() else { continue };
            if name.starts_with(b"//") {
                continue;
            }
            if name == b"#p" {
                section = match words.next() {
                    Some(b"Global") => Some(0usize),
                    Some(b"Senario") => Some(1),
                    _ => None,
                };
            } else if name == b"##" {
                section = None
            } else if let Some(i) = section {
                let value = std::str::from_utf8(words.next().context("Neko macro missing slot")?)?
                    .parse::<i32>()?;
                groups[i].insert(name, slot(value)?);
            }
        }
        Ok(Self(groups.map(|map| map.into_values().collect())))
    }
    fn resolve(&self, bank: usize, ordinal: i32) -> Result<u32> {
        self.0
            .get(bank)
            .and_then(|v| v.get(ordinal as usize))
            .copied()
            .with_context(|| format!("undefined Neko flag macro {bank}:{ordinal}"))
    }
    pub(super) fn execute(&self, node: &Node, s: &mut State) -> Result<()> {
        let a = &node.args;
        let flags = &mut s.neko.flags;
        let selected = s.scene.selected as i32;
        // 2017 CResultSelect and CViewResultSelect use +408 on success, +404 otherwise.
        let branch = match node.op {
            4 => selected == a[0],
            5 | 6 => {
                let bank = a[0] as usize;
                ensure!(bank < 2, "invalid Neko flag bank {bank}");
                let index = self.resolve(bank, a[1 + bank])?;
                // Unlike the left operand, the right side is a raw slot or immediate.
                let rhs = match a[4] {
                    0 | 1 => flags.banks[a[4] as usize]
                        .get(&slot(a[5])?)
                        .copied()
                        .unwrap_or_default(),
                    2 => a[5],
                    n => anyhow::bail!("invalid Neko flag operand {n}"),
                };
                let dest = &mut flags.banks[bank];
                let lhs = dest.get(&index).copied().unwrap_or_default();
                if node.op == 6 {
                    let value = match a[3] {
                        0 => rhs,
                        1 => lhs.wrapping_add(1),
                        2 => lhs.wrapping_sub(1),
                        3 => lhs.wrapping_add(rhs),
                        4 => lhs.wrapping_sub(rhs),
                        n => anyhow::bail!("invalid Neko flag operation {n}"),
                    };
                    dest.insert(index, value);
                    return Ok(());
                }
                match a[3] {
                    0 => lhs == rhs,
                    1 => lhs != rhs,
                    2 => lhs <= rhs,
                    3 => lhs >= rhs,
                    4 => lhs < rhs,
                    5 => lhs > rhs,
                    n => anyhow::bail!("invalid Neko flag comparison {n}"),
                }
            }
            7 => {
                let index = self.resolve(0, a[0])?;
                ensure!((0..=1).contains(&a[1]), "invalid Neko view flag");
                *flags.banks[0].entry(index).or_default() |= 1 << a[1];
                return Ok(());
            }
            8 => {
                flags.scenario_status = Some(self.resolve(1, a[0])?);
                return Ok(());
            }
            21 => {
                let index = self.resolve(0, a[0])?;
                match flags.banks[0].get(&index).copied().unwrap_or_default() & 3 {
                    1 => true,
                    2 => false,
                    _ => selected == a[1],
                }
            }
            _ => unreachable!(),
        };
        s.pc = if branch { node.alternate } else { node.next };
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn run(s: &mut State, op: u32, args: &[i32]) -> Result<Output> {
        let mut record = crate::tests::node(1, 10, op, b"");
        record[148..152].copy_from_slice(&11u32.to_le_bytes());
        for (a, bytes) in args.iter().zip(record[16..144].chunks_exact_mut(4)) {
            bytes.copy_from_slice(&a.to_le_bytes());
        }
        let mut script = Script::new([NEKO_HEADER, &1u32.to_le_bytes(), &record].concat())?;
        script.macros = Macros::parse(
            b"// test\r\n#p Global\r\nZ 14\nA\t1000 // first\n##\n#p Senario\nB 4001\nA 4000\n##\n",
        )?;
        s.pc = 1;
        s.neko.flow = true;
        script.step(s)
    }
    fn execute(s: &mut State, op: u32, args: &[i32]) -> Result<u32> {
        run(s, op, args)?;
        Ok(s.pc)
    }

    #[test]
    fn ordinal_destination_raw_source_signed_comparisons_and_save() {
        let mut s = State::default();
        // Id 117 on the 2017 prologue flow.
        assert_eq!(execute(&mut s, 6, &[0, 0, 0, 0, 2, 1]).unwrap(), 10);
        assert_eq!(s.neko.flags.banks[0][&1000], 1);
        execute(&mut s, 6, &[1, -1, 1, 0, 0, 1000]).unwrap();
        execute(&mut s, 6, &[1, -1, 1, 4, 2, 4]).unwrap();
        execute(&mut s, 6, &[0, 1, 0, 3, 1, 4001]).unwrap();
        execute(&mut s, 8, &[1]).unwrap();
        s.neko = serde_json::from_slice(&serde_json::to_vec(&s.neko).unwrap()).unwrap();
        assert_eq!(s.neko.flags.scenario_status, Some(4001));
        assert_eq!(s.neko.flags.banks[0][&14], -3);
        for (rhs, truth) in [
            (-3, [true, false, true, true, false, false]),
            (0, [false, true, true, false, true, false]),
            (-4, [false, true, false, true, false, true]),
        ] {
            for (cmp, value) in truth.into_iter().enumerate() {
                assert_eq!(
                    execute(&mut s, 5, &[0, 1, 0, cmp as i32, 2, rhs]).unwrap(),
                    if value { 11 } else { 10 }
                );
            }
        }
        assert_eq!(execute(&mut s, 5, &[1, 0, 1, 0, 0, 14]).unwrap(), 11);
        execute(&mut s, 6, &[0, 1, 0, 0, 2, i32::MAX]).unwrap();
        for (op, expected) in [(1, i32::MIN), (2, i32::MAX)] {
            execute(&mut s, 6, &[0, 1, 0, op, 2, 55]).unwrap();
            assert_eq!(s.neko.flags.banks[0][&14], expected);
        }
        for args in [
            [0, 2, 0, 0, 2, 1],
            [1, 0, -1, 1, 2, 1],
            [1, 0, 1, 0, 1, 10_000],
            [2, 1, 1, 0, 1, 0],
        ] {
            assert!(execute(&mut s, 6, &args).is_err());
        }
        assert_eq!(s.neko.flags.banks[1][&4001], -3);
    }
    #[test]
    fn result_edges_honor_both_history_bits_and_current_selection() {
        let mut s = State::default();
        s.scene.selected = 1;
        assert_eq!(execute(&mut s, 4, &[0]).unwrap(), 10);
        assert_eq!(execute(&mut s, 4, &[1]).unwrap(), 11);
        for (flags, expected) in [(0, [10, 11]), (1, [11, 11]), (2, [10, 10]), (3, [10, 11])] {
            execute(&mut s, 6, &[0, 0, 0, 0, 2, 32]).unwrap();
            for bit in 0..2 {
                if flags & (1 << bit) != 0 {
                    execute(&mut s, 7, &[0, bit]).unwrap();
                }
            }
            assert_eq!(s.neko.flags.banks[0][&1000], 32 | flags);
            assert_eq!(
                [0, 1].map(|i| execute(&mut s, 21, &[0, i]).unwrap()),
                expected
            );
        }
    }

    const CANVAS: [u32; 2] = [1280, 720];

    fn frame(s: &mut State, x: i32, y: i32, keys: u64) -> Result<bool> {
        let f = InputFrame {
            pointer_x: x,
            pointer_y: y,
            ..Default::default()
        };
        s.neko.advance(&mut s.scene, 16);
        s.neko.flow_input(&mut s.scene, &f, keys)
    }

    fn layers(s: &State) -> Layers {
        let mut out = s.scene.layers(CANVAS);
        s.neko.draw_flow(&mut out, CANVAS);
        out
    }

    #[test]
    fn atlas_hover_click_outside_save_during_commit_and_branch() -> Result<()> {
        let mut s = State::default();
        assert!(matches!(run(&mut s,3,&[1,2,0,0,1,0])?, Output::NekoChoice(name) if name=="N"));
        assert!(s.scene.choosing && s.scene.blocked());
        assert!(!s.neko.valid_flow(&s.scene, CANVAS));
        assert!(
            s.neko
                .bind_choice("obj/q.bmp".into(), [1437, 600], CANVAS)
                .is_err()
        );
        s.neko
            .bind_choice("obj/q.bmp".into(), [1436, 600], CANVAS)?;
        assert!(s.neko.valid_flow(&s.scene, CANVAS));
        assert!(!s.neko.valid_flow(&s.scene, [640, 360]));
        let out = layers(&s);
        assert!(!out.contains_key(&1600));
        assert_eq!(out[&91000]["rect"], json!([281, 160, 718, 120]));
        assert_eq!(out[&91001]["rect"], json!([281, 312, 718, 120]));
        assert_eq!(out[&91001]["paint"]["asset"], "obj/q.bmp");
        assert_eq!(out[&91001]["uv"], json!([0.5, 0., 1., 0.2_f32]));
        for (x, y) in [(281, 280), (999, 312), (281, 432), (280, 160)] {
            assert!(!frame(&mut s, x, y, buttons::MOUSE_LEFT)?);
        }
        assert!(!frame(&mut s, 281, 312, 0)?);
        assert_eq!(layers(&s)[&91001]["uv"], json!([0.5, 0.2_f32, 1., 0.4_f32]));
        for _ in 0..8 {
            assert!(!frame(&mut s, 281, 312, 0)?);
        }
        let out = layers(&s);
        assert!(out[&91001]["rect"][2].as_i64().unwrap() > 718);
        assert!(out[&91000]["rect"][2].as_i64().unwrap() < 718);
        assert!(!frame(&mut s, 998, 431, buttons::MOUSE_LEFT)?);
        assert_eq!(layers(&s)[&91001]["uv"], json!([0.5, 0.4_f32, 1., 0.6_f32]));
        s = serde_json::from_slice(&serde_json::to_vec(&s)?)?;
        assert!(s.neko.valid_flow(&s.scene, CANVAS));
        for _ in 0..82 {
            assert!(!frame(&mut s, 281, 160, buttons::MOUSE_LEFT)?);
        }
        assert!(frame(&mut s, 281, 160, 0)?);
        assert!(!s.scene.blocked() && !layers(&s).contains_key(&91001));
        assert_eq!((s.pc, s.scene.selected), (10, 1));
        assert_eq!(execute(&mut s, 4, &[1])?, 11);
        assert_eq!(execute(&mut s, 4, &[0])?, 10);
        Ok(())
    }

    #[test]
    fn play_view_history_selects_the_result_even_when_click_disagrees() -> Result<()> {
        for (bits, expected) in [(0, 10), (1, 11), (2, 10), (3, 10)] {
            let mut s = State::default();
            run(&mut s, 6, &[0, 0, 0, 0, 2, bits])?;
            assert!(matches!(run(&mut s, 20, &[0])?, Output::NekoChoice(_)));
            s.neko
                .bind_choice("obj/view.bmp".into(), [1436, 600], CANVAS)?;
            assert!(!frame(&mut s, 0, 0, buttons::DOWN)?);
            assert_eq!(s.scene.selected, 1);
            assert!(!frame(&mut s, 0, 0, buttons::ENTER)?);
            for _ in 0..83 {
                frame(&mut s, 0, 0, 0)?;
            }
            assert_eq!(execute(&mut s, 21, &[0, 0])?, expected);
        }
        let mut s = State::default();
        assert!(run(&mut s, 20, &[2]).is_err());
        assert!(run(&mut s, 3, &[4, 2]).is_err());
        assert!(!s.scene.choosing);
        Ok(())
    }

    #[test]
    fn no_advance_call_device_absent_and_missing_device_scene() -> Result<()> {
        let mut s = State::default();
        assert!(matches!(run(&mut s, 30, &[])?, Output::Frame));
        assert_eq!(s.pc, 1);
        assert!(s.neko.stack.is_empty());
        assert_eq!(execute(&mut s, 41, &[])?, 10);
        assert!(matches!(run(&mut s, 40, &[-3, 700])?, Output::Frame));
        assert_eq!(s.pc, 10);
        for _ in 0..15 {
            assert!(!frame(&mut s, 0, 0, buttons::ENTER)?);
        }
        assert_eq!(layers(&s)[&91010]["paint"]["color"], json!([0, 0, 0, 127]));
        s.neko = serde_json::from_slice(&serde_json::to_vec(&s.neko)?)?;
        assert!(s.neko.valid_flow(&s.scene, CANVAS));
        assert!(
            matches!(&s.neko.flags.modal,Some(Modal::ExternalScene{definition,mode:-3,frames:15}) if definition=="N")
        );
        for _ in 15..29 {
            assert!(!frame(&mut s, 0, 0, 0)?);
        }
        let error = frame(&mut s, 0, 0, 0).unwrap_err().to_string();
        assert!(error.contains("scene 4") && error.contains("mode -3"));
        assert_eq!(layers(&s)[&91010]["paint"]["color"], json!([0, 0, 0, 255]));
        assert_eq!(s.pc, 10);
        assert!(!s.halted);
        assert!(s.neko.channels.is_empty());
        Ok(())
    }

    #[test]
    fn title_and_view_exits_block_successor_and_expose_unavailable_targets() -> Result<()> {
        for (op, target) in [(2, "title scene"), (22, "play_view")] {
            let mut s = State::default();
            s.neko.play_view = op == 22;
            let out = run(&mut s, op, &[0, 5000])?;
            assert!(matches!(
                (op, out),
                (2, Output::NekoReturn(false)) | (22, Output::Frame)
            ));
            for _ in 0..15 {
                assert!(!frame(&mut s, 0, 0, buttons::ENTER)?);
            }
            assert_eq!(layers(&s)[&91010]["paint"]["color"], json!([0, 0, 0, 127]));
            assert!(!s.neko.play_view);
            for _ in 0..14 {
                assert!(!frame(&mut s, 0, 0, 0)?);
            }
            assert!(
                frame(&mut s, 0, 0, 0)
                    .unwrap_err()
                    .to_string()
                    .contains(target)
            );
            assert!(!s.halted);
        }
        Ok(())
    }

    fn returning(cleared: bool) -> Result<State> {
        returning_with_history(cleared, 0, false)
    }

    fn returning_with_history(cleared: bool, slot: i32, present: bool) -> Result<State> {
        let mut s = State::default();
        s.neko.canvas = CANVAS;
        s.neko.flags.banks[0].insert(1000, i32::from(cleared));
        s.neko.flags.banks[0].insert(1, slot);
        s.neko.flags.banks[1].insert(1200, 55);
        s.neko.stack.push((None, 14));
        assert!(matches!(
            run(&mut s, 2, &[0, 1])?,
            Output::NekoReturn(false)
        ));
        s.neko.bind_return(
            ContextState::return_assets(false)?,
            vec![
                [1280, 1381],
                [800, 300],
                [1280, 296],
                [1620, 250],
                [160, 200],
                [128, 175],
                [1280, 200],
                [1280, 200],
                [500, 60],
                [400, 230],
                [500, 480],
                [400, 230],
                [324, 120],
                [1280, 500],
                [1280, 50],
            ],
            present,
        )?;
        Ok(s)
    }

    #[test]
    fn title_2017_assets_enter_hover_start_and_clear_scenario_only() -> Result<()> {
        let mut s = returning(false)?;
        for _ in 0..29 {
            assert!(!frame(&mut s, 360, 459, buttons::MOUSE_LEFT)?);
        }
        assert!(s.neko.take_title_start().is_none());
        assert!(!frame(&mut s, 360, 459, 0)?);
        let l = layers(&s);
        assert_eq!(l[&91100]["rect"], json!([0, -661, 1280, 1381]));
        assert_eq!(l[&91101]["paint"]["asset"], "obj/d001_000.bmp");
        assert_eq!(l[&91110]["rect"], json!([347, 444, 180, 50]));
        assert_eq!(l[&91110]["uv"][1], json!(0.2f32));
        assert_eq!(l[&91112]["uv"][1], json!(0.8f32));
        assert!(!frame(&mut s, 360, 459, buttons::MOUSE_LEFT)?);
        assert_eq!(layers(&s)[&91110]["uv"][1], json!(0.4f32));
        for _ in 0..59 {
            assert!(!frame(&mut s, 0, 0, buttons::ENTER)?);
        }
        assert!(s.neko.take_title_start().is_none());
        assert!(!frame(&mut s, 0, 0, 0)?);
        assert_eq!(s.neko.take_title_start(), Some(false));
        assert!(s.neko.take_title_start().is_none());
        assert!(s.neko.flags.banks[1].is_empty() && s.neko.stack.is_empty());
        assert_eq!(s.neko.flags.banks[0][&1000], 0);
        Ok(())
    }

    #[test]
    fn title_2017_prologue_panel_is_modal_and_can_select_main_flow() -> Result<()> {
        let mut s = returning(true)?;
        for _ in 0..30 {
            frame(&mut s, 0, 0, 0)?;
        }
        frame(&mut s, 360, 459, buttons::MOUSE_LEFT)?;
        assert_eq!(layers(&s)[&91133]["rect"], json!([432, 201, 200, 46]));
        frame(&mut s, 360, 459, buttons::MOUSE_LEFT)?;
        assert!(layers(&s).contains_key(&91133));
        frame(&mut s, 0, 0, buttons::ESCAPE)?;
        assert!(!layers(&s).contains_key(&91133));
        frame(&mut s, 360, 459, buttons::MOUSE_LEFT)?;
        frame(&mut s, 720, 220, buttons::MOUSE_LEFT)?;
        assert_eq!(s.neko.flags.banks[0][&30], 1000);
        let mut restored: ContextState = serde_json::from_slice(&serde_json::to_vec(&s.neko)?)?;
        assert!(restored.valid_flow(&s.scene, CANVAS));
        for _ in 0..60 {
            restored.advance_flow(&mut s.scene, 16);
        }
        assert_eq!(restored.take_title_start(), Some(true));
        assert!(!restored.flags.banks[0].contains_key(&30));
        assert_eq!(restored.flags.banks[0][&1000], 1);
        let ini =
            b"FirstFlow flow\\foo.txt\nMainFlow1 flow\\bar.txt\nTitleBGM bgm\\sound.ogg".to_vec();
        assert_eq!(
            ContextState::title_config(&ini, true)?,
            ("flow/bar.txt".into(), Some("bgm/sound.ogg".into()))
        );
        assert!(ContextState::title_config(b"FirstFlow ../bad", false).is_err());
        Ok(())
    }

    #[test]
    fn title_2017_help_strips_fade_reverse_and_obey_config() -> Result<()> {
        let mut s = returning(false)?;
        for _ in 0..30 {
            frame(&mut s, 0, 0, 0)?;
        }
        for _ in 0..15 {
            frame(&mut s, 565, 573, 0)?;
        }
        let l = layers(&s);
        assert_eq!(l[&91147]["rect"], json!([0, 666, 1280, 50]));
        assert_eq!(l[&91147]["uv"], json!([0., 0.7f32, 1., 0.8f32]));
        assert_eq!(l[&91147]["paint"]["tint"][3], 255);
        frame(&mut s, 1130, 10, 0)?;
        let l = layers(&s);
        assert_eq!(l[&91147]["paint"]["tint"][3], 237);
        assert_eq!(l[&91150]["paint"]["asset"], "obj/d008_001.bmp");
        assert_eq!(l[&91150]["paint"]["tint"][3], 16);
        frame(&mut s, 565, 573, 0)?;
        let l = layers(&s);
        assert_eq!(l[&91147]["paint"]["tint"][3], 255);
        assert!(!l.contains_key(&91150));

        let mut s = title_config_page()?;
        frame(&mut s, 100, 418, buttons::MOUSE_LEFT)?;
        frame(&mut s, 0, 0, buttons::ESCAPE)?;
        for _ in 0..30 {
            frame(&mut s, 0, 0, 0)?;
        }
        for _ in 0..15 {
            frame(&mut s, 565, 573, 0)?;
        }
        let l = layers(&s);
        assert!(!l.contains_key(&91147));
        assert_eq!(l[&91117]["uv"][1], json!(0.2f32));
        Ok(())
    }

    fn bind_config_page(s: &mut State) -> Result<()> {
        let paths = s
            .neko
            .title_page_assets()
            .context("missing Neko config request")?;
        assert_eq!(paths[5], "obj/j003_000.bmp");
        assert_eq!(paths[9], "obj/j005_006.bmp");
        let sizes = vec![
            [1280, 720],
            [1280, 720],
            [1280, 720],
            [1280, 627],
            [1280, 45],
            [900, 531],
            [1280, 92],
            [630, 300],
            [465, 90],
            [1552, 105],
        ];
        let mut invalid = sizes.clone();
        invalid[9][0] += 1;
        assert!(
            s.neko
                .bind_title_page(paths.clone(), invalid, [0; 11])
                .is_err()
        );
        assert_eq!(s.neko.title_page_assets().as_ref(), Some(&paths));
        s.neko.bind_title_page(paths, sizes, [0; 11])?;
        assert!(s.neko.title_page_assets().is_none());
        Ok(())
    }

    fn title_config_page() -> Result<State> {
        let mut s = returning(false)?;
        for _ in 0..30 {
            frame(&mut s, 0, 0, 0)?;
        }
        assert!(s.neko.title_page_assets().is_none());
        frame(&mut s, 565, 573, buttons::MOUSE_LEFT)?;
        bind_config_page(&mut s)?;
        for _ in 0..29 {
            frame(&mut s, 360, 459, buttons::MOUSE_LEFT)?;
        }
        assert!(!layers(&s).contains_key(&91213));
        frame(&mut s, 100, 398, 0)?;
        let page = layers(&s);
        assert!(!page.contains_key(&91100));
        assert_eq!(page[&91213]["rect"], json!([87, 390, 194, 21]));
        assert_eq!(page[&91213]["uv"], json!([0.625, 0.6f32, 0.75, 0.8f32]));
        Ok(s)
    }

    #[test]
    fn title_2017_config_help_and_reset_have_visible_effects() -> Result<()> {
        let mut s = title_config_page()?;
        frame(&mut s, 1020, 239, 0)?;
        let page = layers(&s);
        assert_eq!(page[&91222]["rect"], json!([790, 683, 465, 30]));
        assert_eq!(page[&91222]["uv"], json!([0., 2. / 3f32, 1., 1.]));
        frame(&mut s, 100, 418, buttons::MOUSE_LEFT)?;
        frame(&mut s, 100, 398, buttons::MOUSE_LEFT)?;
        frame(&mut s, 1020, 239, 0)?;
        let page = layers(&s);
        assert!(!page.contains_key(&91222));
        assert_eq!(page[&91213]["uv"][1], 0.);
        assert_eq!(page[&91214]["uv"][1], 0.);
        assert!(s.neko.flags.no_exit_confirmation && s.neko.flags.no_help);
        frame(&mut s, 1015, 70, buttons::MOUSE_LEFT)?;
        assert!(!s.neko.flags.no_exit_confirmation && !s.neko.flags.no_help);
        let page = layers(&s);
        assert_eq!(page[&91213]["uv"][1], json!(0.4f32));
        assert_eq!(page[&91214]["uv"][1], json!(0.4f32));
        assert_eq!(page[&91220]["uv"][1], 0.);
        frame(&mut s, 0, 0, buttons::MOUSE_RIGHT)?;
        for _ in 0..30 {
            frame(&mut s, 0, 0, 0)?;
        }
        frame(&mut s, 766, 572, buttons::MOUSE_LEFT)?;
        assert!(layers(&s).contains_key(&91135));
        Ok(())
    }

    #[test]
    fn title_2017_config_undo_restores_entry_even_after_reset_and_snapshot() -> Result<()> {
        let mut s = title_config_page()?;
        frame(&mut s, 100, 418, buttons::MOUSE_LEFT)?;
        frame(&mut s, 100, 398, buttons::MOUSE_LEFT)?;
        assert!(s.neko.flags.no_exit_confirmation && s.neko.flags.no_help);
        // Back commits these preferences. The next entry must capture them,
        // not treat the original defaults as the undo target.
        frame(&mut s, 1020, 239, buttons::MOUSE_LEFT)?;
        for _ in 0..30 {
            frame(&mut s, 0, 0, 0)?;
        }
        frame(&mut s, 565, 573, buttons::MOUSE_LEFT)?;
        bind_config_page(&mut s)?;
        for _ in 0..30 {
            frame(&mut s, 0, 0, 0)?;
        }
        frame(&mut s, 1015, 70, buttons::MOUSE_LEFT)?;
        assert!(!s.neko.flags.no_help && !s.neko.flags.no_exit_confirmation);
        s.neko = serde_json::from_slice(&serde_json::to_vec(&s.neko)?)?;
        s.neko.canvas = CANVAS;
        assert!(s.neko.valid_flow(&s.scene, CANVAS));
        for _ in 0..2 {
            frame(&mut s, 1020, 158, buttons::MOUSE_LEFT)?;
            assert!(s.neko.flags.no_help && s.neko.flags.no_exit_confirmation);
            let page = layers(&s);
            assert_eq!(page[&91213]["uv"][1], 0.);
            assert_eq!(page[&91214]["uv"][1], 0.);
            assert!(!page.contains_key(&91100));
            frame(&mut s, 100, 398, buttons::MOUSE_LEFT)?;
            assert!(!s.neko.flags.no_exit_confirmation);
        }
        Ok(())
    }

    #[test]
    fn title_2017_config_round_trip_blocks_start_and_changes_exit() -> Result<()> {
        let mut s = title_config_page()?;
        frame(&mut s, 100, 398, buttons::MOUSE_LEFT)?;
        assert_eq!(layers(&s)[&91213]["uv"][1], json!(0.2f32));
        frame(&mut s, 1020, 239, buttons::MOUSE_LEFT)?;
        s.neko = serde_json::from_slice(&serde_json::to_vec(&s.neko)?)?;
        // Player rebinds its canvas before input. It is deliberately absent
        // from serialized snapshots, like the other host-owned state.
        s.neko.canvas = CANVAS;
        assert!(s.neko.valid_flow(&s.scene, CANVAS));
        for _ in 0..29 {
            frame(&mut s, 360, 459, buttons::MOUSE_LEFT)?;
        }
        assert!(layers(&s).contains_key(&91213));
        frame(&mut s, 0, 0, 0)?;
        assert!(layers(&s).contains_key(&91100));
        assert!(s.neko.take_title_start().is_none());
        frame(&mut s, 766, 572, 0)?;
        assert_eq!(layers(&s)[&91118]["uv"][1], json!(0.2f32));
        frame(&mut s, 766, 572, buttons::MOUSE_LEFT)?;
        assert!(!layers(&s).contains_key(&91135));
        for _ in 0..60 {
            frame(&mut s, 0, 0, 0)?;
        }
        assert!(s.neko.title_exited());
        Ok(())
    }

    #[test]
    fn title_2017_load_pages_disabled_slots_and_return() -> Result<()> {
        let mut s = returning(false)?;
        s.neko.flags.banks[0].insert(0, 9);
        for _ in 0..30 {
            frame(&mut s, 0, 0, 0)?;
        }
        frame(&mut s, 560, 459, buttons::MOUSE_LEFT)?;
        let assets = s.neko.title_page_assets().unwrap();
        let sizes = vec![
            [1280, 720],
            [1280, 720],
            [1280, 720],
            [215, 196],
            [550, 440],
            [4176, 560],
            [34, 18],
            [180, 23],
            [12, 15],
            [9, 15],
            [7, 15],
            [163, 720],
            [1602, 240],
        ];
        let mut bad = sizes.clone();
        bad[4][0] += 1;
        assert!(
            s.neko
                .bind_title_page(assets.clone(), bad, [0; 11])
                .is_err()
        );
        let occupied = ContextState::data_slots(|name| {
            Ok(name == "save/save010.sav" || name == "save/save080.sav")
        })?;
        assert_eq!(occupied, [0, 2, 0, 0, 0, 0, 0, 0, 0, 128, 0]);
        assert!(
            s.neko
                .bind_title_page(assets.clone(), sizes.clone(), occupied)
                .unwrap_err()
                .to_string()
                .contains("010")
        );
        let mut other = occupied;
        other[1] = 0;
        s.neko.bind_title_page(assets, sizes, other)?;
        for _ in 0..50 {
            frame(&mut s, 0, 0, 0)?;
        }
        frame(&mut s, 75, 150, buttons::MOUSE_LEFT)?;
        let view = layers(&s);
        assert_eq!(view[&91303]["uv"][1], json!(0.4f32));
        assert_eq!(view[&91315]["rect"], json!([30, 101, 522, 112]));
        assert_eq!(view[&91315]["uv"], json!([0., 0.8f32, 0.125, 1.]));
        assert_eq!(view[&91403]["rect"], json!([566, 101, 522, 112]));
        assert_eq!(view[&91336]["uv"][0], json!(0.9f32));
        assert!(
            frame(&mut s, 930, 645, buttons::MOUSE_LEFT)
                .unwrap_err()
                .to_string()
                .contains("080")
        );
        frame(&mut s, 998, 646, buttons::MOUSE_LEFT)?;
        for _ in 0..10 {
            frame(&mut s, 0, 0, 0)?;
        }
        let view = layers(&s);
        assert_eq!(view[&91315]["rect"][0], -2);
        assert_eq!(view[&91315]["paint"]["tint"][3], 127);
        s.neko = serde_json::from_slice(&serde_json::to_vec(&s.neko)?)?;
        s.neko.canvas = CANVAS;
        assert!(s.neko.valid_flow(&s.scene, CANVAS));
        for _ in 0..10 {
            frame(&mut s, 0, 0, 0)?;
        }
        let view = layers(&s);
        assert_eq!(view[&91312]["uv"][1], json!(0.4f32));
        assert_eq!(view[&91336]["uv"][0], json!(0.1f32));
        frame(&mut s, 1140, 632, buttons::MOUSE_LEFT)?;
        for _ in 0..30 {
            frame(&mut s, 0, 0, 0)?;
        }
        assert!(layers(&s).contains_key(&91110));
        assert_eq!(s.neko.flags.banks[1][&1200], 55);
        assert!(s.neko.take_title_start().is_none() && s.neko.title_page_assets().is_none());
        Ok(())
    }

    #[test]
    fn title_2017_data_slot_bank_bounds_and_errors() -> Result<()> {
        let mut calls = 0;
        let bank = ContextState::data_slots(|name| {
            calls += 1;
            Ok(name == "save/save001.sav" || name == "save/save088.sav")
        })?;
        assert_eq!(calls, 88);
        assert_eq!((bank[0], bank[10]), (1, 128));
        assert!(ContextState::data_slots(|_| anyhow::bail!("unreadable")).is_err());
        Ok(())
    }

    #[test]
    fn title_2017_no_history_disables_continue_and_skips_it_on_navigation() -> Result<()> {
        for (slot, present) in [(0, false), (0, true), (4, false)] {
            let mut s = returning_with_history(false, slot, present)?;
            assert_eq!(s.neko.flags.banks[0][&1], 0);
            for _ in 0..30 {
                frame(&mut s, 0, 0, 0)?;
            }
            frame(&mut s, 766, 459, buttons::MOUSE_LEFT)?;
            let view = layers(&s);
            assert_eq!(view[&91112]["uv"][1], json!(0.8f32));
            assert!(!view.contains_key(&91142) && !view.contains_key(&91131));
            assert_eq!(s.neko.flags.banks[1][&1200], 55);
            assert!(s.neko.resume_slot().is_none() && s.neko.take_title_start().is_none());
            frame(&mut s, 560, 459, 0)?;
            frame(&mut s, 560, 459, buttons::RIGHT)?;
            assert_eq!(layers(&s)[&91113]["uv"][1], json!(0.2f32));
            frame(&mut s, 560, 459, buttons::LEFT)?;
            assert_eq!(layers(&s)[&91111]["uv"][1], json!(0.2f32));
        }
        Ok(())
    }

    #[test]
    fn title_2017_continue_uses_history_files_only() -> Result<()> {
        let mut paths = Vec::new();
        assert!(!ContextState::has_history_slot(|path| {
            assert_eq!(path.mount(), Mount::Save);
            paths.push(path.relative().to_string());
            false
        })?);
        assert_eq!(paths.len(), 8);
        assert_eq!(paths[0], "save/save081.sav");
        assert_eq!(paths[7], "save/save088.sav");
        let mut visits = 0;
        assert!(ContextState::has_history_slot(|path| {
            visits += 1;
            path.relative() == "save/save083.sav"
        })?);
        assert_eq!(visits, 3);
        Ok(())
    }

    #[test]
    fn title_2017_continue_confirms_separately_and_never_quits_or_restarts() -> Result<()> {
        let mut s = returning_with_history(false, 3, true)?;
        for _ in 0..30 {
            frame(&mut s, 0, 0, 0)?;
        }
        frame(&mut s, 766, 459, buttons::MOUSE_LEFT)?;
        for _ in 0..30 {
            frame(&mut s, 0, 0, 0)?;
        }
        let pane = layers(&s);
        assert_eq!(pane[&91131]["uv"], json!([0., 0.625, 1., 0.75]));
        s.neko = serde_json::from_slice(&serde_json::to_vec(&s.neko)?)?;
        s.neko.canvas = CANVAS;
        assert!(s.neko.valid_flow(&s.scene, CANVAS));
        frame(&mut s, 490, 414, buttons::MOUSE_LEFT)?;
        assert!(s.neko.flags.no_load_confirmation && !s.neko.flags.no_exit_confirmation);
        frame(&mut s, 0, 0, buttons::ESCAPE)?;
        assert!(!layers(&s).contains_key(&91131));
        frame(&mut s, 766, 572, buttons::MOUSE_LEFT)?;
        assert_eq!(layers(&s)[&91131]["uv"][1], json!(0.875));
        for _ in 0..30 {
            frame(&mut s, 0, 0, 0)?;
        }
        frame(&mut s, 0, 0, buttons::MOUSE_RIGHT)?;
        frame(&mut s, 766, 459, buttons::MOUSE_LEFT)?;
        assert!(!layers(&s).contains_key(&91131));
        for _ in 0..59 {
            frame(&mut s, 360, 459, buttons::MOUSE_LEFT)?;
            assert!(s.neko.resume_slot().is_none());
        }
        frame(&mut s, 0, 0, 0)?;
        assert_eq!(s.neko.resume_slot(), Some(3));
        assert!(!s.neko.title_exited() && s.neko.take_title_start().is_none());
        assert_eq!(s.neko.flags.banks[1][&1200], 55);
        Ok(())
    }

    #[test]
    fn title_2017_config_load_checkbox_is_independent() -> Result<()> {
        let mut s = title_config_page()?;
        frame(&mut s, 90, 349, buttons::MOUSE_LEFT)?;
        assert!(s.neko.flags.no_load_confirmation && !s.neko.flags.no_exit_confirmation);
        assert_eq!(
            layers(&s)[&91215]["uv"],
            json!([0.375, 0.2f32, 0.5, 0.4f32])
        );
        frame(&mut s, 1020, 158, buttons::MOUSE_LEFT)?;
        assert!(!s.neko.flags.no_load_confirmation);
        assert_eq!(layers(&s)[&91215]["uv"][1], json!(0.4f32));
        Ok(())
    }

    fn title_exit_dialog() -> Result<State> {
        let mut s = returning(false)?;
        for _ in 0..30 {
            frame(&mut s, 0, 0, 0)?;
        }
        frame(&mut s, 766, 572, buttons::MOUSE_LEFT)?;
        let pane = layers(&s);
        assert_eq!(pane[&91131]["paint"]["asset"], "obj/k000_000.bmp");
        assert_eq!(pane[&91131]["uv"], json!([0., 0.875, 1., 1.]));
        assert_eq!(pane[&91135]["rect"], json!([477, 405, 324, 24]));
        for _ in 0..29 {
            assert!(!frame(&mut s, 440, 215, buttons::MOUSE_LEFT)?);
        }
        frame(&mut s, 440, 215, 0)?;
        assert_eq!(layers(&s)[&91133]["uv"][1], json!(0.2f32));
        assert_eq!(layers(&s)[&91110]["uv"][1], 0.0);
        Ok(s)
    }

    #[test]
    fn title_2017_exit_cancel_and_preference_are_isolated_from_start() -> Result<()> {
        for key in [buttons::ESCAPE, buttons::MOUSE_RIGHT, buttons::MOUSE_LEFT] {
            let mut s = title_exit_dialog()?;
            frame(&mut s, 360, 459, buttons::MOUSE_LEFT)?;
            assert!(layers(&s).contains_key(&91135));
            frame(&mut s, 712, 215, key)?;
            for _ in 0..30 {
                frame(&mut s, 0, 0, 0)?;
            }
            assert!(!layers(&s).contains_key(&91135));
            assert!(s.neko.take_title_start().is_none() && !s.neko.title_exited());
        }
        let mut s = title_exit_dialog()?;
        frame(&mut s, 500, 412, buttons::MOUSE_LEFT)?;
        assert_eq!(layers(&s)[&91135]["uv"][1], json!(0.6f32));
        frame(&mut s, 0, 0, buttons::ESCAPE)?;
        assert!(!s.neko.title_exited());
        frame(&mut s, 766, 572, buttons::MOUSE_LEFT)?;
        assert!(!layers(&s).contains_key(&91135));
        for _ in 0..60 {
            frame(&mut s, 0, 0, 0)?;
        }
        assert!(s.neko.title_exited());
        Ok(())
    }

    #[test]
    fn title_2017_exit_yes_waits_for_confirmation_then_scene_27_fade() -> Result<()> {
        let mut s = title_exit_dialog()?;
        frame(&mut s, 440, 215, buttons::MOUSE_LEFT)?;
        assert_eq!(layers(&s)[&91133]["uv"][1], json!(0.4f32));
        for _ in 0..60 {
            frame(&mut s, 0, 0, 0)?;
        }
        assert_eq!(layers(&s)[&91010]["paint"]["color"], json!([0, 0, 0, 127]));
        let mut restored: ContextState = serde_json::from_slice(&serde_json::to_vec(&s.neko)?)?;
        assert!(restored.valid_flow(&s.scene, CANVAS));
        for _ in 0..29 {
            restored.advance_flow(&mut s.scene, 16);
        }
        assert!(!restored.title_exited());
        restored.advance_flow(&mut s.scene, 16);
        assert!(restored.title_exited());
        assert!(restored.take_title_start().is_none());
        Ok(())
    }

    fn start_roll() -> Result<State> {
        let mut s = State::default();
        assert!(matches!(run(&mut s, 2, &[1, 500])?, Output::NekoCredits));
        let files = (0..20).map(|i| format!("obj/{i}.bmp")).collect();
        s.neko.bind_credits(files, [[449, 174], [576, 4140]])?;
        Ok(s)
    }

    #[test]
    fn staff_roll_layers_timers_manual_exit_and_save() -> Result<()> {
        let mut s = start_roll()?;
        assert!(s.neko.valid_flow(&s.scene, CANVAS));
        for _ in 0..15 {
            assert!(!frame(&mut s, 0, 0, buttons::MOUSE_LEFT)?);
        }
        assert_eq!(layers(&s)[&91010]["paint"]["color"], json!([0, 0, 0, 127]));
        for _ in 15..180 {
            assert!(!frame(&mut s, 0, 0, 0)?);
        }
        assert_eq!(layers(&s)[&91013]["rect"], json!([681, 273, 449, 174]));
        assert_eq!(layers(&s)[&91013]["paint"]["tint"][3], 127);
        for _ in 180..450 {
            assert!(!frame(&mut s, 0, 0, 0)?);
        }
        assert_eq!(layers(&s)[&91014]["rect"], json!([452, 660, 576, 4140]));
        assert_eq!(layers(&s)[&91011]["paint"]["asset"], "obj/4.bmp");
        for _ in 0..630 {
            assert!(!frame(&mut s, 0, 0, 0)?);
        }
        assert_eq!(layers(&s)[&91011]["paint"]["tint"][3], 128);
        assert!(layers(&s)[&91014]["rect"][1].as_i64().unwrap() < 480);
        for _ in 630..720 {
            assert!(!frame(&mut s, 0, 0, 0)?);
        }
        assert_eq!(layers(&s)[&91011]["paint"]["asset"], "obj/5.bmp");
        assert!(!frame(&mut s, 0, 0, buttons::MOUSE_RIGHT)?);
        for _ in 0..60 {
            assert!(!frame(&mut s, 0, 0, 0)?);
        }
        s = serde_json::from_slice(&serde_json::to_vec(&s)?)?;
        assert_eq!(layers(&s)[&91015]["paint"]["tint"][3], 127);
        for _ in 60..119 {
            assert!(!frame(&mut s, 0, 0, 0)?);
        }
        assert!(frame(&mut s, 0, 0, 0)?);
        assert_eq!(s.pc, 10);
        assert!(layers(&s).is_empty());
        Ok(())
    }

    #[test]
    fn staff_roll_ends_after_both_credits_and_final_slide() -> Result<()> {
        let mut s = start_roll()?;
        for _ in 0..11700 {
            assert!(!frame(&mut s, 0, 0, 0)?);
        }
        assert_eq!(layers(&s)[&91011]["paint"]["asset"], "obj/19.bmp");
        for _ in 11700..12400 {
            if frame(&mut s, 0, 0, 0)? {
                assert_eq!(s.pc, 10);
                return Ok(());
            }
        }
        anyhow::bail!("staff roll failed to return to the chart")
    }
    #[test]
    #[ignore = "requires a local unmodified 2017 FLOW chart"]
    fn original_choice_nodes_continue_through_both_result_edges() -> Result<()> {
        let bytes = std::fs::read(std::env::var("NEKO_FLOW_2017")?)?;
        let chart = Script::new(bytes)?;
        let mut choices = 0;
        for (&id, node) in chart.nodes.iter().filter(|(_, n)| n.op == 3) {
            let result = &chart.nodes[&node.next];
            assert_eq!(result.op, 4);
            for (y, index) in [(180, 0), (330, 1)] {
                let mut s = State {
                    pc: id,
                    ..Default::default()
                };
                s.neko.flow = true;
                let Output::NekoChoice(name) = chart.step(&mut s)? else {
                    anyhow::bail!("expected selection at {id}");
                };
                assert!(name.ends_with(".bmp"));
                s.neko.bind_choice(name, [1436, 600], CANVAS)?;
                assert!(!frame(&mut s, 450, y, buttons::MOUSE_LEFT)?);
                for _ in 0..83 {
                    frame(&mut s, 450, y, 0)?;
                }
                assert!(!s.scene.choosing);
                chart.step(&mut s)?;
                assert_eq!(
                    s.pc,
                    if result.args[0] == index {
                        result.alternate
                    } else {
                        result.next
                    }
                );
                assert!(chart.nodes.contains_key(&s.pc));
            }
            choices += 1;
        }
        assert_eq!(choices, 11);
        Ok(())
    }
}
