// SPDX-License-Identifier: MPL-2.0
//! 4071D0 reads delimited project fields. Each unsigned value is a sum of
//! chunks of at most 200. FA resets the accumulator and C9 ends a field.
use super::*;
use std::collections::BTreeMap;

#[derive(Debug, Default)]
pub(super) struct Settings {
    pub(super) size: Option<[u32; 2]>,
    pub(super) banks: Option<[u32; 2]>,
    pub(super) message: Option<[u32; 5]>,
}

fn parse(input: &[u8]) -> Result<Settings> {
    let data = input
        .strip_prefix(b"#")
        .and_then(|s| s.strip_suffix(b"\xc9\xfe\n"))
        .context("invalid project parameter delimiters")?;
    let mut values = BTreeMap::new();
    for field in data.split(|b| *b == 0xc9) {
        let Some(n) = field.iter().position(|b| *b == b':') else {
            continue;
        };
        let key = &field[..n];
        if !matches!(
            key,
            b"W" | b"H" | b"NV" | b"GV" | b"AL" | b"AT" | b"AR" | b"AB" | b"F"
        ) {
            continue;
        }
        let chunks = &field[n + 1..];
        if chunks.is_empty() {
            continue;
        }
        let mut value = 0u32;
        for &byte in chunks {
            match byte {
                0..=200 => {
                    value = value
                        .checked_add(u32::from(byte))
                        .context("project parameter overflow")?
                }
                250 => value = 0,
                _ => anyhow::bail!("invalid project parameter chunk"),
            }
        }
        ensure!(
            values.insert(key, value).is_none(),
            "duplicate Cyberworks parameter"
        );
    }
    let get = |key: &[u8]| values.get(key).copied();
    let w = get(b"W").context("missing project width")?;
    let h = get(b"H").context("missing project height")?;
    ensure!(
        (1..=16384).contains(&w) && (1..=16384).contains(&h),
        "invalid project canvas"
    );
    let message = match (get(b"AL"), get(b"AT"), get(b"AR"), get(b"AB"), get(b"F")) {
        (Some(l), Some(t), Some(r), Some(b), Some(f))
            if l < r && r <= w && t < b && b <= h && (1..=512).contains(&f) =>
        {
            Some([l, t, r - l, b - t, f])
        }
        _ => None,
    };
    // 42ECB0 uses NV (reset) followed by GV (retained), in that order.
    Ok(Settings {
        size: Some([w, h]),
        banks: get(b"NV").zip(get(b"GV")).map(|(n, g)| [n, g]),
        message,
    })
}

pub(super) fn load(dir: &SourcePath, names: &[String]) -> Result<Settings> {
    let Some(name) = find(names, "Arc00.dat") else {
        return Ok(Settings::default());
    };
    ensure_unique_volumes(names, &[name.as_str()])?;
    let path = dir.join(name).canonicalize()?;
    ensure!(
        path.starts_with(dir.canonicalize()?) && path.is_file(),
        "invalid project path"
    );
    let reader = SourceFile::open(path)?.into_reader();
    let cx = DecodeContext::new(ClientId(1));
    parse(&crysirror_formats_arc::cyberworks_project_parameters(
        reader.as_ref(),
        &cx,
    )?)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn window_and_variable_banks_are_not_interchangeable() -> Result<()> {
        let p=parse(b"#W:\xc8\x78\xc9H:\xc8\x28\xc9GV:\x09\xc9NV:\x05\xc9AT:\x64\xc9AL:\xfa\xc9AR:\xc8\xc9AB:\xb4\xc9F:\x0f\xc9\xfe\n")?;
        assert_eq!(p.size, Some([320, 240]));
        assert_eq!(p.banks, Some([5, 9]));
        assert_eq!(p.message, Some([0, 100, 200, 80, 15]));
        for bad in [
            b"#W:\x01\xc9H:\xfa\xc9\xfe\n".as_slice(),
            b"#W:\x01\xc9W:\x02\xc9H:\x02\xc9\xfe\n",
            b"#W:\x10\xc9H:\x05",
        ] {
            assert!(parse(bad).is_err());
        }
        Ok(())
    }
}
