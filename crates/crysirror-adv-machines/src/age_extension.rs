// SPDX-License-Identifier: MPL-2.0
//! Additional SYS4 operations with identified native workers.
use super::*;

pub(super) fn step(script: &Script, s: &mut State, op: u32, a: [Arg; 11]) -> Result<Output> {
    match op {
        // AGE 4.60B movie_toggle_pause @ 4884c0. This addresses the
        // surface's movie, independent of foreground music (0xc1).
        0x211 => {
            let slot = script.num(s, a[0])?;
            ensure!(
                (0..1000).contains(&slot),
                "invalid AGE movie surface {slot}"
            );
            Ok(Output::ToggleMoviePause(slot as u32))
        }
        _ => unreachable!(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn toggle(s: &mut State, kind: u32, value: u32) -> Result<Output> {
        let mut bytes = b"SYS4450 ".to_vec();
        for word in [1, 0, 0, 1, 0, 0, 28, 0, 3, 0, 3, 0, 3, 0x211, kind, value] {
            bytes.extend(word.to_le_bytes());
        }
        s.pc = 0;
        Script::new(bytes)?.step(s)
    }

    #[test]
    fn pause_addresses_a_movie_surface_through_the_normal_decoder() -> Result<()> {
        let mut s = State::default();
        s.put(LOCAL, 999)?;
        s.age.refs.insert(0, (9, 0));
        assert!(matches!(
            toggle(&mut s, 12, 0)?,
            Output::ToggleMoviePause(999)
        ));
        assert_eq!(s.pc, 3);
        assert_eq!(s.ints[&LOCAL], 999);
        assert!(matches!(toggle(&mut s, 0, 0)?, Output::ToggleMoviePause(0)));
        assert!(toggle(&mut s, 0, 1000).is_err());
        assert!(toggle(&mut s, 0, u32::MAX).is_err());
        Ok(())
    }
}
