// SPDX-License-Identifier: MPL-2.0
//! Align both ends on the device grid before returning to local coordinates.
//! Rounding widths separately produces a seam between adjacent elements.
use super::{R, host};
use glam::{Mat2, Mat4, Vec2};

pub(crate) fn align([x, y, w, h]: [f32; 4], matrix: Mat4) -> R<([f32; 4], [i32; 2])> {
    // Match draw::to_screen on the GUI's z=0 plane. The depth axis can be
    // collapsed even when the mapping from GUI to device pixels is invertible.
    let axes = Mat2::from_cols(
        matrix.x_axis.truncate().truncate(),
        matrix.y_axis.truncate().truncate(),
    );
    let translation = matrix.w_axis.truncate().truncate();
    let det = axes.determinant();
    if !det.is_finite() || det == 0. {
        return Err(host("cannot align a singular pixel transform"));
    }
    let snap = |p: Vec2| (axes * p + translation).round();
    let start = snap(Vec2::new(x, y));
    let extent = snap(Vec2::new(x + w, y + h)) - start;
    let inverse = axes.inverse();
    let origin = inverse * (start - translation);
    let size = inverse * extent;
    if !origin.is_finite() || !size.is_finite() {
        return Err(host("non-finite pixel-aligned rectangle"));
    }
    Ok((
        [origin.x, origin.y, size.x, size.y],
        [extent.x.abs() as i32, extent.y.abs() as i32],
    ))
}
