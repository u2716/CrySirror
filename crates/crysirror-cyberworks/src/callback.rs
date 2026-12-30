// SPDX-License-Identifier: MPL-2.0
//! The 2018 executable's callback entry points are nullsub_3/4. Preserve
//! their real argument preparation, replacement, clock and save lifecycle
//! without loading any native libraries from the title.
use super::*;
#[derive(Default)]
pub(super) struct Callback {
    pub id: Option<i32>,
    args: [Vec<i32>; 4],
    addresses: Vec<i32>,
    now: u32,
    last: u32,
    elapsed: u32,
}
impl Callback {
    // 4573C0 / 45E500 clean the old context even when the ID repeats.
    pub fn begin(&mut self, id: i32, rows: &[[i32; 2]], vars: &Vars, now: u64) {
        *self = Self::default();
        if id == 9999 {
            return;
        }
        self.id = Some(id);
        self.now = now as u32;
        for &[kind, value] in rows {
            match kind {
                0 | 1 | 3 => self.args[kind as usize].push(value),
                2 => {
                    self.addresses.push(value);
                    self.args[2].push(vars.value(script::Arg::Address(value)));
                }
                _ => {}
            }
        }
    }
    // 46A8A0 preserves GetTickCount's 32-bit wrapping delta.
    pub fn advance(&mut self, now: u64) {
        if self.id.is_some() {
            self.now = now as u32;
            self.elapsed = self.now.wrapping_sub(self.last);
            self.last = self.now;
        }
    }
}
#[cfg(test)]
#[test]
fn argument_snapshot_restart_and_release() -> Result<()> {
    let mut c = Callback::default();
    let mut v = Vars::default();
    v.set(5, 17)?;
    let rows = [[1, 3], [0, 4], [2, 5], [3, 12], [2, 5]];
    let raw: Vec<_> = std::iter::once(5_i32)
        .chain(rows.into_iter().flatten())
        .flat_map(i32::to_le_bytes)
        .collect();
    assert_eq!(callback_args(&raw)?, rows);
    assert!(callback_args(&raw[0..raw.len() - 1]).is_err());
    c.begin(14, &rows, &v, 5);
    v.set(5, 8)?;
    assert_eq!(c.addresses, [5, 5]);
    assert_eq!(c.args, [vec![4], vec![3], vec![17, 17], vec![12]]);
    c.advance(u32::MAX as u64);
    c.advance(4);
    assert_eq!(c.elapsed, 5);
    c.begin(14, &rows, &v, 28);
    assert_eq!(c.args[2], [8, 8]);
    c.begin(9999, &rows, &v, 29);
    assert!(c.id.is_none() && c.args.iter().all(Vec::is_empty));
    Ok(())
}
