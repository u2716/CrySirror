// SPDX-License-Identifier: MPL-2.0
//! D5 standalone XFIR. Preserve opaque resources by retaining stable mmap
//! identities and appending replacement records for modified palette slots.
use super::*;

fn le32(data: &[u8], offset: usize) -> Result<usize> {
    Ok(u32::from_le_bytes(slice(data, offset, 4)?.try_into()?) as usize)
}
fn put(data: &mut [u8], offset: usize, value: usize) -> Result<()> {
    data.get_mut(offset..offset + 4)
        .context("bad save offset")?
        .copy_from_slice(&u32::try_from(value)?.to_le_bytes());
    Ok(())
}
pub(crate) fn encode(source: &dyn AssetReader, copies: &BTreeMap<u16, u16>) -> Result<Vec<u8>> {
    let index = Index::open(source)?.context("saveMovie requires a Director movie")?;
    let config = index.config()?;
    ensure!(
        index.start == 0
            && index.le
            && (0x4b1..0x4c2).contains(&config.version)
            && index.end == source.len()?
            && index.end <= 16 << 20,
        "saveMovie needs a standalone Windows D5 movie within 16 MiB"
    );
    let mut out = vec![0; index.end as usize];
    read_exact_at(source, 0, &mut out)?;
    if copies.is_empty() {
        return Ok(out);
    }
    ensure!(copies.len() <= 64, "palette copy limit");
    let map = le32(&out, 24)? + 8;
    ensure!(
        slice(&out, map - 8, 4)? == b"pamm" && slice(&out, map, 4)? == [24, 0, 20, 0],
        "unsupported save mmap"
    );
    let slots = index.get(b"CAS*", 4 * 65536)?;
    let key = index.find(b"KEY*").context("no cast resource links")?;
    let table = key.pos as usize + 8;
    let count = le32(&out, table + 8)?;
    ensure!(
        count <= 65536 && count * 12 + 12 <= key.len && slice(&out, table, 4)? == [12, 0, 12, 0],
        "invalid key table"
    );
    let mut links = slice(&out, table + 12, count * 12)?
        .chunks_exact(12)
        .map(|e| <[u8; 12]>::try_from(e).unwrap())
        .collect::<Vec<_>>();
    let id = |slot: u16| -> Result<usize> {
        let i = slot
            .checked_sub(config.first)
            .context("invalid palette slot")?;
        let n = long(&slots, 4 * usize::from(i))?;
        ensure!(n != 0 && n < index.chunks.len(), "unallocated palette slot");
        Ok(n)
    };
    for (&to, &from) in copies {
        let src = id(from)?;
        let dst = id(to)?;
        let member = index.by_id(src, b"CASt", 65536)?;
        let target = index.by_id(dst, b"CASt", 65536)?;
        ensure!(
            src != dst && long(&member, 0)? == 4 && matches!(long(&target, 0)?, 4 | 13),
            "invalid palette copy"
        );
        let child = |owner: usize, tags: &[&[u8; 4]]| -> Result<usize> {
            let e = links
                .iter()
                .find(|e| {
                    le32(&e[..], 4).ok() == Some(owner) && tags.iter().any(|tag| e[8..] == tag[..])
                })
                .context("palette child slot")?;
            le32(e, 0)
        };
        let clut = index.by_id(child(src, &[b"TULC"])?, b"CLUT", 1536)?;
        ensure!(clut.len() == 1536, "unsupported palette length");
        let data = child(dst, &[b"TULC", b"DELO"])?;
        ensure!(
            index
                .chunks
                .get(data)
                .is_some_and(|c| matches!(&c.tag, b"CLUT" | b"OLED"))
                && links
                    .iter()
                    .filter(|e| le32(&e[..], 0).ok() == Some(data))
                    .count()
                    == 1,
            "invalid or shared palette target"
        );
        links.retain(|e| le32(e, 4).ok() != Some(dst));
        let mut entry = [0; 12];
        put(&mut entry, 0, data)?;
        put(&mut entry, 4, dst)?;
        entry[8..].copy_from_slice(b"TULC");
        links.push(entry);
        for (slot, tag, bytes) in [(dst, b"tSAC", member), (data, b"TULC", clut)] {
            let at = map + 24 + slot * 20;
            let start = out.len();
            out.get_mut(at..at + 4)
                .context("invalid cast entry")?
                .copy_from_slice(tag);
            put(&mut out, at + 4, bytes.len())?;
            put(&mut out, at + 8, start)?;
            out.extend(tag);
            out.extend((bytes.len() as u32).to_le_bytes());
            out.extend(bytes);
            if out.len() % 2 != 0 {
                out.push(0)
            }
        }
    }
    put(&mut out, table + 8, links.len())?;
    out[table + 12..table + 12 + count * 12].fill(0);
    for (i, entry) in links.iter().enumerate() {
        let at = table + 12 + 12 * i;
        out[at..at + 12].copy_from_slice(entry);
    }
    let length = out.len() - 8;
    ensure!(length + 8 <= 16 << 20, "movie save budget");
    put(&mut out, 4, length)?;
    put(&mut out, map + 28, length)?;
    Ok(out)
}
