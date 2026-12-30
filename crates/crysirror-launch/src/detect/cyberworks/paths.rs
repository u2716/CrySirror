// SPDX-License-Identifier: MPL-2.0
//! The h0 and i0 records are relative file names, not embedded media.
//! Their indices are independent of the archive file IDs and one another.
use super::*;
use crysirror_resource::{io::read_exact_at, text_stream::decode_shift_jis};
use std::collections::BTreeMap;

#[derive(Default)]
pub(super) struct Paths {
    pub(super) music: Vec<String>,
    pub(super) movies: Vec<String>,
}

fn relative(bytes: &[u8]) -> Result<String> {
    let bytes = bytes.strip_suffix(&[0]).unwrap_or(bytes);
    // Decode before splitting: 0x5c can be the trail byte of a CP932 character.
    let name = decode_shift_jis(bytes, 1024)?.replace('\\', "/");
    ensure!(
        !name.contains(':')
            && !name.chars().any(char::is_control)
            && name.split('/').count() <= 16
            && name
                .split('/')
                .all(|s| !s.is_empty() && !matches!(s, "." | "..") && !s.ends_with([' ', '.'])),
        "invalid Cyberworks external media path"
    );
    Ok(name)
}

fn actual_name(
    root: &SourcePath,
    cache: &mut BTreeMap<String, Vec<String>>,
    name: &str,
) -> Result<String> {
    let mut prefix = String::new();
    let mut path = root.clone();
    for part in name.split('/') {
        let entries = match cache.entry(prefix.clone()) {
            std::collections::btree_map::Entry::Occupied(e) => e.into_mut(),
            std::collections::btree_map::Entry::Vacant(e) => e.insert(listing(&path)?),
        };
        let Some(found) = find(entries, part) else {
            // Retain the slot even for optional files absent from a partial install.
            return Ok(name.to_owned());
        };
        ensure_unique_volumes(entries, &[found.as_str()])?;
        path = path.join(found).canonicalize()?;
        ensure!(
            path.starts_with(root),
            "external media leaves the game directory"
        );
        if !prefix.is_empty() {
            prefix.push('/');
        }
        prefix.push_str(found);
    }
    ensure!(path.is_file(), "expected an external media file");
    Ok(prefix)
}

pub(super) fn survey_paths(dir: &SourcePath, names: &[String]) -> Result<Paths> {
    let mut result = Paths::default();
    let Some(index) = find(names, "Arc03.dat") else {
        return Ok(result);
    };
    let Some(parts) = parts(names, "Arc06.dat") else {
        return Ok(result);
    };
    let root = dir.canonicalize()?;
    let open = |name: &str| -> Result<Arc<dyn AssetReader>> {
        ensure_unique_volumes(names, &[name])?;
        let path = root.join(name).canonicalize()?;
        ensure!(
            path.starts_with(&root) && path.is_file(),
            "invalid media volume"
        );
        Ok(SourceFile::open(path)?.into_reader())
    };
    let cx = DecodeContext::new(ClientId(1));
    let rows = crysirror_formats_arc::cyberworks_path_entries(open(index)?.as_ref(), &cx)?;
    ensure!(rows.len() <= 4096, "too many external media records");
    let mut sources = BTreeMap::new();
    let mut cache = BTreeMap::new();
    for row in rows {
        // A broken cue cannot change another cue's index or redirect it
        // to a packed member. Only the selected slot reports a missing path.
        let path = (|| -> Result<String> {
            ensure!(
                (1..=1024).contains(&row.size) && (1..=2048).contains(&row.stored_size),
                "invalid Cyberworks path record size"
            );
            let source = match sources.entry(row.volume) {
                std::collections::btree_map::Entry::Occupied(e) => e.into_mut(),
                std::collections::btree_map::Entry::Vacant(e) => e.insert(open(
                    parts
                        .get(row.volume as usize)
                        .context("missing path volume")?,
                )?),
            };
            let mut bytes = vec![0; row.stored_size as usize];
            read_exact_at(source.as_ref(), row.offset, &mut bytes)?;
            if row.size != row.stored_size {
                bytes = crysirror_resource::lzss::decompress_exact_12_4(&bytes, row.size as usize)?;
            }
            actual_name(&root, &mut cache, &relative(&bytes)?)
        })()
        .unwrap_or_else(|error| {
            log::warn!(
                "unavailable Cyberworks media path at {}: {error:#}",
                row.offset
            );
            String::new()
        });
        match &row.kind {
            b"h0" => result.music.push(path),
            b"i0" => result.movies.push(path),
            _ => anyhow::bail!("unexpected Cyberworks path record"),
        }
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn media_paths_are_relative_cp932() -> Result<()> {
        assert_eq!(relative(b"Media\\Op.mpg\0")?, "Media/Op.mpg");
        assert_eq!(relative(b"\x83\x5c\\001.WMA")?, "ソ/001.WMA");
        for bad in [
            b"../track".as_slice(),
            b"a\\..\\b",
            b"C:track",
            b"//share",
            b"a\0b",
            b"a/./b",
            b"folder/.. /b",
            b"",
            b"a//b",
            b"\x81",
        ] {
            assert!(relative(bad).is_err());
        }
        Ok(())
    }
}
