// SPDX-License-Identifier: MPL-2.0
//! The third version of the platform, whose scripts put figures into a room.
pub(crate) mod cells;
mod controls;
mod dust;
mod fades;
mod film;
mod flares;
mod hud;
pub(crate) mod machine;
mod model;
mod more;
mod roll;
mod scene;
mod shots;
mod snow;
mod system;
mod tunnel;
pub(crate) mod view;

/// The screen of every game of it that is known.
pub(crate) const SIZE: [u32; 2] = [1280, 720];
