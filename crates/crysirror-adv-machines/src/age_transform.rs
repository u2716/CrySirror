// SPDX-License-Identifier: MPL-2.0
//! SYS4 object and selected-range transform clocks.
use super::*;
use glam::{Mat4, Quat, Vec3, Vec4};

#[derive(Clone, Serialize, Deserialize)]
struct Track {
    start: Vec4,
    end: Vec4,
    delay: u32,
    duration: u32,
}
#[derive(Default, Clone, Serialize, Deserialize)]
pub(super) struct Motion {
    pub(super) anchor: Vec3,
    pub(super) z: f32,
    pub(super) reset_rotation: bool,
    pub(super) elapsed: u32,
    tracks: [Option<Track>; 3],
}
#[derive(Default, Serialize, Deserialize)]
pub(super) struct Range {
    first: i32,
    count: i32,
    pub(super) pose: Object,
}
fn inside(id: i32, first: i32, count: i32) -> bool {
    id >= first && i64::from(id) < i64::from(first) + i64::from(count)
}
impl Object {
    fn reset_pose(&mut self) {
        self.scale = [1.; 3];
        self.translate = [0.; 3];
        self.motion.reset_rotation = true;
    }
    fn current(&self, i: usize) -> Vec4 {
        match i {
            0 => Vec3::from(self.scale).extend(0.),
            1 => Vec4::from(self.rotation),
            _ => Vec3::from(self.translate).extend(0.),
        }
    }
    fn set_pose(&mut self, i: usize, value: Vec4) {
        match i {
            0 => self.scale = value.truncate().to_array(),
            1 => {
                self.rotation = value.to_array();
                self.motion.reset_rotation = false;
            }
            _ => self.translate = value.truncate().to_array(),
        }
    }
    pub(super) fn pending(&self) -> bool {
        self.cells.is_some() || self.motion.tracks.iter().any(Option::is_some)
    }
    pub(super) fn restart_motion(&mut self) {
        self.motion.elapsed = 0;
        for i in 0..3 {
            if let Some(track) = &self.motion.tracks[i] {
                self.set_pose(i, track.start);
            }
        }
    }
    pub(super) fn advance_motion(&mut self, dt: u32) -> bool {
        self.motion.elapsed = self.motion.elapsed.saturating_add(dt);
        let mut dirty = false;
        for i in 0..3 {
            let Some(track) = &self.motion.tracks[i] else {
                continue;
            };
            let Some(t) = self.motion.elapsed.checked_sub(track.delay) else {
                continue;
            };
            if t >= track.duration {
                self.set_pose(i, track.end);
                self.motion.tracks[i] = None;
            } else {
                self.set_pose(
                    i,
                    track
                        .start
                        .lerp(track.end, t as f32 / track.duration as f32),
                );
            }
            dirty = true;
        }
        dirty
    }
    fn affine(&self) -> Mat4 {
        let [x, y, z, angle] = self.rotation;
        let q = if !self.motion.reset_rotation
            && let Some(axis) = Vec3::new(x, y, z).try_normalize()
        {
            Quat::from_axis_angle(axis, angle.to_radians())
        } else {
            Quat::IDENTITY
        };
        let anchor = self.motion.anchor;
        let base =
            Mat4::from_scale_rotation_translation(self.scale.into(), q, self.translate.into());
        let sampled = if let Some(c) = &self.cycles {
            c.matrix() * base
        } else {
            base
        };
        Mat4::from_translation(anchor) * sampled * Mat4::from_translation(-anchor)
    }
    pub(super) fn draw_matrix(&self, id: i32, range: &Range) -> Option<[f32; 16]> {
        // Layer applies the destination rectangle origin outside local_matrix.
        // The selected range is in screen coordinates, not sprite coordinates.
        // V24 is a float vector on the object. Only the host destination
        // rectangle is integral. Keep its fractional remainder in the matrix
        // so that both local and range transforms see the same input as 21A.
        let point = Vec3::new(self.position[0], self.position[1], self.motion.z);
        let [x, y] = self.position.map(|v| v as i32);
        let pos = Vec3::new(x as f32, y as f32, 0.);
        let mut m = self.affine() * Mat4::from_translation(point);
        if inside(id, range.first, range.count) {
            m = range.pose.affine() * m;
        }
        let mut local = Mat4::from_translation(-pos) * m;
        if local.determinant() == 0. {
            // 1FD/21E can start or end at zero scale. A collapsed quad
            // contributes no fragments, but its object clock must keep
            // running. If only depth collapsed, complete the basis without
            // moving any point on the sprite's local z=0 plane.
            let normal = local.x_axis.truncate().cross(local.y_axis.truncate());
            local.z_axis = normal.try_normalize()?.extend(0.);
        }
        Some(local.to_cols_array())
    }
}
impl Range {
    pub(super) fn pending(&self) -> bool {
        self.pose.pending()
    }
    pub(super) fn tick(&mut self, dt: u32) -> bool {
        self.pose.advance_motion(dt)
    }
}
impl Script {
    fn vector_out(&self, s: &mut State, dst: Arg, value: f32) -> Result<()> {
        if matches!(dst.0, 3 | 9) {
            return s.put(self.key(dst, false)?, value as i32);
        }
        let k = self.float_key(dst)?;
        ensure!(
            s.floats.len() < 262144 || s.floats.contains_key(&k),
            "float bank capacity"
        );
        s.floats.insert(k, value.to_bits());
        Ok(())
    }
    pub(super) fn transform_op(&self, s: &mut State, op: u32, a: [Arg; 11]) -> Result<Output> {
        let n = |i: usize| self.num(s, a[i]);
        let vector = |start: usize, len: usize| -> Result<Vec4> {
            let mut v = Vec4::ZERO;
            for j in 0..len {
                v[j] = self.float(s, a[start + j])? as f32;
            }
            ensure!(v.is_finite(), "nonfinite transform");
            Ok(v)
        };
        if matches!(op, 0x218 | 0x21a | 0x226..=0x228) {
            let status = op >= 0x226;
            let id = n(usize::from(status))?;
            let Some(obj) = s.age.graphics.objects.get(&id) else {
                if status {
                    s.put(self.key(a[0], false)?, 1)?;
                }
                return Ok(Output::Continue);
            };
            let values = match op {
                0x218 => obj.motion.anchor.extend(0.),
                0x21a => Vec4::new(obj.position[0], obj.position[1], obj.motion.z, 0.),
                0x226 => {
                    let mut scale = Vec3::from(obj.scale).abs();
                    if obj.scale.iter().filter(|x| **x < 0.).count() % 2 != 0 {
                        let i = if scale.x >= scale.y && scale.x >= scale.z {
                            0
                        } else if scale.y >= scale.z {
                            1
                        } else {
                            2
                        };
                        scale[i] = -scale[i];
                    }
                    if self.bytes.starts_with(b"SYS4415") || self.bytes.starts_with(b"SYS4422") {
                        scale = scale.trunc();
                    }
                    (scale * 100.).extend(0.)
                }
                0x227 => obj.current(1),
                _ => obj.current(2),
            };
            if status {
                s.put(self.key(a[0], false)?, 0)?;
            }
            for i in 0..if op == 0x227 { 4 } else { 3 } {
                self.vector_out(s, a[1 + usize::from(status) + i], values[i])?;
            }
            return Ok(Output::Continue);
        }
        match op {
            0x229 => {
                let mut range = Range {
                    first: n(0)?,
                    count: n(1)?,
                    ..Default::default()
                };
                range.pose.motion.anchor = vector(2, 3)?.truncate();
                s.age.graphics.range = range;
            }
            0x253..=0x257 => {
                // 4.38D 494f20/495170/4952b0/495470. The range rotation
                // uses XYZ axis and degrees, just like the direct setter
                // 1FE. It is independent of the shared 229 range pose.
                ensure!(
                    &self.bytes[..7] >= b"SYS4438".as_slice(),
                    "AGE range transform {op:#x} requires SYS4438 or later"
                );
                let (first, count) = (n(0)?, n(1)?);
                let v = match op {
                    0x253 => Vec4::ZERO,
                    0x255 => vector(2, 4)?,
                    _ => vector(2, 3)?,
                };
                // Two lower bounds on the retained map. No creation for
                // holes and no wrapping the upper bound past i32::MAX.
                let end = i64::from(first) + i64::from(count);
                for (&id, o) in s.age.graphics.objects.range_mut(first..) {
                    if i64::from(id) >= end {
                        break;
                    }
                    match op {
                        0x253 => o.reset_pose(),
                        0x254 => o.set_pose(0, v / 100.),
                        0x255 => o.set_pose(1, v),
                        0x256 => o.set_pose(2, v),
                        _ => o.motion.anchor = v.truncate(),
                    }
                }
            }
            0x217 | 0x219 => {
                let id = n(0)?;
                let v = vector(1, 3)?.truncate();
                let o = s.age.graphics.get_object(id)?;
                if op == 0x217 {
                    o.motion.anchor = v;
                } else {
                    o.position = [v.x, v.y];
                    o.motion.z = v.z;
                }
            }
            _ => {
                let (id, channel, animated) = match op {
                    0x21e..=0x220 => (Some(n(0)?), op - 0x21e, true),
                    0x22a..=0x22c => (None, op - 0x22a, false),
                    0x22d..=0x22f => (None, op - 0x22d, true),
                    _ => unreachable!(),
                };
                let i = usize::from(id.is_some());
                let mut end = vector(
                    i + if animated { 2 } else { 0 },
                    if channel == 1 { 4 } else { 3 },
                )?;
                if channel == 0 {
                    end /= 100.;
                }
                let timing = if animated {
                    Some((n(i)?.max(0) as u32, n(i + 1)?.max(0) as u32))
                } else {
                    None
                };
                let obj = if let Some(id) = id {
                    s.age.graphics.get_object(id)?
                } else {
                    &mut s.age.graphics.range.pose
                };
                let ch = channel as usize;
                if let Some((delay, duration)) = timing {
                    let start = obj.current(ch);
                    obj.motion.tracks[ch] = Some(Track {
                        start,
                        end,
                        delay,
                        duration,
                    });
                    obj.restart_motion();
                    if let Some(t) = &mut obj.tween {
                        t.elapsed = 0;
                        obj.tint = t.start;
                    }
                    obj.advance_motion(0);
                } else {
                    obj.set_pose(ch, end);
                }
            }
        }
        s.scene.dirty = true;
        Ok(Output::Continue)
    }
}
impl Registry {
    pub(super) fn get_object(&mut self, id: i32) -> Result<&mut Object> {
        ensure!(
            self.objects.len() < 65536 || self.objects.contains_key(&id),
            "object budget"
        );
        Ok(self.objects.entry(id).or_default())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn op(s: &mut State, version: &[u8; 8], opcode: u32, args: &[(u32, u32)]) -> Result<()> {
        let len = 1 + 2 * args.len() as u32;
        let mut bytes = version.to_vec();
        for word in [0, 0, 0, 0, 0, 0, 28, 0, len, 0, len, 0, len, opcode] {
            bytes.extend(word.to_le_bytes());
        }
        for (k, v) in args {
            bytes.extend(k.to_le_bytes());
            bytes.extend(v.to_le_bytes());
        }
        s.pc = 0;
        Script::new(bytes)?.step(s)?;
        assert_eq!(s.pc, len);
        Ok(())
    }

    fn layer(s: &State, handle: u32) -> Result<([i32; 4], Mat4)> {
        let mut layers = crate::scene::Layers::new();
        s.age.decorate(
            &s.scene,
            &mut layers,
            &[(0, ("atlas".into(), [4, 4]))].into(),
        );
        let l = &layers[&handle];
        Ok((
            serde_json::from_value(l["rect"].clone())?,
            Mat4::from_cols_array(&serde_json::from_value(
                l["transform"]["local_matrix"].clone(),
            )?),
        ))
    }

    #[test]
    fn zero_scale_hides_only_the_degenerate_draw_and_keeps_motion() -> Result<()> {
        let mut s = State::default();
        let v = b"SYS4415 ";
        op(
            &mut s,
            v,
            0x1fb,
            &[19, 0, 0, 0, 4, 4, 20, 30].map(|x| (0, x)),
        )?;
        op(&mut s, v, 0x1fd, &[19, 0, 0, 100].map(|x| (0, x)))?;
        op(
            &mut s,
            v,
            0x21e,
            &[19, 0, 300, 50, 100, 100].map(|x| (0, x)),
        )?;
        let hidden = |s: &State| {
            let mut layers = crate::scene::Layers::new();
            s.age
                .draw_objects(&mut layers, &[(0, ("atlas".into(), [4, 4]))].into());
            !layers.contains_key(&19)
        };
        assert!(hidden(&s));
        let mut s: State = serde_json::from_slice(&serde_json::to_vec(&s)?)?;
        s.age.animate_objects(150);
        let m = layer(&s, 19)?.1;
        assert_eq!(m.x_axis.x, 0.25);
        assert_eq!(m.y_axis.y, 0.5);
        s.age.animate_objects(150);
        assert_eq!(layer(&s, 19)?.1.x_axis.x, 0.5);
        op(&mut s, v, 0x21e, &[19, 0, 300, 0, 0, 100].map(|x| (0, x)))?;
        s.age.animate_objects(300);
        assert!(hidden(&s));
        op(&mut s, v, 0x1fd, &[19, 100, 100, 0].map(|x| (0, x)))?;
        assert_eq!(layer(&s, 19)?.1, Mat4::IDENTITY);
        assert_eq!(s.age.graphics.objects[&19].scale, [1., 1., 0.]);
        Ok(())
    }

    #[test]
    fn range_axis_rotation_only_changes_existing_handles_and_is_queryable() -> Result<()> {
        let mut s = State::default();
        let ver = b"SYS4438 ";
        for id in [19, 20, 22, 23] {
            op(
                &mut s,
                ver,
                0x1fb,
                &[id, 0, 0, 0, 4, 4, 0, 0].map(|x| (0, x)),
            )?;
        }
        let args = [
            (0, 20),
            (0, 3),
            (0, 0),
            (0, 0),
            (0, 1),
            (1, 90.5_f32.to_bits()),
        ];
        assert!(op(&mut s, b"SYS4433 ", 0x255, &args).is_err());
        assert!(op(&mut s, ver, 0x255, &args[..5]).is_err());
        let mut bad = args;
        bad[5] = (1, f32::NAN.to_bits());
        assert!(op(&mut s, ver, 0x255, &bad).is_err());
        assert_eq!(layer(&s, 20)?.1, Mat4::IDENTITY);
        op(&mut s, ver, 0x255, &args)?;
        op(&mut s, ver, 0x255, &[19, 0, 0, 1, 0, 45].map(|v| (0, v)))?;
        let mut s: State = serde_json::from_slice(&serde_json::to_vec(&s)?)?;
        let expected = Mat4::from_rotation_z(90.5_f32.to_radians());
        for id in [19, 20, 22, 23] {
            let m = layer(&s, id)?.1;
            if id == 20 || id == 22 {
                assert!(m.abs_diff_eq(expected, 1e-5));
            } else {
                assert_eq!(m, Mat4::IDENTITY);
            }
        }
        let query = |s: &mut State, id| {
            op(
                s,
                ver,
                0x227,
                &[(3, 0), (0, id), (4, 1), (4, 2), (4, 3), (4, 4)],
            )
        };
        query(&mut s, 22)?;
        assert_eq!(s.ints[&0], 0);
        assert_eq!(s.floats[&3], 1.0_f32.to_bits());
        assert_eq!(s.floats[&4], 90.5_f32.to_bits());
        query(&mut s, 21)?;
        assert_eq!(s.ints[&0], 1);
        assert_eq!(s.floats[&4], 90.5_f32.to_bits());
        op(&mut s, ver, 0x253, &[(0, 20), (0, 1)])?;
        assert_eq!(layer(&s, 20)?.1, Mat4::IDENTITY);
        assert!(layer(&s, 22)?.1.abs_diff_eq(expected, 1e-5));
        Ok(())
    }

    #[test]
    fn position_vector_keeps_signed_subpixel_coordinates_through_projection() -> Result<()> {
        let mut s = State::default();
        let ver = b"SYS4433 ";
        op(
            &mut s,
            ver,
            0x1fb,
            &[9, 0, 0, 0, 4, 4, 10, 20].map(|v| (0, v)),
        )?;
        let float = |f: f32| (1, f.to_bits());
        op(
            &mut s,
            ver,
            0x219,
            &[(0, 9), float(3.25), float(-2.75), float(1.5)],
        )?;
        op(&mut s, ver, 0x1fd, &[(0, 9), (0, 200), (0, 200), (0, 100)])?;
        let mut s: State = serde_json::from_slice(&serde_json::to_vec(&s)?)?;
        op(&mut s, ver, 0x21a, &[(0, 9), (4, 1), (4, 2), (4, 3)])?;
        assert_eq!(
            [1, 2, 3].map(|i| f32::from_bits(s.floats[&i])),
            [3.25, -2.75, 1.5]
        );
        op(&mut s, ver, 0x21a, &[(0, 9), (3, 1), (3, 2), (3, 3)])?;
        assert_eq!([1, 2, 3].map(|i| s.ints[&i]), [3, -2, 1]);
        let ([x, y, _, _], m) = layer(&s, 9)?;
        let projected = m.transform_point3(Vec3::ZERO) + Vec3::new(x as f32, y as f32, 0.);
        assert_eq!(projected, Vec3::new(6.5, -5.5, 1.5));
        op(
            &mut s,
            ver,
            0x1fb,
            &[9, 0, 0, 0, 4, 4, 10, 20].map(|v| (0, v)),
        )?;
        op(&mut s, ver, 0x21a, &[(0, 9), (4, 1), (4, 2), (4, 3)])?;
        assert_eq!([1, 2].map(|i| f32::from_bits(s.floats[&i])), [10., 20.]);
        Ok(())
    }
}
