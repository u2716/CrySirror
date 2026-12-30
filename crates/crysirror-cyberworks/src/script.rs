// SPDX-License-Identifier: MPL-2.0
//! Grand Guignol no Yoru. 414960 fetches one length-delimited record,
//! 4145D0 reads a number, 4144A0 an address. PCs count records, not bytes.
use super::message;
use anyhow::{Context, Result, bail, ensure};
use std::collections::BTreeMap;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Arg {
    Number(i32),
    Address(i32),
}
impl Arg {
    pub fn number(self) -> Result<i32> {
        if let Self::Number(v) = self {
            Ok(v)
        } else {
            bail!("expected N operand")
        }
    }
    pub fn address(self) -> Result<i32> {
        if let Self::Address(v) = self {
            Ok(v)
        } else {
            bail!("expected A operand")
        }
    }
}
#[derive(Clone, Copy, Debug)]
pub(super) enum Instruction {
    Command(i32),
    Layer(i32),
    Label(i32),
    Text(usize),
}
#[derive(Debug)]
pub(super) struct Record {
    pub op: Instruction,
    pub args: Box<[Arg]>,
    pub string: Option<Box<[u8]>>,
}

fn word(bytes: &mut &[u8]) -> Result<i32> {
    let (number, tail) = bytes.split_first_chunk::<4>().context("short integer")?;
    *bytes = tail;
    Ok(i32::from_le_bytes(*number))
}

fn string<'a>(data: &mut &'a [u8]) -> Result<&'a [u8]> {
    let len = usize::try_from(word(data)?)?;
    let (body, tail) = data.split_at_checked(len).context("truncated S operand")?;
    *data = tail;
    Ok(body)
}
impl Record {
    fn parse(raw: &[u8]) -> Result<Self> {
        Self::parse_strings(raw, string)
    }

    pub(super) fn parse_strings<'a>(
        mut raw: &'a [u8],
        read: fn(&mut &'a [u8]) -> Result<&'a [u8]>,
    ) -> Result<Self> {
        let mut literal = None;
        let op = match raw {
            [b'M', tag, b'N', rest @ ..] => {
                raw = rest;
                let code = word(&mut raw)?;
                match tag {
                    b'#' => Instruction::Command(code),
                    b'$' => Instruction::Layer(code),
                    b'L' => Instruction::Label(code),
                    _ => bail!("unknown M selector {tag:#x}"),
                }
            }
            [b'S', rest @ ..] => {
                raw = rest;
                // Preserve boundaries without interpreting title-specific text bytes.
                let s = read(&mut raw)?;
                let len = s.len();
                literal = Some(s.into());
                ensure!(raw.is_empty(), "trailing S record data");
                Instruction::Text(len)
            }
            _ => bail!("unknown record kind"),
        };
        let mut args = Vec::new();
        while let Some((&tag, tail)) = raw.split_first() {
            raw = tail;
            match tag {
                b'N' => args.push(Arg::Number(word(&mut raw)?)),
                b'A' => args.push(Arg::Address(word(&mut raw)?)),
                b'S' => {
                    let s = read(&mut raw)?;
                    if matches!(op, Instruction::Command(139)) {
                        ensure!(
                            args.is_empty()
                                && literal.is_none()
                                && raw.len() == 5
                                && raw[0] == b'N',
                            "expected S,N for M#139"
                        );
                    } else {
                        ensure!(raw.is_empty(), "trailing S operand data");
                    }
                    literal = Some(s.into());
                }
                _ => bail!("unknown operand tag {tag:#x}"),
            }
        }
        Ok(Self {
            op,
            args: args.into_boxed_slice(),
            string: literal,
        })
    }
    fn is_text(&self) -> bool {
        matches!(self.op, Instruction::Text(_) | Instruction::Command(59 | 60))
    }
    pub fn expect<const N: usize>(&self) -> Result<[Arg; N]> {
        ensure!(self.string.is_none(), "unexpected string");
        self.args
            .as_ref()
            .try_into()
            .with_context(|| format!("expected {N} arguments, got {}", self.args.len()))
    }
    pub fn numbers<const N: usize>(&self) -> Result<[i32; N]> {
        let mut out = [0; N];
        for (p, a) in out.iter_mut().zip(self.expect::<N>()?) {
            *p = a.number()?;
        }
        Ok(out)
    }
}

/// Codes outside CP932 become geta marks. Some translations assign such codes
/// to missing characters and keep the table in a separate loader.
fn deciphered(text: &[u8]) -> Box<[u8]> {
    let key = text.len() as u8;
    let mut out: Vec<_> = text.iter().map(|b| b ^ key).collect();
    let mut at = 0;
    while at < out.len() {
        let lead = matches!(out[at], 0x81..=0x9f | 0xe0..=0xfc);
        if lead && out.get(at + 1).is_some_and(|b| *b < 0x40) {
            out[at..at + 2].copy_from_slice(b"\x81\xac");
        }
        at += 1 + usize::from(lead);
    }
    out.into()
}

#[test]
fn dialogue_is_deciphered_by_its_length() -> Result<()> {
    let scene = |texts: &[Vec<u8>]| {
        let mut out = Vec::new();
        for text in texts {
            out.extend((text.len() as u32 + 5).to_le_bytes());
            out.push(b'S');
            out.extend((text.len() as u32).to_le_bytes());
            out.extend(text);
        }
        out
    };
    // Two hiragana, then one code that CP932 does not define.
    let plain = [
        b"\x82\xa0\x82\xa2".to_vec(),
        b"\x82\xa0\x81\x01\x81\x42".to_vec(),
    ];
    let native = plain
        .each_ref()
        .map(|t| t.iter().map(|b| b ^ t.len() as u8).collect::<Vec<_>>());
    let bytes = scene(&native);
    assert!(super::scenario_text_votes(&bytes)? > 0);
    let mut s = Script::parse(&bytes)?;
    s.decipher();
    assert_eq!(s.records[0].string.as_deref(), Some(plain[0].as_slice()));
    assert_eq!(
        s.records[1].string.as_deref(),
        Some(b"\x82\xa0\x81\xac\x81\x42".as_slice())
    );
    assert!(super::scenario_text_votes(&scene(&["春の雪が降る".as_bytes().to_vec()]))? <= 0);
    Ok(())
}

#[derive(Debug)]
pub(super) struct Script {
    pub records: Vec<Record>,
    // 459EE0 and 457E30 match the next forward marker with the same
    // number. A number may recur in several disjoint conditionals.
    markers: BTreeMap<(i32, i32), Vec<usize>>,
}

impl Script {
    pub fn parse(bytes: &[u8]) -> Result<Self> {
        Self::parse_with(bytes, Record::parse)
    }

    /// 48B040 XORs dialogue with the low byte of its length. Slot captions
    /// use the same form.
    pub fn decipher(&mut self) {
        for record in self.records.iter_mut().filter(|r| r.is_text()) {
            if let Some(text) = &mut record.string {
                *text = deciphered(text);
            }
        }
    }

    /// Strings that are text in one form only: ciphered minus plain.
    pub fn cipher_votes(&self) -> i32 {
        use crysirror_resource::text_stream::decode_shift_jis;
        let mut votes = 0;
        for record in self.records.iter().filter(|r| r.is_text()) {
            let Some(text) = record.string.as_deref().filter(|t| !t.is_empty()) else {
                continue;
            };
            votes += i32::from(decode_shift_jis(&deciphered(text), 1024).is_ok());
            votes -= i32::from(message::plain_text(text).is_ok());
        }
        votes
    }

    pub(super) fn parse_with(
        mut bytes: &[u8],
        mut parse: impl FnMut(&[u8]) -> Result<Record>,
    ) -> Result<Self> {
        let mut records = Vec::new();
        let mut markers = BTreeMap::<_, Vec<_>>::new();
        ensure!(bytes.len() <= 8 << 20, "scenario too large");
        while !bytes.is_empty() {
            let pc = records.len();
            ensure!(pc < 262144, "too many records");
            let size = usize::try_from(word(&mut bytes)?)?;
            ensure!((1..=1024).contains(&size), "record {pc} size {size}");
            let (raw, tail) = bytes
                .split_at_checked(size)
                .with_context(|| format!("truncated record {pc}"))?;
            bytes = tail;
            let record = parse(raw).with_context(|| format!("record {pc}"))?;
            if let Instruction::Command(op @ (9 | 10)) = record.op {
                let [id] = record.numbers()?;
                markers.entry((op, id)).or_default().push(pc);
            }
            records.push(record);
        }
        ensure!(!records.is_empty(), "empty Cyberworks scenario");
        Ok(Self { records, markers })
    }
    pub fn after_marker(&self, pc: usize, id: i32, allow_else: bool) -> Result<usize> {
        [9, 10]
            .into_iter()
            .filter(|&op| op == 10 || allow_else)
            .filter_map(|op| {
                let list = self.markers.get(&(op, id))?;
                list.get(list.partition_point(|&v| v < pc)).copied()
            })
            .min()
            .map(|x| x + 1)
            .with_context(|| format!("missing conditional end {id}"))
    }
}

#[derive(Default, Clone, serde::Serialize, serde::Deserialize)]
pub(super) struct Vars {
    persistent: BTreeMap<i32, i32>,
    banks: Option<[i32; 2]>,
    local: Locals,
}

#[derive(Default, Clone, serde::Serialize, serde::Deserialize)]
pub(super) struct Locals {
    declared: i32,
    values: BTreeMap<i32, i32>,
}

impl Locals {
    pub fn validate(&self) -> Result<()> {
        ensure!(
            (0..=65536).contains(&self.declared) && self.values.len() <= 65536,
            "invalid saved local bank"
        );
        Ok(())
    }
}
impl Vars {
    pub fn validate(&self) -> Result<()> {
        ensure!(
            self.persistent.len() <= 65536,
            "invalid saved variable count"
        );
        self.local.validate()
    }
    // 4642A0 reads two title-specific bank sizes. 463850 and 470290
    // share their address test. Negative addresses always use a separate
    // system bank. The second positive bank survives a title reset.
    pub fn with_banks(banks: Option<[i32; 2]>) -> Result<Self> {
        if let Some([a, b]) = banks {
            ensure!(
                a >= 0 && b >= 0 && a.checked_add(b).is_some(),
                "invalid variable bank boundaries"
            );
        }
        Ok(Self {
            banks,
            ..Default::default()
        })
    }
    fn local_index(&self, addr: i32) -> Option<i32> {
        let [a, b] = self.banks?;
        (addr > a + b).then(|| addr - a - b)
    }
    pub fn declare(&mut self, key: i32) -> Result<()> {
        ensure!(self.banks.is_some(), "M#77 requires project variable_banks");
        ensure!(self.local.declared < 65536, "local variable limit");
        self.local.values.remove(&key);
        self.local.declared += 1;
        Ok(())
    }
    pub fn swap_locals(&mut self, next: Locals) -> Locals {
        std::mem::replace(&mut self.local, next)
    }
    pub fn restart(&mut self) {
        self.local = Locals::default();
        let a = self.banks.map_or(i32::MAX, |v| v[0]);
        self.persistent.retain(|&key, _| key < 0 || key > a);
    }
}

impl Vars {
    pub fn value(&self, arg: Arg) -> i32 {
        match arg {
            Arg::Number(v) => v,
            Arg::Address(i) => match self.local_index(i) {
                Some(key) if key <= self.local.declared => {
                    self.local.values.get(&key).copied().unwrap_or_default()
                }
                Some(_) => 0,
                None => self.persistent.get(&i).copied().unwrap_or_default(),
            },
        }
    }
    pub fn set(&mut self, addr: i32, v: i32) -> Result<()> {
        let (bank, addr) = match self.local_index(addr) {
            Some(key) if key <= self.local.declared => (&mut self.local.values, key),
            Some(_) => return Ok(()),
            None => (&mut self.persistent, addr),
        };
        if v == 0 {
            bank.remove(&addr);
        } else {
            ensure!(
                bank.len() < 65536 || bank.contains_key(&addr),
                "variable budget"
            );
            bank.insert(addr, v);
        }
        Ok(())
    }
    pub fn assign(&mut self, op: i32, r: &Record) -> Result<()> {
        if op == 3 {
            let [out, src] = r.expect()?;
            return self.set(out.address()?, self.value(src));
        }
        let [out, a, b] = r.expect()?;
        let (x, y) = (self.value(a), self.value(b));
        let result = match op {
            4 => x.wrapping_add(y),
            5 => x.wrapping_sub(y),
            6 => x.wrapping_mul(y),
            7 if y == 0 => 0,
            7 => x.checked_div(y).context("signed division overflow")?,
            _ => bail!("unknown arithmetic command {op}"),
        };
        self.set(out.address()?, result)
    }
    pub fn branch(&self, program: &Script, r: &Record, next: usize) -> Result<usize> {
        let [left, cmp, right, id] = r.expect()?;
        let (x, y) = (self.value(left), self.value(right));
        let ok = match u8::try_from(cmp.number()?)? {
            b'!' => x != y,
            b'<' => x < y,
            b'=' => x == y,
            b'>' => x > y,
            b'[' => x <= y,
            b']' => x >= y,
            c => bail!("unknown comparison {c:#x}"),
        };
        let id = id.number()?;
        if ok {
            Ok(next)
        } else {
            program.after_marker(next, id, true)
        }
    }
}

// 456190 / 456030 access nested maps. Zero is both initial and absent.
#[derive(Default)]
pub(super) struct Tables(BTreeMap<(i32, i32), i32>);

impl Tables {
    pub fn rows(&self) -> Vec<[i32; 3]> {
        self.0.iter().map(|(&(b, k), &v)| [b, k, v]).collect()
    }
    pub fn from_rows(rows: Vec<[i32; 3]>) -> Result<Self> {
        ensure!(rows.len() <= 65536, "save table size limit");
        Ok(Self(
            rows.into_iter().map(|[b, k, v]| ((b, k), v)).collect(),
        ))
    }
}
impl Vars {
    // System flags and the retained bank outlive a scenario restore.
    pub fn restore_game(&mut self, mut saved: Vars) -> Result<()> {
        ensure!(self.banks == saved.banks, "save variable layout mismatch");
        let a = self.banks.map_or(i32::MAX, |v| v[0]);
        saved.persistent.retain(|&k, _| (0..=a).contains(&k));
        self.restart();
        self.persistent.extend(saved.persistent);
        self.local = saved.local;
        Ok(())
    }
}

impl Tables {
    // 4560E0 clears the destination first. A source of -1 requests a reset.
    pub fn replace(&mut self, dest: i32, src: i32) -> Result<()> {
        self.0.retain(|&(bank, _), _| bank != dest);
        if src != -1 && src != dest {
            let values = self
                .0
                .range((src, i32::MIN)..=(src, i32::MAX))
                .map(|(&(_, k), &v)| ((dest, k), v))
                .collect::<Vec<_>>();
            ensure!(self.0.len() + values.len() <= 65536, "table budget");
            self.0.extend(values);
        }
        Ok(())
    }

    pub fn access(&mut self, vars: &mut Vars, r: &Record, write: bool) -> Result<()> {
        let [bank, key, arg] = r.expect()?;
        let k = (bank.number()?, vars.value(key));
        if write {
            let value = vars.value(arg);
            if value == 0 {
                self.0.remove(&k);
            } else {
                ensure!(
                    self.0.len() < 65536 || self.0.contains_key(&k),
                    "table budget"
                );
                self.0.insert(k, value);
            }
            Ok(())
        } else {
            vars.set(arg.address()?, self.0.get(&k).copied().unwrap_or_default())
        }
    }
}

impl Vars {
    // 45CA30 performs floating-point interpolation then truncates toward zero.
    pub fn interpolate(&mut self, r: &Record) -> Result<()> {
        let [dest, a, b, span, elapsed] = r.expect()?;
        let [a, b, span, elapsed] = [a, b, span, elapsed].map(|v| f64::from(self.value(v)));
        let result = ((b - a) * elapsed / span + a).trunc();
        // The native x86 conversion returns the indefinite integer on invalid input.
        let v = if (i32::MIN as f64..=i32::MAX as f64).contains(&result) {
            result as i32
        } else {
            i32::MIN
        };
        self.set(dest.address()?, v)
    }

    // 45BDF0 calls 478000 with an unsigned difference. Equality is not reduced.
    pub fn random(&mut self, r: &Record, sample: u32) -> Result<()> {
        let [dest, a, b] = r.expect()?;
        let lo = self.value(a);
        let span = self.value(b).wrapping_sub(lo) as u32;
        ensure!(span != 0, "empty random interval");
        let delta = if sample > span { sample % span } else { sample };
        self.set(dest.address()?, lo.wrapping_add(delta as i32))
    }
}

impl Vars {
    // 457970 resolves both axes (A or N), but takes a raw destination.
    // Out-of-range coordinates yield zero. A missing table is a profile error.
    pub fn grid(&mut self, grids: &[Vec<Vec<i32>>], r: &Record) -> Result<()> {
        let [table, x, y, dest] = r.expect()?;
        let table = grids
            .get(usize::try_from(table.number()?)?)
            .context("M#137 requires a static integer table")?;
        let value = table
            .get(self.value(y) as usize)
            .and_then(|row| row.get(self.value(x) as usize))
            .copied()
            .unwrap_or(0);
        let (Arg::Number(addr) | Arg::Address(addr)) = dest;
        self.set(addr, value)
    }
}

// Grand Guignol no Yoru, 45F3E0. Native helper addresses identify valid
// M# cases in diagnostics, independently of what one corpus exercises.
// M#10 is inline. The synthetic text (-1) and M$ (9999) tags enter via
// 414960 and are separate record kinds, never numeric scenario commands.
pub(super) fn native_handler(op: i32) -> Option<u32> {
    Some(match op {
        0 => 0x4689a0,
        1 => 0x45a6b0,
        2 => 0x45c370,
        3 => 0x45a430,
        4..=7 => 0x45af70,
        8 => 0x459ee0,
        9 => 0x457e30,
        10 => 0x45f3e0,
        11 => 0x45ae30,
        13 => 0x45e060,
        16 => 0x456ad0,
        17 => 0x45c570,
        18 | 22 => 0x456b80,
        19 => 0x45c4f0,
        21 => 0x45c5b0,
        23 => 0x45c540,
        24 => 0x45bea0,
        25 => 0x456fc0,
        26 => 0x457130,
        27 => 0x455f20,
        28 => 0x456c10,
        29 => 0x45dfc0,
        30 => 0x45df20,
        31 => 0x45c7a0,
        32 => 0x457bf0,
        33 => 0x456d60,
        34 => 0x459600,
        35 => 0x459740,
        36 => 0x457a70,
        37 => 0x457ba0,
        39 => 0x45c670,
        40 => 0x45baa0,
        41 | 92 => 0x45bba0,
        42 => 0x45bbd0,
        43 => 0x45c7d0,
        44 => 0x456a70,
        45 => 0x4569e0,
        46 => 0x45e200,
        47 => 0x45a3b0,
        48 => 0x45a330,
        49 => 0x45a320,
        50 => 0x45d170,
        51 => 0x45df60,
        52 => 0x45df70,
        53 => 0x456990,
        54 => 0x4588a0,
        55 => 0x45dfb0,
        56 => 0x45be90,
        57 => 0x45df90,
        58 => 0x455ed0,
        59 => 0x45c230,
        60 => 0x45e0e0,
        61 => 0x45df80,
        62 => 0x45d350,
        63 => 0x45c1e0,
        64 => 0x45ad40,
        65 => 0x45c840,
        66 => 0x4588b0,
        67 => 0x45bd80,
        68 => 0x45dd10,
        69 => 0x45dca0,
        70 => 0x456bb0,
        71 => 0x45d320,
        72 => 0x45b1f0,
        73 => 0x456a10,
        74 => 0x4580b0,
        75 => 0x45db90,
        76 => 0x45d220,
        77 => 0x45ade0,
        79 => 0x45bf00,
        80 => 0x45d780,
        81 => 0x45c8a0,
        82 => 0x45dc70,
        83 => 0x45dc40,
        84 => 0x45d920,
        85 => 0x45cd20,
        86 => 0x45cb10,
        87 => 0x45e1d0,
        90 | 94 => 0x45bdc0,
        91 => 0x45bc40,
        93 => 0x45bd40,
        95 => 0x4588f0,
        96 => 0x459560,
        97 => 0x45c810,
        98 => 0x45c4e0,
        99 => 0x456830,
        100 => 0x45d0d0,
        101 => 0x45d6e0,
        102 => 0x45d6d0,
        103 => 0x45ca00,
        104 => 0x45ca20,
        105 => 0x45b150,
        106 => 0x45b0c0,
        107 => 0x45d8e0,
        108 => 0x45d8f0,
        109 => 0x45d9f0,
        110 => 0x4587c0,
        111 => 0x458840,
        112 => 0x45e280,
        114 => 0x45bf70,
        115 => 0x4596e0,
        116 => 0x455ee0,
        117 => 0x45d980,
        118 => 0x45d340,
        119 => 0x45d700,
        120 => 0x45d770,
        121 => 0x45d760,
        122 => 0x45d0b0,
        123 => 0x45d0a0,
        124 => 0x456190,
        125 => 0x456030,
        126 => 0x45d610,
        127 => 0x45b840,
        128 => 0x45b9a0,
        129 => 0x45ba50,
        130 => 0x456260,
        131 => 0x456280,
        132 => 0x456620,
        134 => 0x45c0b0,
        135 => 0x45c150,
        136 => 0x45c180,
        137 => 0x457970,
        138 => 0x45a490,
        139 => 0x459920,
        143 => 0x45dd90,
        144 => 0x45c750,
        145 => 0x45ca30,
        146 => 0x45bdf0,
        147 => 0x4560e0,
        148 => 0x459670,
        149 => 0x45db60,
        150 => 0x45c010,
        151 => 0x45e1b0,
        152 => 0x45e190,
        153 => 0x45b290,
        154 => 0x45b810,
        155 => 0x4573c0,
        156 => 0x45b820,
        157 => 0x457410,
        158 => 0x45d900,
        159 => 0x45de00,
        160 => 0x457560,
        161 => 0x45a8f0,
        162 => 0x45d2c0,
        163 => 0x45d2b0,
        164 => 0x45c5f0,
        165 => 0x45a660,
        166 => 0x45dad0,
        167 => 0x45d2d0,
        168 => 0x45dbc0,
        170 => 0x45a690,
        _ => return None,
    })
}
