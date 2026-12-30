// SPDX-License-Identifier: MPL-2.0
//! The later generation of the engine: ASB scripts of 119 instructions for
//! the story, Squirrel scripts for every screen, and one program for all
//! titles. What a title is comes from its `sysenv.tbl`.
mod adv;
mod block;
mod film;
mod flip;
mod log;
mod natives;
mod object;
mod player;
mod scene;
mod script;
mod slots;
mod sound;
mod text;
mod world;

pub(crate) use player::Vm;

/// A title of this generation, as its `sysenv.tbl` describes it.
#[derive(Clone, Debug, serde::Deserialize, serde::Serialize)]
pub struct Config {
    pub title: String,
    pub size: [i32; 2],
    /// The Squirrel script of the first screen.
    pub start: String,
    /// The folder of saves.
    pub save: String,
    pub url: String,
    /// Folders to look for files in, first ones first.
    pub roots: Vec<String>,
}

impl Config {
    /// Reads an unpacked `sysenv.tbl`. The roots are its archives.
    pub fn parse(data: &[u8]) -> anyhow::Result<Self> {
        use anyhow::{Context, ensure};
        let word = |at: usize| -> anyhow::Result<i32> {
            let bytes = data.get(at..at + 4).context("truncated sysenv.tbl")?;
            Ok(i32::from_le_bytes(bytes.try_into()?))
        };
        let text = |at: usize, size: usize| -> anyhow::Result<String> {
            let bytes = data.get(at..at + size).context("truncated sysenv.tbl")?;
            let end = bytes.iter().position(|b| *b == 0).unwrap_or(size);
            Ok(encoding_rs::SHIFT_JIS.decode(&bytes[..end]).0.into_owned())
        };
        let size = [word(0x10)?, word(0x14)?];
        ensure!(size.iter().all(|n| (16..=8192).contains(n)), "sysenv.tbl has no screen size");
        let count = word(0x2e0)?;
        ensure!((0..=100).contains(&count), "sysenv.tbl has too many archives");
        let roots = (0..count as usize).map(|n| text(0x2e4 + 66 * n, 66)).collect::<anyhow::Result<Vec<_>>>()?;
        let start = text(0x260, 64)?;
        ensure!(start.to_ascii_lowercase().ends_with(".nut"), "sysenv.tbl has no first script");
        Ok(Self { title: text(0x9c, 128)?, size, start, save: text(0x2a0, 64)?, url: text(0x1dc, 128)?, roots })
    }
}
