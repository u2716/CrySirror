// SPDX-License-Identifier: MPL-2.0
//! Windows TDM45 table framing. The catalog preserves compiler-side bytes
//! after each source name. Skip those bytes, never interpret them as pointers.
use super::count;
use anyhow::{Context, Result, bail, ensure};

/// Original column value, without code-page or signedness assumptions.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cell<'a> {
    Text(&'a [u8]),
    Word(u32),
}

/// Source file names in the 360-byte TDM45 directory. Names describe the
/// source tables and must not be used as host paths.
pub fn catalog(mut data: &[u8]) -> Result<impl ExactSizeIterator<Item = &[u8]>> {
    let n = count(&mut data)?;
    let (records, tail) = data.as_chunks::<360>();
    ensure!(
        records.len() == n && tail.is_empty(),
        "invalid TDM45 directory length"
    );
    let name = |record: &'_ [u8; 360]| record.iter().position(|b| *b == 0);
    for record in records {
        ensure!(
            name(record).is_some_and(|n| n > 0),
            "invalid TDM45 source name"
        );
    }
    Ok(records
        .iter()
        .map(move |record| &record[..name(record).unwrap()]))
}

/// Visit cells in row-major order. Rows are packed without alignment or a
/// row count. The caller publishes its results only after the last full row.
pub fn visit<'a>(
    mut data: &'a [u8],
    mut cell: impl FnMut(usize, usize, Cell<'a>) -> Result<()>,
) -> Result<usize> {
    let columns = super::array::<4>(&mut data)?;
    ensure!(!columns.is_empty(), "empty TDM45 column list");
    for tag in columns {
        ensure!(
            matches!(u32::from_le_bytes(*tag), 1 | 2),
            "unknown TDM45 column type"
        );
    }
    let mut row = 0;
    while !data.is_empty() {
        for (col, tag) in columns.iter().enumerate() {
            let value = match u32::from_le_bytes(*tag) {
                1 => {
                    let n = data
                        .iter()
                        .position(|b| *b == 0)
                        .context("unterminated TDM45 field")?;
                    let (field, rest) = data.split_at(n);
                    data = &rest[1..];
                    Cell::Text(field)
                }
                2 => {
                    let bytes = data.split_off(..4).context("partial TDM45 word")?;
                    Cell::Word(u32::from_le_bytes(bytes.try_into()?))
                }
                _ => bail!("unknown TDM45 column type"),
            };
            cell(row, col, value)?;
        }
        row += 1;
    }
    Ok(row)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn packed_rows_and_empty_tables() -> Result<()> {
        let mut data: Vec<_> = [2u32, 1, 2]
            .into_iter()
            .flat_map(u32::to_le_bytes)
            .collect();
        assert_eq!(visit(&data, |_, _, _| Ok(()))?, 0);
        data.extend(b"\0\xff\xff\xff\xffx\0\x34\x12\0\0");
        let mut values = vec![];
        assert_eq!(
            visit(&data, |row, col, value| {
                values.push((row, col, value));
                Ok(())
            })?,
            2
        );
        assert_eq!(
            values,
            [
                (0, 0, Cell::Text(b"")),
                (0, 1, Cell::Word(u32::MAX)),
                (1, 0, Cell::Text(b"x")),
                (1, 1, Cell::Word(0x1234))
            ]
        );
        data.pop();
        assert!(visit(&data, |_, _, _| Ok(())).is_err());
        data[4] = 3;
        assert!(visit(&data[..12], |_, _, _| Ok(())).is_err());
        assert!(visit(&[0; 4], |_, _, _| Ok(())).is_err());
        Ok(())
    }
    #[test]
    fn catalog_uses_fixed_stride_and_stops_at_nul() -> Result<()> {
        let mut data = 2u32.to_le_bytes().to_vec();
        for name in [b"a.txt\0", b"b.cfg\0"] {
            data.extend(name);
            data.resize(data.len() + 360 - name.len(), 0xfd);
        }
        assert_eq!(catalog(&data)?.collect::<Vec<_>>(), [b"a.txt", b"b.cfg"]);
        data.pop();
        assert!(catalog(&data).is_err());
        Ok(())
    }
}

/// The Windows System.dat profile stores display dimensions in columns 11 and 12.
pub fn canvas(bytes: &[u8]) -> Result<[u32; 2]> {
    let mut size = [0; 2];
    let rows = visit(bytes, |_, column, cell| {
        if let (11..=12, Cell::Word(value)) = (column, cell) {
            size[column - 11] = value;
        }
        Ok(())
    })?;
    ensure!(
        rows == 1 && size.iter().all(|n| (1..=16384).contains(n)),
        "invalid NeXAS System.dat dimensions"
    );
    Ok(size)
}
