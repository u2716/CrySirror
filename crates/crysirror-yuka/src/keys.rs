// SPDX-License-Identifier: MPL-2.0
//! The host's buttons and its further letters in one set.
use crysirror_core::service::{buttons, extended_keys};

pub(crate) type Bits = u128;

const fn further(bit: u64) -> Bits {
    (bit as Bits) << 64
}
/// Joins the two sets a host reports.
pub(crate) fn join(plain: u64, more: u64) -> Bits {
    Bits::from(plain) | further(more)
}
pub(crate) const ALT: Bits = buttons::ALT as Bits;
pub(crate) const BACKSPACE: Bits = buttons::BACKSPACE as Bits;
pub(crate) const CTRL: Bits = buttons::CTRL as Bits;
pub(crate) const DELETE: Bits = buttons::DELETE as Bits;
pub(crate) const DOWN: Bits = buttons::DOWN as Bits;
pub(crate) const END: Bits = buttons::END as Bits;
pub(crate) const ENTER: Bits = buttons::ENTER as Bits;
pub(crate) const ESCAPE: Bits = buttons::ESCAPE as Bits;
pub(crate) const F1: Bits = buttons::F1 as Bits;
pub(crate) const HOME: Bits = buttons::HOME as Bits;
pub(crate) const INSERT: Bits = buttons::INSERT as Bits;
pub(crate) const KEY_0: Bits = buttons::KEY_0 as Bits;
pub(crate) const KEY_A: Bits = buttons::KEY_A as Bits;
pub(crate) const KEY_B: Bits = buttons::KEY_B as Bits;
pub(crate) const KEY_C: Bits = buttons::KEY_C as Bits;
pub(crate) const KEY_D: Bits = buttons::KEY_D as Bits;
pub(crate) const KEY_E: Bits = buttons::KEY_E as Bits;
pub(crate) const KEY_F: Bits = buttons::KEY_F as Bits;
pub(crate) const KEY_H: Bits = buttons::KEY_H as Bits;
pub(crate) const KEY_I: Bits = buttons::KEY_I as Bits;
pub(crate) const KEY_J: Bits = buttons::KEY_J as Bits;
pub(crate) const KEY_L: Bits = buttons::KEY_L as Bits;
pub(crate) const KEY_M: Bits = buttons::KEY_M as Bits;
pub(crate) const KEY_N: Bits = buttons::KEY_N as Bits;
pub(crate) const KEY_Q: Bits = buttons::KEY_Q as Bits;
pub(crate) const KEY_R: Bits = buttons::KEY_R as Bits;
pub(crate) const KEY_S: Bits = buttons::KEY_S as Bits;
pub(crate) const KEY_T: Bits = buttons::KEY_T as Bits;
pub(crate) const KEY_V: Bits = buttons::KEY_V as Bits;
pub(crate) const KEY_W: Bits = buttons::KEY_W as Bits;
pub(crate) const KEY_Z: Bits = buttons::KEY_Z as Bits;
pub(crate) const LEFT: Bits = buttons::LEFT as Bits;
pub(crate) const MOUSE_LEFT: Bits = buttons::MOUSE_LEFT as Bits;
pub(crate) const MOUSE_MIDDLE: Bits = buttons::MOUSE_MIDDLE as Bits;
pub(crate) const MOUSE_RIGHT: Bits = buttons::MOUSE_RIGHT as Bits;
pub(crate) const PAGE_DOWN: Bits = buttons::PAGE_DOWN as Bits;
pub(crate) const PAGE_UP: Bits = buttons::PAGE_UP as Bits;
pub(crate) const RIGHT: Bits = buttons::RIGHT as Bits;
pub(crate) const SHIFT: Bits = buttons::SHIFT as Bits;
pub(crate) const SPACE: Bits = buttons::SPACE as Bits;
pub(crate) const TAB: Bits = buttons::TAB as Bits;
pub(crate) const UP: Bits = buttons::UP as Bits;
pub(crate) const WHEEL_DOWN: Bits = buttons::WHEEL_DOWN as Bits;
pub(crate) const WHEEL_UP: Bits = buttons::WHEEL_UP as Bits;
pub(crate) const KEY_G: Bits = further(extended_keys::KEY_G);
pub(crate) const KEY_K: Bits = further(extended_keys::KEY_K);
pub(crate) const KEY_O: Bits = further(extended_keys::KEY_O);
pub(crate) const KEY_P: Bits = further(extended_keys::KEY_P);
pub(crate) const KEY_U: Bits = further(extended_keys::KEY_U);
pub(crate) const KEY_X: Bits = further(extended_keys::KEY_X);
pub(crate) const KEY_Y: Bits = further(extended_keys::KEY_Y);
