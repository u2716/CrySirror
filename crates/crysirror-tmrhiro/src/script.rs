// SPDX-License-Identifier: MPL-2.0
//! The line profile counts records, not bytes (Win32 loader 4080A0).
use anyhow::{Context, Result, bail, ensure};
use std::collections::BTreeMap;

pub struct Script {
    pub name: String,
    pub lines: Vec<Vec<u8>>,
    pub labels: BTreeMap<String, usize>,
}
pub fn text(bytes: &[u8]) -> Result<String> {
    let (s, bad) = encoding_rs::SHIFT_JIS.decode_without_bom_handling(bytes);
    ensure!(!bad, "invalid CP932 in SRP");
    Ok(s.replace("\\n", "\n"))
}
pub fn key(bytes: &[u8]) -> Result<String> {
    let name = text(bytes)?;
    ensure!(
        !name.is_empty()
            && name.len() <= 255
            && !name.chars().any(char::is_control)
            && !name.contains(['/', '\\', ':', '\0'])
            && name != "."
            && name != "..",
        "invalid SRP resource name"
    );
    Ok(name.to_ascii_lowercase())
}
pub fn number(b: &[u8], radix: u32) -> Result<i32> {
    Ok(i32::from_str_radix(std::str::from_utf8(b)?, radix)?)
}
pub fn part(b: &[u8], i: usize, n: usize) -> Result<&[u8]> {
    b.get(i..i + n).context("truncated SRP operand")
}
impl Script {
    pub fn parse(name: String, bytes: &[u8]) -> Result<Self> {
        let n = u32::from_le_bytes(
            bytes
                .first_chunk()
                .context("missing SRP line count")?
                .to_owned(),
        ) as usize;
        ensure!(
            (1..=262144).contains(&n) && bytes.len() <= 8 << 20 && bytes.last() == Some(&10),
            "unsupported SRP framing"
        );
        let mut lines = Vec::new();
        let mut labels = BTreeMap::new();
        for record in bytes[4..bytes.len() - 1].split(|&v| v == 10) {
            ensure!(
                lines.len() < n && record.len() < 2048,
                "invalid SRP line length/count"
            );
            // 40DCE0: the line alphabet stores the two nybbles in reverse order
            // with LF as its zero, so the reader can use the native LF delimiter.
            let row: Vec<_> = record.iter().map(|v| (v ^ 10).rotate_left(4)).collect();
            if let [0x21, label @ ..] = row.as_slice() {
                labels.entry(text(label)?).or_insert(lines.len() + 1);
            }
            lines.push(row);
        }
        ensure!(lines.len() == n, "SRP record count mismatch");
        Ok(Self {
            name,
            lines,
            labels,
        })
    }
    pub fn target(&self, b: &[u8]) -> Result<usize> {
        let name = text(b)?;
        self.labels
            .get(&name)
            .copied()
            .with_context(|| format!("unknown SRP label {name}"))
    }
}
#[derive(Default)]
pub struct Vars(pub(crate) BTreeMap<(String, usize), u8>);
impl Vars {
    fn slot(b: &[u8]) -> Result<(String, usize)> {
        let bank = std::str::from_utf8(part(b, 0, 4)?)?.to_ascii_lowercase();
        let n = number(&b[4..], 10)? as usize;
        let max = match bank.as_str() {
            "$tmp" | "$glo" | "$sta" | "$sys" => 256,
            "$hsc" | "$cgv" => 2048,
            "$map" => 100,
            "$ssf" => 200,
            _ => bail!("unknown SRP bank {bank}"),
        };
        ensure!(n < max, "SRP variable index");
        Ok((bank, n))
    }
    pub fn reset(&mut self, all: bool) {
        self.0
            .retain(|(bank, _), _| bank != "$tmp" && (!all || bank != "$glo"))
    }
    pub fn read(&self, b: &[u8]) -> Result<i32> {
        Ok(*self.0.get(&Self::slot(b)?).unwrap_or(&0) as i32)
    }
    pub fn eval(&self, kind: u8, b: &[u8]) -> Result<i32> {
        match kind {
            1 => self.read(b),
            2 => number(b, 10),
            _ => bail!("invalid variable source"),
        }
    }
    pub fn assign(&mut self, b: &[u8]) -> Result<()> {
        let [op, kind, rest @ ..] = b else {
            bail!("short assignment")
        };
        let mut fields = rest.split(|&v| v == 32);
        let dest = fields.next().unwrap();
        let rhs = fields.next().context("missing value")?;
        self.update(*op, *kind, dest, rhs)
    }
    fn update(&mut self, op: u8, kind: u8, dest: &[u8], rhs: &[u8]) -> Result<()> {
        let a = self.read(dest)?;
        let b = self.eval(kind, rhs)?;
        let result = match op {
            1 => b,
            2 => a.saturating_add(b),
            3 => a.saturating_sub(b),
            4 => a.saturating_mul(b),
            5 => a.checked_div(b).unwrap_or(0),
            _ => bail!("unknown assignment {op}"),
        };
        self.0.insert(Self::slot(dest)?, result.clamp(0, 255) as u8);
        Ok(())
    }
    pub fn branch<'a>(&self, b: &'a [u8]) -> Result<Option<(u8, &'a [u8])>> {
        let [op, kind, dest, rest @ ..] = b else {
            bail!("short conditional")
        };
        let mut fields = rest.split(|&v| v == 32);
        let yes = self.compare(
            *op,
            *kind,
            fields.next().unwrap(),
            fields.next().context("missing comparison value")?,
        )?;
        let label = fields.next().context("missing conditional target")?;
        Ok(yes.then_some((*dest, label)))
    }
    fn compare(&self, op: u8, kind: u8, lhs: &[u8], rhs: &[u8]) -> Result<bool> {
        let x = self.read(lhs)?;
        let y = self.eval(kind, rhs)?;
        Ok(match op {
            1 => x == y,
            2 => x != y,
            3 => x > y,
            4 => x < y,
            5 => x >= y,
            6 => x <= y,
            _ => bail!("invalid comparison"),
        })
    }
    pub fn conditional_assign(&mut self, b: &[u8]) -> Result<()> {
        fn pair(b: &[u8]) -> Result<(u8, u8, &[u8], &[u8])> {
            let [op, kind, b',', args @ ..] = b else {
                bail!("invalid conditional assignment")
            };
            let mut parts = args.splitn(2, |&v| v == b',');
            Ok((
                *op,
                *kind,
                parts.next().unwrap(),
                parts.next().context("missing value")?,
            ))
        }
        let mut ops = b.splitn(2, |&v| v == b' ');
        let (op, kind, lhs, rhs) = pair(ops.next().unwrap())?;
        let (how, source, dest, value) = pair(ops.next().context("missing assignment")?)?;
        if self.compare(op, kind, lhs, rhs)? {
            self.update(how, source, dest, value)?;
        }
        Ok(())
    }
    pub fn enable_map(&mut self) {
        for i in 0..100 {
            self.0.insert(("$map".into(), i), 1);
        }
    }
}

/// 408870 sends these to nullsub_1/2/3. They still consume their operands
/// and break the fetch loop for this tick in the 2006 executable.
pub fn reserved(op: u8, b: &[u8]) -> Result<()> {
    match op {
        0x29 => {
            part(b, 0, 3)?;
            ensure!(b.split(|&v| v == b',').count() == 9, "reserved menu fields");
        }
        0x2b => {
            let prefix = part(b, 0, 3)?;
            let mut args = b[3..].split(|&v| v == b' ');
            ensure!(
                args.next().unwrap().split(|&v| v == b',').count() == 3,
                "reserved menu header"
            );
            for _ in 0..prefix[0] {
                let row = args.next().context("reserved menu row")?;
                for i in 0..4 {
                    number(part(row, i * 3, 3)?, 16)?;
                }
                ensure!(row.get(12) == Some(&b','), "missing destination");
            }
            ensure!(args.next().is_none(), "too many reserved rows");
        }
        0xd4 => {
            ensure!(b.len() == 13, "reserved rectangle size");
            for i in 0..4 {
                number(part(b, 1 + i * 3, 3)?, 16)?;
            }
        }
        _ => bail!("unrecognized reserved operation"),
    }
    Ok(())
}

// 410010 and 410270 take indices in GLO, not immediate scores.
impl Vars {
    pub fn choose_global(&mut self, op: u8, b: &[u8], mut seed: u64) -> Result<()> {
        let read = |i: usize| -> Result<i32> {
            let index = number(part(b, 3 * i, 3)?, 16)?;
            self.read(format!("$glo{index:03}").as_bytes())
        };
        let result = match op {
            0xd5 if b.len() == 15 => {
                // 4102CF..41032C fills the comparison array with arguments
                // 3,4,5,2 in that order. Equal scores keep their original ID.
                let mut items = [(read(2)?, 1), (read(3)?, 2), (read(4)?, 3), (read(1)?, 4)];
                items.sort_by_key(|&(score, _)| std::cmp::Reverse(score));
                match read(0)? {
                    rank @ 1..=4 => items[rank as usize - 1].1,
                    _ => 0,
                }
            }
            0xd3 if b.len() == 9 => {
                let mut scores = [read(0)?, read(1)?, read(2)?];
                let mut random = |n: u64| {
                    seed = seed
                        .wrapping_mul(6364136223846793005)
                        .wrapping_add(1442695040888963407);
                    ((seed >> 32) % n) as usize
                };
                match scores.iter().filter(|&&v| v != 0).count() {
                    0 => 0,
                    1 => scores.iter().position(|&v| v != 0).unwrap() as u8 + 1,
                    active => {
                        if active == 2 {
                            let extra = ((100 - scores.iter().sum::<i32>()) >> 1) + 1;
                            for score in &mut scores {
                                if *score != 0 {
                                    *score += extra;
                                }
                            }
                        }
                        let mut tickets = [0; 100];
                        for ticket in &mut tickets {
                            let mut i = random(3);
                            if scores[i] == 0 {
                                let j = random(2) + 1;
                                i = if scores[(i + j) % 3] != 0 {
                                    (i + j) % 3
                                } else {
                                    (i + 3 - j) % 3
                                };
                            }
                            *ticket = i as u8 + 1;
                            scores[i] -= 1;
                        }
                        for _ in 0..20 {
                            tickets.swap(random(100), random(100));
                        }
                        tickets[random(100)]
                    }
                }
            }
            _ => bail!("invalid GLO selector operands"),
        };
        self.0.insert(("$glo".into(), 0), result);
        Ok(())
    }
}
