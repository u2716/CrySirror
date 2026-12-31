// SPDX-License-Identifier: MPL-2.0
//! 2017 scene 116. Keep the scenario's last logical request, independent
//! of peripheral availability. This adapter has no hardware transport.
use super::*;

#[derive(Default, Serialize, Deserialize)]
pub(super) struct Deferred {
    // 46B7F3 clears ESI and 46B8D8 stores it in settings +35C.
    // Config imports outside the VM snapshot are not implemented.
    selector: i32,
    // Scenario +3410/+3414. Distinguish "never set" from an explicit
    // zero pair. 4644ED..464514 restores these words from +32E8/+32EC.
    request: Option<[i32; 2]>,
}

pub(super) fn execute(node: &Node, s: &mut State) -> Result<Output> {
    // 4E358C..4E35A2 gates the entire operation. On the accepted path
    // 4E35C8..4E35D4 stores both *unmodified* operands without checking
    // for a successful device connection or a driver result.
    let state = &mut s.neko.device;
    let [first, second, filter, ..] = node.args;
    if filter == 0 || filter == state.selector {
        state.request = Some([first, second]);
    }
    // 4E35D5 returns 2 on both paths. No frame wait or FLOW branch.
    Ok(Output::Continue)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn script(args: [i32; 4]) -> Result<Script> {
        let mut record = crate::tests::node(14, 51, 116, b"");
        for (value, dst) in args.into_iter().zip(record[16..].chunks_exact_mut(4)) {
            dst.copy_from_slice(&value.to_le_bytes());
        }
        record[148..152].copy_from_slice(&99u32.to_le_bytes());
        Script::new([NEKO_HEADER, &1u32.to_le_bytes(), &record].concat())
    }

    fn run(s: &mut State, args: [i32; 4]) -> Result<()> {
        s.pc = 14;
        assert!(matches!(script(args)?.step(s)?, Output::Continue));
        assert_eq!(s.pc, 51);
        assert!(!s.scene.waiting && !s.scene.choosing && !s.halted);
        Ok(())
    }

    #[test]
    fn disconnected_scene_still_records_the_pair_and_restores_it() -> Result<()> {
        let mut s = State::default();
        run(&mut s, [90, 80, 1, 0])?;
        assert!(s.neko.device.request.is_none());
        run(&mut s, [-11, i32::MAX, 0, 123])?;
        s.neko = serde_json::from_slice(&serde_json::to_vec(&s.neko)?)?;
        assert_eq!(s.neko.device.request, Some([-11, i32::MAX]));
        run(&mut s, [7, 8, -1, 0])?;
        assert_eq!(s.neko.device.request, Some([-11, i32::MAX]));
        run(&mut s, [0; 4])?;
        assert_eq!(s.neko.device.request, Some([0, 0]));
        Ok(())
    }

    #[test]
    fn scene_filter_uses_the_whole_word_and_cannot_intercept_flow() -> Result<()> {
        let mut s = State::default();
        s.neko.device.selector = 0x101;
        run(&mut s, [4, 6, 1, 0x101])?;
        assert!(s.neko.device.request.is_none());
        run(&mut s, [9, 12, 0x101, 0])?;
        assert_eq!(s.neko.device.request, Some([9, 12]));
        run(&mut s, [23, 24, 0, 1])?;
        assert_eq!(s.neko.device.request, Some([23, 24]));
        s.pc = 14;
        s.neko.flow = true;
        assert!(script([77, 88, 0, 0])?.step(&mut s).is_err());
        assert_eq!(s.neko.device.request, Some([23, 24]));
        Ok(())
    }
}
