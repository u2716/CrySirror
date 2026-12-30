// SPDX-License-Identifier: MPL-2.0
use anyhow::{Context, Result, bail, ensure};
use std::collections::BTreeMap;

pub fn word(b: &[u8], i: usize) -> Result<u16> {
    Ok(u16::from_le_bytes(
        b.get(i..i + 2).context("truncated word")?.try_into()?,
    ))
}
pub fn long(b: &[u8], i: usize) -> Result<i32> {
    Ok(i32::from_le_bytes(
        b.get(i..i + 4).context("truncated integer")?.try_into()?,
    ))
}
pub fn sjis(b: &[u8]) -> Result<String> {
    let (s, _, bad) = encoding_rs::SHIFT_JIS.decode(b);
    ensure!(!bad, "invalid CP932 string");
    Ok(s.into_owned())
}
// Adv05 40E1B0, 40DF30: debug tables store plain CP932; in the normal
// representation each non-NUL byte is stored in one's complement.
pub fn table_string(b: &[u8], debug: bool) -> Result<String> {
    let b = b.split(|x| *x == 0).next().unwrap_or_default();
    if debug {
        sjis(b)
    } else {
        sjis(&b.iter().map(|x| !x).collect::<Vec<_>>())
    }
}
pub struct Tables {
    pub names: Vec<String>,
    text: Vec<u8>,
    debug: bool,
}
impl Tables {
    pub fn parse(b: &[u8], text: Vec<u8>, debug: bool) -> Result<Self> {
        let n = long(b, 0)?;
        ensure!((0..=65536).contains(&n), "invalid name count");
        let mut p = 4;
        let mut names = Vec::new();
        for _ in 0..n {
            let size = word(b, p)? as usize;
            p += 2;
            names.push(table_string(
                b.get(p..p + size).context("truncated name")?,
                debug,
            )?);
            p += size;
        }
        Ok(Self { names, text, debug })
    }
    pub fn message(&self, offset: i32) -> Result<String> {
        let p = usize::try_from(offset)?;
        let row = self.text.get(p..).context("text offset")?;
        let len = usize::try_from(long(row, 4)?)?;
        ensure!(len <= 65536, "text record too large");
        table_string(row.get(8..8 + len).context("truncated text")?, self.debug)
    }
}

#[derive(Debug)]
pub struct Script {
    pub name: String,
    pub modern: bool,
    bytes: Vec<u8>,
    records: BTreeMap<usize, usize>,
}
impl Script {
    // 40D8F0 / 40DE40 / 40DE80: targets are bytes relative to +16.
    pub fn parse(name: String, b: Vec<u8>) -> Result<Self> {
        let modern = b.starts_with(b"[SCR-Ver5.1]");
        ensure!(modern || b.starts_with(b"[SCR-FILE]"), "unknown SCR header");
        let end = usize::try_from(long(&b, 12)?)?;
        ensure!(end > 0 && end <= b.len() - 16, "SCR body length {end}");
        let mut records = BTreeMap::new();
        let mut p = 0;
        while p < end {
            ensure!(end - p >= 4, "incomplete instruction at {p}");
            let size = word(&b, 18 + p)? as usize;
            ensure!(
                (4..=end - p).contains(&size),
                "invalid instruction length {size} at {p}"
            );
            let op = word(&b, 16 + p)?;
            if !modern {
                let Some(&expected) = LENGTH.get(op as usize) else {
                    bail!("invalid Adv05 opcode {op} at {p}")
                };
                ensure!(size >= expected as usize, "short Adv05 opcode {op} at {p}");
            }
            ensure!(records.len() < 262144, "SCR instruction limit");
            records.insert(p, p + size);
            p += size;
        }
        Ok(Self {
            name,
            modern,
            bytes: b,
            records,
        })
    }
    pub fn scene(
        &self,
        index: i32,
        positions: Option<&[u8]>,
    ) -> Result<Vec<(u8, i32, i32, i32, u8)>> {
        let mut p = 16 + usize::try_from(long(&self.bytes, 12)?)?;
        ensure!(self.bytes[p..].starts_with(b"[SAVE]"), "missing save table");
        p += 10 + 4 * usize::try_from(long(&self.bytes, p + 6)?)?;
        ensure!(
            self.bytes
                .get(p..)
                .is_some_and(|v| v.starts_with(b"[LAYER]")),
            "missing layer table"
        );
        let n = long(&self.bytes, p + 7)?;
        ensure!(index >= 0 && index < n, "layer index");
        p += 11;
        let offset = usize::try_from(long(&self.bytes, p + 4 * index as usize)?)?;
        let data = self
            .bytes
            .get(p + 4 * n as usize + offset..)
            .context("layer offset")?;
        let count = *data.first().context("missing layer record")?;
        let mut pos = 1;
        // Start.exe 4C77B0 reads (slot, signed x, signed y). Slot
        // numbers are sparse and are stored at +6 in each LAYER row.
        let mut offsets = BTreeMap::new();
        if let Some(bytes) = positions {
            let (&n, rows) = bytes.split_first().context("missing position count")?;
            ensure!(rows.len() == 5 * n as usize, "bad position length");
            for r in rows.chunks_exact(5) {
                offsets.insert(r[0], (word(r, 1)? as i16 as i32, word(r, 3)? as i16 as i32));
            }
        }
        let mut layers = Vec::new();
        for _ in 0..count {
            let len = word(data, pos)? as usize;
            ensure!(len >= 14 && len <= data.len() - pos, "bad layer length");
            let rec = &data[pos..pos + len];
            let group = long(rec, 2)?;
            let x = word(rec, 7)? as i16 as i32;
            let y = word(rec, 9)? as i16 as i32;
            let (x, y) = offsets.remove(&rec[6]).unwrap_or((x, y));
            layers.push((rec[6], group, x, y, rec[12]));
            pos += len;
        }
        ensure!(offsets.is_empty(), "unknown scene position slot");
        Ok(layers)
    }
    pub fn after_message(&self, pc: usize, index: i32) -> bool {
        self.records
            .range(..pc)
            .next_back()
            .is_some_and(|(&p, &end)| {
                let b = &self.bytes[p + 16..end + 16];
                end == pc && word(b, 0).ok() == Some(7) && long(b, 4).ok() == Some(index)
            })
    }
    pub fn fetch(&self, p: usize) -> Result<(&[u8], usize)> {
        let &q = self
            .records
            .get(&p)
            .with_context(|| format!("invalid SCR PC {p}"))?;
        Ok((&self.bytes[p + 16..q + 16], q))
    }
}
// Minimum readable record sizes including the two WORDs of the header.
// 40D8A0 indexes the 61 slots at this+3568, 0 is the error handler.
const LENGTH: [u8; 61] = [
    4, 12, 12, 12, 8, 12, 8, 12, 12, 8, 8, 20, 20, 20, 20, 20, 20, 8, 8, 4, 8, 4, 4, 4, 8, 4, 10,
    8, 10, 16, 16, 8, 18, 16, 12, 8, 8, 8, 16, 6, 6, 12, 12, 20, 12, 6, 6, 4, 8, 8, 10, 12, 8, 4,
    4, 12, 10, 8, 6, 8, 8,
];

pub struct Vars {
    pub(super) global: [i32; 400],
    pub local: [i32; 200],
    register: [i32; 16],
    pub(super) vectors: VectorState,
}
// Capacity survives a clear/pop. The VM never exposes Rust addresses.
#[derive(Default)]
pub(super) struct VectorState {
    pub returns: bool,
    pub images: bool,
    pub planes: bool,
}
impl Default for Vars {
    fn default() -> Self {
        Self {
            global: [0; 400],
            local: [0; 200],
            register: [0; 16],
            vectors: Default::default(),
        }
    }
}
impl Vars {
    // 40DE90, 40DEF0
    pub fn get(&self, i: i32) -> i32 {
        match i {
            0..400 => self.global[i as usize],
            400..600 => self.local[i as usize - 400],
            _ => 0,
        }
    }
    pub fn set(&mut self, i: i32, x: i32) {
        match i {
            0..400 => self.global[i as usize] = x,
            400..600 => self.local[i as usize - 400] = x,
            _ => (),
        }
    }
    pub fn arg(&self, x: i32, indirect: bool) -> i32 {
        if indirect { self.get(x) } else { x }
    }
    fn address(&self, r: u8) -> Result<i32> {
        Ok(match r {
            16..=23 => self.register[r as usize - 8],
            24..=103 => {
                // 40E730 and 40E820 subtract 104 *before* signed div/rem.
                // The first operand aliases the local-call, image and plane
                // vectors (40D480). Model null as zero. An allocated vector
                // does not identify a variable in 40DE90/40DEF0's 600 slots.
                let delta = i32::from(r) - 104;
                let allocated = match 459 + delta / 8 {
                    449 => self.vectors.returns,
                    451..=453 => self.vectors.images,
                    455..=457 => self.vectors.planes,
                    _ => false,
                };
                if allocated {
                    return Ok(600);
                }
                let base = if delta / 8 == 0 { self.register[8] } else { 0 };
                let lane = match delta % 8 {
                    0 => 0,
                    n => (16 + n) as usize,
                };
                base.wrapping_add(self.register[lane])
            }
            _ => bail!("unsupported register {r}"),
        })
    }
    pub fn register_move(&mut self, dst: u8, src: u8, x: i32) -> Result<()> {
        let v = match src {
            0..=15 => self.register[src as usize],
            128 => self.get(x),
            129 => x,
            _ => self.get(self.address(src)?),
        };
        match dst {
            0..=15 => self.register[dst as usize] = v,
            128 => self.set(x, v),
            _ => self.set(self.address(dst)?, v),
        }
        Ok(())
    }
    pub fn arithmetic(&mut self, op: u16, flags: u8, dst: i32, rhs: i32) -> Result<()> {
        let a = self.get(dst);
        let b = self.arg(rhs, flags & 1 != 0);
        let x = if op == 2 {
            b
        } else if flags & 2 != 0 {
            a.wrapping_sub(b)
        } else if flags & 4 != 0 {
            a.wrapping_mul(b)
        } else if flags & 8 != 0 {
            a.checked_div(b).context("invalid division")?
        } else if flags & 16 != 0 {
            a.checked_rem(b).context("invalid remainder")?
        } else {
            a.wrapping_add(b)
        };
        self.set(dst, x);
        Ok(())
    }
    pub fn compare(&self, op: u16, f: u8, a: i32, b: i32) -> bool {
        let a = self.arg(a, f & 1 == 0);
        let b = self.arg(b, f & 2 == 0);
        match op {
            11 => a == b,
            12 => a != b,
            13 => a > b,
            14 => a < b,
            15 => a >= b,
            16 => a <= b,
            _ => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn scenario(body: &[u8]) -> Result<Script> {
        let mut b = b"[SCR-FILE]DB".to_vec();
        b.extend((body.len() as u32).to_le_bytes());
        b.extend(body);
        Script::parse("test.scr".into(), b)
    }
    #[test]
    fn targets_are_body_offsets_at_record_boundaries() {
        let s = scenario(&[10, 0, 8, 0, 8, 0, 0, 0, 53, 0, 4, 0]).unwrap();
        assert_eq!(s.fetch(0).unwrap().1, 8);
        assert_eq!(s.fetch(8).unwrap().0[0], 53);
        assert!(s.fetch(7).is_err());
        assert!(s.fetch(12).is_err());
    }
    #[test]
    fn bad_lengths_and_slots_are_errors() {
        for b in [
            &[0, 0, 0, 0][..],
            &[61, 0, 4, 0],
            &[2, 0, 4, 0],
            &[11, 0, 20, 0],
            &[1, 2],
        ] {
            assert!(scenario(b).is_err())
        }
    }
    #[test]
    fn variable_banks_and_indirect_arithmetic() {
        let mut v = Vars::default();
        v.set(399, 6);
        v.set(400, 15);
        v.arithmetic(3, 3, 400, 399).unwrap();
        assert_eq!(v.get(400), 9);
        assert_eq!(v.get(399), 6);
        for (f, b, x) in [(0, -1, 8), (4, 5, 40), (8, 4, 10), (16, 3, 1)] {
            v.arithmetic(3, f, 400, b).unwrap();
            assert_eq!(v.get(400), x);
        }
        assert!(v.arithmetic(3, 8, 400, 0).is_err());
        for n in [-1, 600, 65535] {
            v.set(n, 99);
            assert_eq!(v.get(n), 0)
        }
        assert!(v.compare(13, 2, 399, 5));
        assert!(v.compare(14, 1, 0, 400));
        assert!(v.compare(11, 0, 399, 399));
        assert!(v.compare(12, 3, -1, 0));
        assert!(v.compare(15, 3, 1, 1));
        assert!(v.compare(16, 3, -1, 1));
    }
    #[test]
    fn register_addressing_reads_and_writes_the_same_cell() {
        let mut v = Vars::default();
        v.register_move(9, 129, 5).unwrap();
        v.register_move(8, 129, 400).unwrap();
        v.register_move(97, 129, -42).unwrap();
        v.register_move(128, 97, 3).unwrap();
        assert_eq!(v.get(405), -42);
        assert_eq!(v.get(3), -42);
        v.register_move(16, 129, 14).unwrap();
        assert_eq!(v.get(400), 14);
        v.register_move(0, 129, 20).unwrap();
        v.register_move(24, 129, 35).unwrap();
        assert_eq!(v.get(20), 35);
        v.vectors.returns = true;
        v.register_move(24, 129, 4).unwrap();
        assert_eq!(v.get(20), 35);
        for mode in 24..=103 {
            v.register_move(128, mode, 50).unwrap();
        }
        assert!(v.register_move(0, 127, 0).is_err());
    }
    #[test]
    fn table_text_is_bounded_and_preserves_line_breaks() {
        let t = Tables::parse(
            b"\x01\0\0\0\x05\0a.scr",
            b"\0\0\0\0\x04\0\0\0a\nb\0".to_vec(),
            true,
        )
        .unwrap();
        assert_eq!(t.names, ["a.scr"]);
        assert_eq!(t.message(0).unwrap(), "a\nb");
        assert!(t.message(-1).is_err());
        assert!(t.message(2).is_err());
        assert!(Tables::parse(b"\x01\0\0\0\xff\xff", vec![], true).is_err());
    }
}
