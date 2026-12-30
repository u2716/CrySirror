// SPDX-License-Identifier: MPL-2.0
//! Reads out of a program what its scripts are locked with.
use crate::script::{Identity, Script, decode};
use anyhow::{Context, Result};
use crysirror_core::{service::AssetReader, state::ClientId};
use crysirror_resource::{DecodeContext, io::read_all};
use std::sync::Arc;

/// Archive format of the shared decoders.
pub const FORMAT: &str = "azsystem/arc";

/// Archive format of the second generation.
pub const SECOND: &str = "azsystem/arc2";

/// What the `sysenv.tbl` in a `system.arc` of the second generation says, or
/// nothing when the archive is none.
pub fn environment(archive: Arc<dyn AssetReader>) -> Result<Option<crate::SecondConfig>> {
    let format = crysirror_formats_arc::legacy_archive(SECOND).context("no AZ System decoder")?;
    let cx = DecodeContext::new(ClientId(1));
    let Ok(files) = format.open(archive, &cx) else { return Ok(None) };
    let Some(entry) = files.entries().iter().find(|entry| entry.path.eq_ignore_ascii_case("sysenv.tbl")) else {
        return Ok(None);
    };
    let packed = read_all(files.open(entry.id, &cx)?.as_ref(), 1 << 20)?;
    let mut table = vec![];
    std::io::Read::read_to_end(
        &mut std::io::Read::take(flate2::read::ZlibDecoder::new(&packed[..]), 1 << 20),
        &mut table,
    )?;
    crate::SecondConfig::parse(&table).map(Some)
}

/// The smallest script of an archive of them, or nothing when it is not one.
pub fn script(archive: Arc<dyn AssetReader>) -> Result<Option<Vec<u8>>> {
    let format = crysirror_formats_arc::legacy_archive(FORMAT).context("no AZ System decoder")?;
    let cx = DecodeContext::new(ClientId(1));
    let files = format.open(archive, &cx)?;
    let mut scripts = vec![];
    for entry in files.entries() {
        if entry.path.to_ascii_lowercase().ends_with(".asb") {
            scripts.push((entry.size, entry.id));
        }
    }
    let Some((_, smallest)) = scripts.into_iter().min() else { return Ok(None) };
    Ok(Some(read_all(files.open(smallest, &cx)?.as_ref(), 16 << 20)?))
}

/// The company, title and address of a program that open a script.
pub fn identify(program: &[u8], script: &[u8]) -> Option<Identity> {
    let texts: Vec<&[u8]> = program.split(|byte| *byte == 0).filter(|text| (2..96).contains(&text.len())).collect();
    let starts = texts.iter().enumerate().filter_map(|(i, text)| {
        let at = text.windows(7).position(|part| part == b"http://")?;
        Some((i, decode(&text[at..])))
    });
    for (i, url) in starts {
        let near = &texts[i.saturating_sub(4)..texts.len().min(i + 5)];
        for company in near.iter().filter(|text| !text.windows(7).any(|part| part == b"http://")) {
            for title in texts.iter().filter(|text| text.iter().all(|byte| *byte >= 0x20)) {
                let identity = Identity { company: decode(company), title: decode(title), url: url.clone() };
                if Script::open(script, identity.key()).is_ok() {
                    return Some(identity);
                }
            }
        }
    }
    None
}
