// SPDX-License-Identifier: MPL-2.0 AND MIT
//! ShiinaRio: the SCN interpreter, the WARC archives and their adapter to the
//! shared services.

pub mod adapter;
pub mod archive;
pub mod audio;
pub mod bridge;
mod devices;
pub mod fonts;
pub mod setup;
pub mod vm;

pub use adapter::{Config, register};

pub const ENGINE_ID: &str = "shiinario";
