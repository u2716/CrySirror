// SPDX-License-Identifier: MPL-2.0
//! Sounds of the third version (`COptimizedObs`): Vorbis packets in pages that
//! say as little as possible. The decoder setup is mostly one of seven that lie
//! in the program. They are put back into an Ogg file here.
use anyhow::{Context, Result, bail, ensure};

/// The decoder setups that the program holds.
#[derive(Clone, Debug, Default)]
pub struct Setups(Vec<Box<[u8]>>);

const SETUPS: usize = 7;

impl Setups {
    /// Looks for them in the program: seven sizes, each with an address.
    pub fn find(program: &[u8]) -> Result<Self> {
        let word = |at: usize| -> Option<u32> { Some(u32::from_le_bytes(*program.get(at..)?.first_chunk()?)) };
        let half = |at: usize| -> Option<usize> { Some(u16::from_le_bytes(*program.get(at..)?.first_chunk()?).into()) };
        let sections = (|| {
            let head = word(0x3C)? as usize;
            ensure_some(program.get(head..head.checked_add(4)?)? == b"PE\0\0")?;
            let base = word(head + 52)?;
            let first = head + 24 + half(head + 20)?;
            (0..half(head + 6)?)
                .map(|i| {
                    let at = first + i * 40;
                    Some([word(at + 12)?.checked_add(base)?, word(at + 16)?, word(at + 20)?])
                })
                .collect::<Option<Vec<_>>>()
        })()
        .context("not a program")?;
        let blob = |at: usize| -> Option<&[u8]> {
            let (size, address) = (word(at)?, word(at + 4)?);
            ensure_some((64..1 << 16).contains(&size))?;
            let own = sections.iter().find(|[start, length, _]| address >= *start && address - start < *length)?;
            let from = (address - own[0]).checked_add(own[2])? as usize;
            let data = program.get(from..from + size as usize)?;
            (data[1..4] == *b"BCV").then_some(data)
        };
        for [_, size, at] in &sections {
            let (at, size) = (*at as usize, *size as usize);
            for at in (at..at.saturating_add(size).min(program.len())).step_by(4) {
                if blob(at).is_none() {
                    continue;
                }
                let all: Option<Vec<_>> = (0..SETUPS).map(|i| blob(at + i * 8).map(Into::into)).collect();
                if let Some(all) = all {
                    return Ok(Self(all));
                }
            }
        }
        bail!("the program has no sound setups")
    }
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

fn ensure_some(own: bool) -> Option<()> {
    own.then_some(())
}

/// Bits, the highest of a byte first.
struct Bits<'a>(&'a [u8], usize);
impl Bits<'_> {
    fn next(&mut self, count: usize) -> Result<u64> {
        let mut value = 0;
        for _ in 0..count {
            let byte = self.0.get(self.1 / 8).context("sound ends early")?;
            value = value << 1 | u64::from(byte >> (7 - self.1 % 8) & 1);
            self.1 += 1;
        }
        Ok(value)
    }
}

struct Page<'a> {
    granule: Option<u64>,
    /// Its last packet goes on in the next page.
    open: bool,
    /// Nothing comes after it, whatever still lies there.
    last: bool,
    packets: Vec<&'a [u8]>,
}

/// Takes the next page off the data.
fn page<'a>(data: &mut &'a [u8]) -> Result<Page<'a>> {
    let flags = *data.first().context("sound ends early")?;
    let mut bits = Bits(data, 0);
    let granule = if flags & 0xC0 != 0 {
        bits.next(8)?;
        Some(bits.next(64)?)
    } else {
        None
    };
    // The next six bits are flags again, or nothing.
    bits.next(6)?;
    let (width, count, base);
    if flags & 8 != 0 {
        let own = data.get(bits.1 / 8 + 1).context("sound ends early")? & 6;
        (width, count) = (0, 1);
        base = if own == 6 { 3 } else { 2 } + if granule.is_some() { 10 } else { 0 };
    } else {
        width = bits.next(4)? as usize;
        bits.next(1)?;
        count = bits.next(8)? as usize;
        base = match bits.next(2)? {
            0 => 0,
            1 => bits.next(8)? as usize,
            2 => bits.next(11)? as usize,
            _ => bail!("damaged sound"),
        };
        ensure!(width <= 12, "damaged sound");
    }
    let sizes = (0..count).map(|_| Ok(base + bits.next(width)? as usize)).collect::<Result<Vec<_>>>()?;
    let mut rest = data.get(bits.1.div_ceil(8)..).context("sound ends early")?;
    let mut packets = vec![];
    for size in sizes {
        let (own, after) = rest.split_at_checked(size).context("sound ends early")?;
        packets.push(own);
        rest = after;
    }
    *data = rest;
    Ok(Page { granule, open: flags & 0x10 != 0, last: flags & 0xC == 4, packets })
}

struct Ogg {
    out: Vec<u8>,
    pages: u32,
    segments: Vec<u8>,
    body: Vec<u8>,
    /// The page begins within a packet.
    within: bool,
}

const CHECK: [u32; 256] = {
    let mut table = [0; 256];
    let mut i = 0;
    while i < 256 {
        let mut own = (i as u32) << 24;
        let mut bit = 0;
        while bit < 8 {
            own = own << 1 ^ if own >> 31 != 0 { 0x04C1_1DB7 } else { 0 };
            bit += 1;
        }
        table[i] = own;
        i += 1;
    }
    table
};

impl Ogg {
    fn packet(&mut self, data: &[u8]) {
        for own in data.chunks(255).chain((data.len() % 255 == 0).then_some(&[][..])) {
            if self.segments.len() == 255 {
                let within = self.segments[254] == 255;
                self.flush(u64::MAX, false);
                self.within = within;
            }
            self.segments.push(own.len() as u8);
            self.body.extend(own);
        }
    }
    fn flush(&mut self, granule: u64, last: bool) {
        if self.segments.is_empty() {
            return;
        }
        let from = self.out.len();
        let kind = u8::from(self.within) | u8::from(self.pages == 0) << 1 | u8::from(last) << 2;
        self.out.extend(b"OggS\0");
        self.out.push(kind);
        self.out.extend(granule.to_le_bytes());
        self.out.extend(1u32.to_le_bytes());
        self.out.extend(self.pages.to_le_bytes());
        self.out.extend([0; 4]);
        self.out.push(self.segments.len() as u8);
        self.out.append(&mut self.segments);
        self.out.append(&mut self.body);
        let check = self.out[from..].iter().fold(0u32, |c, b| c << 8 ^ CHECK[(c >> 24) as usize ^ usize::from(*b)]);
        self.out[from + 22..from + 26].copy_from_slice(&check.to_le_bytes());
        self.pages += 1;
        self.within = false;
    }
}

/// Puts a sound back into an Ogg file.
pub fn optimized_to_ogg(mut data: &[u8], setups: &Setups) -> Result<Vec<u8>> {
    let first = page(&mut data)?;
    let mut bits = Bits(first.packets.first().context("sound has no head")?, 0);
    let version = bits.next(2)?;
    ensure!(version < 2, "unknown sound version {version}");
    let channels = bits.next(3)? as u8;
    let rate: u32 = match bits.next(2)? {
        3 => match bits.next(8)? {
            4 => 32000,
            5 => 48000,
            6 => 64000,
            7 => 88200,
            8 => 96000,
            own => bail!("unknown sound rate {own}"),
        },
        own => 11025 << own,
    };
    if version > 0 {
        // Two switches, a number, and the length in samples.
        bits.next(9 + 64)?;
    }
    let blocks = bits.next(4)? | bits.next(4)? << 4;
    ensure!(channels > 0 && bits.next(1)? == 1, "damaged sound");
    let mut ogg = Ogg { out: Vec::with_capacity(data.len() + data.len() / 50 + 8192), pages: 0, segments: vec![], body: vec![], within: false };
    let mut head = b"\x01vorbis\0\0\0\0".to_vec();
    head.push(channels);
    head.extend(rate.to_le_bytes());
    head.extend([0; 12]);
    head.extend([blocks as u8, 1]);
    ogg.packet(&head);
    ogg.flush(0, false);
    ogg.packet(b"\x03vorbis\0\0\0\0\0\0\0\0\x01");
    let (mut heads, mut choice) = (2, 0);
    let mut open: Vec<u8> = vec![];
    while !data.is_empty() {
        let page = page(&mut data)?;
        if page.last {
            data = &[];
        }
        let count = page.packets.len();
        for (i, packet) in page.packets.into_iter().enumerate() {
            open.extend(packet);
            if page.open && i + 1 == count {
                break;
            }
            let own = std::mem::take(&mut open);
            match heads {
                2 => {
                    choice = usize::from(own.first().context("sound has no setup")? & 0x3F);
                    heads = 1;
                }
                1 => {
                    let setup = match choice {
                        0 => &own,
                        n => &**setups.0.get(n - 1).with_context(|| format!("sound needs setup {n} of the program"))?,
                    };
                    ogg.packet(&[b"\x05vorbis", setup].concat());
                    ogg.flush(0, false);
                    heads = 0;
                }
                _ => ogg.packet(&own),
            }
        }
        if heads == 0 {
            ogg.flush(page.granule.unwrap_or(u64::MAX), data.is_empty());
        }
    }
    ensure!(heads == 0, "sound ends early");
    Ok(ogg.out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pages_tell_the_sizes_of_their_packets() -> Result<()> {
        // No length of time, four bits for each of two packets from three on.
        let data = [0b0000_0001, 0b0000_0000, 0b0100_1000, 0b0001_1000, 0b1001_0000, 7, 7, 7, 7, 8, 8, 8, 8, 8, 9];
        let mut rest = &data[..];
        let own = page(&mut rest)?;
        assert_eq!(own.packets, [&[7; 4][..], &[8; 5]]);
        assert_eq!((own.granule, own.open, own.last, rest), (None, false, false, &[9][..]));
        let mut rest = &[0b0000_0101, 0, 0b0100_1000, 0b0001_1000, 0b1001_0000, 7, 7, 7, 7, 8, 8, 8, 8, 8, 0x81][..];
        assert!(page(&mut rest)?.last);
        Ok(())
    }

    #[test]
    fn long_packets_run_over_to_the_next_page() {
        let mut ogg = Ogg { out: vec![], pages: 1, segments: vec![], body: vec![], within: false };
        ogg.packet(&vec![1; 255 * 256]);
        ogg.flush(5, true);
        let second = 27 + 255 + 255 * 255;
        assert_eq!(ogg.out[5], 0);
        assert_eq!(ogg.out[6..14], [255; 8]);
        assert_eq!(&ogg.out[second..second + 4], b"OggS");
        assert_eq!((ogg.out[second + 5], ogg.out[second + 6], ogg.out[second + 26]), (5, 5, 2));
    }

    #[test]
    fn setups_are_found_by_their_addresses() -> Result<()> {
        let mut exe = vec![0; 0x400];
        exe[0x3C] = 0x40;
        exe[0x40..0x44].copy_from_slice(b"PE\0\0");
        exe[0x46] = 1;
        exe[0x74..0x78].copy_from_slice(&0x40_0000u32.to_le_bytes());
        for (at, own) in [(0x58 + 12, 0x1000u32), (0x58 + 16, 0x200), (0x58 + 20, 0x200)] {
            exe[at..at + 4].copy_from_slice(&own.to_le_bytes());
        }
        for i in 0..7 {
            exe[0x210 + i * 8] = 64 + i as u8;
            exe[0x214 + i * 8..][..4].copy_from_slice(&0x40_1100u32.to_le_bytes());
        }
        exe[0x301..0x304].copy_from_slice(b"BCV");
        let own = Setups::find(&exe)?;
        assert_eq!(own.0.iter().map(|own| own.len()).collect::<Vec<_>>(), [64, 65, 66, 67, 68, 69, 70]);
        assert!(Setups::find(&exe[..0x300]).is_err());
        Ok(())
    }
}
