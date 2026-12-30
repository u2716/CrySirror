// SPDX-License-Identifier: MPL-2.0
use anyhow::{Context, Result, bail, ensure};
use std::{collections::BTreeMap, sync::Arc};

// Stuff v1.2, 457E10. Both directories use 9-byte records and code-relative byte offsets.
#[derive(Debug)]
pub(crate) struct Script {
    pub name: String,
    code: Vec<u8>,
    pub short: bool,
    pub local: BTreeMap<i32, usize>,
    pub exported: BTreeMap<i32, usize>,
}
fn take<'a>(p: &mut &'a [u8], n: usize) -> Result<&'a [u8]> {
    let (v, tail) = p.split_at_checked(n).context("truncated MSC")?;
    *p = tail;
    Ok(v)
}
fn int(p: &mut &[u8]) -> Result<i32> {
    Ok(i32::from_le_bytes(take(p, 4)?.try_into()?))
}
fn number(p: &mut &[u8], short: bool) -> Result<i32> {
    if short {
        Ok(i16::from_le_bytes(take(p, 2)?.try_into()?) as i32)
    } else {
        int(p)
    }
}
fn dir(p: &mut &[u8], short: bool) -> Result<BTreeMap<i32, usize>> {
    let stride = if short { 7 } else { 9 };
    let n = usize::try_from(int(p)?).context("negative MSC table length")?;
    ensure!(
        n <= 2048 * stride && n % stride == 0,
        "bad MSC label table length {n}"
    );
    let mut entries = BTreeMap::new();
    for row in take(p, n)?.chunks_exact(stride) {
        let mut r = &row[1..];
        let id = number(&mut r, short)?;
        ensure!((1..=2048).contains(&id), "bad MSC label {id}");
        entries.insert(
            id,
            usize::try_from(int(&mut r)?).context("invalid MSC label offset")?,
        );
    }
    Ok(entries)
}
/// The compact engine (4067AD in Bullet Butlers) stores whole scripts XORed
/// with a constant. The prefix of a plain script is zero.
const COMPACT_KEY: u8 = 0x88;

fn decrypt(data: &mut [u8]) {
    if data.starts_with(&[COMPACT_KEY; 2]) {
        data.iter_mut().for_each(|b| *b ^= COMPACT_KEY);
    }
}
impl Script {
    pub fn parse(name: String, data: Vec<u8>) -> Result<Arc<Self>> {
        Self::read(name, data, false)
    }
    pub fn read(name: String, mut data: Vec<u8>, short: bool) -> Result<Arc<Self>> {
        decrypt(&mut data);
        let mut p = data.get(2..).context("MSC header")?;
        let start = usize::try_from(int(&mut p)?).context("invalid MSC code offset")?;
        let local = dir(&mut p, short)?;
        let exported = dir(&mut p, short)?;
        ensure!(
            start == data.len() - p.len() && !p.is_empty(),
            "invalid MSC code start"
        );
        ensure!(
            local
                .values()
                .chain(exported.values())
                .all(|&pc| pc <= p.len()),
            "MSC label outside code"
        );
        data.drain(..start);
        Ok(Arc::new(Self {
            name,
            code: data,
            short,
            local,
            exported,
        }))
    }
    pub fn op(&self, pc: usize) -> Result<Op> {
        let mut p = self.code.get(pc..).context("MSC PC")?;
        let key = take(&mut p, 2)?;
        let (group, id) = (key[0], key[1]);
        if self.short {
            ensure!(
                matches!(
                    (group, id),
                    (0, 0..=52) | (1, 0..=23) | (2, 0..=22) | (3 | 4, _) | (5, 0..=4) | (6, 0..=9)
                ),
                "unknown compact MSC {group}.{id}"
            );
        }
        let spec = signature(group, id).with_context(|| format!("unknown MSC {group}.{id}"))?;
        let mut raw = [(0, 0); 8];
        let mut strings = vec![];
        for (idx, k) in spec.bytes().enumerate() {
            match k {
                b'v' => raw[idx] = (take(&mut p, 1)?[0], number(&mut p, self.short)?),
                b'b' => raw[idx] = (0, take(&mut p, 1)?[0] as i32),
                b's' => {
                    let n = usize::try_from(number(&mut p, self.short)?)
                        .context("negative MSC string length")?;
                    ensure!(n <= 65536, "MSC string length {n}");
                    strings.push(take(&mut p, n)?.to_vec())
                }
                _ => bail!("invalid MSC schema"),
            }
        }
        Ok(Op {
            group,
            id,
            raw,
            strings,
            next: self.code.len() - p.len(),
        })
    }
}
pub(crate) struct Op {
    pub group: u8,
    pub id: u8,
    pub raw: [(u8, i32); 8],
    pub strings: Vec<Vec<u8>>,
    pub next: usize,
}

// 4519E0 dispatch. v = type byte + LE i32, b = byte, s = length-prefixed byte string.
// IDs are decimal. Keep holes distinct from zero-argument instructions.
fn signature(group: u8, id: u8) -> Option<&'static str> {
    let table: &[&str] = match group {
        0 => &[
            "vbv", "vbvbv", "v", "v", "", "vb", "", "b", "s", "", "b", "", "", "", "", "", "v",
            "v", "", "", "", "?", "b", "v", "?", "?", "?", "?", "?", "?", "?", "?", "vvbb", "?",
            "?", "?", "?", "?", "?", "?", "?", "?", "?", "?", "?", "?", "?", "?", "", "", "", "v",
            "v", "", "b", "bvv",
        ],
        1 => &[
            "s", "bs", "v", "sss", "bs", "vv", "vv", "vv", "vvvvvvv", "sssb", "vv", "vvs", "bv",
            "vss", "bvvvv", "v", "bvvv", "v", "vvvvvvv", "vvvvv", "v", "bs", "v", "ss", "s", "sv",
            "bb", "bv", "bvv", "bvv", "ss", "sss",
        ],
        2 => &[
            "vs", "vvv", "vb", "vvvvv", "vv", "vvv", "vv", "vv", "vvvv", "vvvvvv", "vvv", "vvvv",
            "vvvvb", "vv", "vv", "vv", "vvv", "vvv", "vvvvvs", "vv", "vsvvvb", "vvvv", "vsvvvv",
            "vb",
        ],
        3 => &["vsvb", "vvb", "v", "sb"],
        4 => &["vbv", "vb", "vb", "vv", "vv"],
        5 => &["vs", "vvvvvvvv", "vvvvvvv", "vv", "vv", "b", "", "bb"],
        6 => &[
            "sbv", "v", "s", "", "vs", "vb", "v", "", "v", "v", "s", "bvv", "vvvv", "", "vv", "v",
            "vv", "v", "vv", "vv", "vvv", "v", "vv",
        ],
        _ => return None,
    };
    table.get(id as usize).copied().filter(|s| *s != "?")
}

#[cfg(test)]
mod tests {
    use super::*;
    pub(super) fn fixture(code: &[u8]) -> Vec<u8> {
        let mut bytes = vec![0, 0, 14, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
        bytes.extend(code);
        bytes
    }
    #[test]
    fn dispatch_widths_and_truncation() {
        let mut counts = [0; 7];
        for group in 0..=6 {
            for id in 0..=255 {
                let Some(spec) = signature(group, id) else {
                    continue;
                };
                counts[group as usize] += 1;
                let mut code = vec![group, id];
                for arg in spec.bytes() {
                    match arg {
                        b'v' => code.extend([1, 1, 0, 0, 0]),
                        b's' => code.extend([2, 0, 0, 0, 65, 66]),
                        b'b' => code.push(1),
                        _ => unreachable!(),
                    }
                }
                let script = Script::parse(String::new(), fixture(&code)).unwrap();
                assert_eq!(script.op(0).unwrap().next, code.len());
                code.pop();
                assert!(
                    Script::parse(String::new(), fixture(&code))
                        .unwrap()
                        .op(0)
                        .is_err()
                );
            }
        }
        assert_eq!(counts, [32, 32, 24, 4, 5, 8, 23]);
    }
    #[test]
    fn directories_are_distinct_and_code_relative() {
        let bytes = vec![
            0, 0, 32, 0, 0, 0, 9, 0, 0, 0, 0, 1, 0, 0, 0, 2, 0, 0, 0, 9, 0, 0, 0, 1, 1, 0, 0, 0, 0,
            0, 0, 0, 0, 49, 0, 6,
        ];
        let s = Script::parse(String::new(), bytes.clone()).unwrap();
        assert_eq!(s.op(s.local[&1]).unwrap().id, 6);
        assert_eq!(s.op(s.exported[&1]).unwrap().id, 49);
        for pos in [2, 6, 11, 15, 19, 24, 28] {
            let mut bad = bytes.clone();
            bad[pos + 3] = 255;
            assert!(Script::parse(String::new(), bad).is_err())
        }
    }
    #[test]
    fn invalid_bytecodes_are_errors() {
        for code in [
            &[0, 21][..],
            &[6, 23],
            &[7, 0],
            &[1, 0, 255, 255, 255, 255],
            &[0, 8, 2, 0, 0, 0, 0],
        ] {
            assert!(
                Script::parse(String::new(), fixture(code))
                    .unwrap()
                    .op(0)
                    .is_err()
            )
        }
    }

    #[test]
    fn encrypted_scripts_read_as_plain_ones() -> Result<()> {
        let plain = fixture(&[1, 0, 3, 0, b'B', b'B', 0, 0, 6]);
        let hidden: Vec<u8> = plain.iter().map(|b| b ^ 0x88).collect();
        assert_eq!(super::super::startup_profile(&hidden)?, ("ja-JP", true));
        let script = Script::read("hidden".into(), hidden, true)?;
        assert_eq!(script.code, Script::read("plain".into(), plain, true)?.code);
        Ok(())
    }

    #[test]
    fn compact_title_operands_and_limits() -> Result<()> {
        let title = fixture(&[1, 0, 3, 0, b'B', b'B', 0, 0, 6]);
        assert_eq!(super::super::startup_profile(&title)?, ("ja-JP", true));
        let mut counts = [0; 7];
        for g in 0..7 {
            for n in 0..=55 {
                let Some(sig) = signature(g, n) else { continue };
                let mut code = vec![g, n];
                for ch in sig.bytes() {
                    match ch {
                        b'v' => code.extend([0, 0xff, 0xff]),
                        b's' => code.extend([1, 0, b'x']),
                        _ => code.push(1),
                    }
                }
                let script = Script::read("compact".into(), fixture(&code), true)?;
                if let Ok(op) = script.op(0) {
                    counts[g as usize] += 1;
                    assert_eq!(op.next, code.len());
                    if sig.starts_with('v') {
                        assert_eq!(op.raw[0], (0, -1))
                    }
                    code.pop();
                    assert!(
                        Script::read("compact".into(), fixture(&code), true)?
                            .op(0)
                            .is_err()
                    );
                }
            }
        }
        assert_eq!(counts, [29, 24, 23, 4, 5, 5, 10]);
        Ok(())
    }
}
