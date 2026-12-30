// SPDX-License-Identifier: MPL-2.0
//! Reads out of a package what the launcher has to know.
use anyhow::{Context, Result};
use crysirror_core::{service::AssetReader, state::ClientId};
use crysirror_resource::{DecodeContext, io::read_all};
use std::sync::Arc;

/// Package format of the first two generations.
pub const FORMAT: &str = "comicmaker/icm95";
/// Script in a package of them.
pub const SCRIPT: &str = "Comic.csf";

/// Package format of the third generation, also behind a program.
pub const THIRD_FORMAT: &str = "comicmaker/cm3";
/// Script in a package of it.
pub const THIRD_SCRIPT: &str = "comic.cf3";
/// Script with the menus in its library.
pub const LIBRARY: &str = "system.cf3";
/// Reads the library out of the program that installs the runtime.
pub const INSTALLER_FORMAT: &str = "comicmaker/runtime";

/// A script or another file of a package.
pub fn file(archive: Arc<dyn AssetReader>, format: &str, name: &str) -> Result<Option<Vec<u8>>> {
    let format = crysirror_formats_arc::legacy_archive(format).context("no Comic Maker decoder")?;
    let cx = DecodeContext::new(ClientId(1));
    let files = format.open(archive, &cx)?;
    let Some(entry) = files.entries().iter().find(|entry| entry.path.eq_ignore_ascii_case(name)) else {
        return Ok(None);
    };
    Ok(Some(read_all(files.open(entry.id, &cx)?.as_ref(), 64 << 20)?))
}
