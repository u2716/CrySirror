// SPDX-License-Identifier: MPL-2.0
//! DirectX hierarchy for AGE 4.43B. Only the last animation set
//! drives track zero. Ticks are per mesh slot, shared by all its draws.
use super::*;
use glam::Quat;
use std::ops::Range;

#[derive(Default)]
struct Frame {
    parent: usize,
    name: String,
    local: Mat4,
    children: Vec<usize>,
    meshes: Vec<Range<usize>>,
}
#[derive(Default)]
struct Track {
    scale: Vec<(u32, Vec3)>,
    rotation: Vec<(u32, Quat)>,
    position: Vec<(u32, Vec3)>,
}
fn sample<T: Copy>(keys: &[(u32, T)], t: f64, identity: T, mix: impl FnOnce(T, T, f32) -> T) -> T {
    let i = keys.partition_point(|(k, _)| f64::from(*k) <= t);
    if i == 0 {
        return keys.first().map_or(identity, |v| v.1);
    }
    let (start, a) = keys[i - 1];
    let Some(&(end, b)) = keys.get(i) else {
        return a;
    };
    mix(
        a,
        b,
        ((t - f64::from(start)) / f64::from(end - start)) as f32,
    )
}
impl Track {
    fn at(&self, t: f64) -> Mat4 {
        let s = sample(&self.scale, t, Vec3::ONE, Vec3::lerp);
        let p = sample(&self.position, t, Vec3::ZERO, Vec3::lerp);
        let q = sample(&self.rotation, t, Quat::IDENTITY, |a, b, x| {
            // Raw quaternion keys do not take the shortest arc.
            let v = a * (1. - x) + b * x;
            if v.length_squared() > 0. {
                v.normalize()
            } else {
                a
            }
        });
        Mat4::from_scale_rotation_translation(s, q, p)
    }

    fn read(&mut self, t: &mut Tokens<'_>, duration: &mut u32) -> Result<()> {
        t.open()?;
        let kind = t.num::<u32>()?;
        for _ in 0..t.size()? {
            let tick = t.num::<u32>()?;
            *duration = (*duration).max(tick);
            match (kind, t.size()?) {
                (0, 4) => {
                    let w = t.scalar()?;
                    let v = t.vector()?;
                    let q = Quat::from_xyzw(v.x, v.y, v.z, w);
                    ensure!(q.length_squared() > 0., "null X rotation");
                    self.rotation.push((tick, q.normalize()));
                }
                (1, 3) => self.scale.push((tick, t.vector()?)),
                (2, 3) => self.position.push((tick, t.vector()?)),
                (3 | 4, 16) => {
                    let mut a = [0.; 16];
                    for x in &mut a {
                        *x = t.scalar()?;
                    }
                    let (s, mut q, p) = decompose(Mat4::from_cols_array(&a))?;
                    if self
                        .rotation
                        .last()
                        .is_some_and(|(_, prev)| prev.dot(q) < 0.)
                    {
                        q = -q;
                    }
                    self.scale.push((tick, s));
                    self.rotation.push((tick, q));
                    self.position.push((tick, p));
                }
                _ => bail!("unsupported AGE X key type {kind}"),
            }
        }
        t.end()
    }
}

// As in XMMatrixDecompose, complete a degenerate basis from its largest
// remaining scale and put a reflection on that axis.
fn decompose(m: Mat4) -> Result<(Vec3, Quat, Vec3)> {
    let mut axes = [
        m.x_axis.truncate(),
        m.y_axis.truncate(),
        m.z_axis.truncate(),
    ];
    let mut scale = axes.map(Vec3::length);
    let mut idx = [0, 1, 2];
    idx.sort_by(|&a, &b| scale[b].total_cmp(&scale[a]));
    let [a, b, c] = idx;
    let unit = [Vec3::X, Vec3::Y, Vec3::Z];
    if scale[a] < 1e-4 {
        axes[a] = unit[a];
    }
    axes[a] = axes[a].normalize();
    if scale[b] < 1e-4 {
        let k = (0..3)
            .min_by(|&i, &j| axes[a][i].abs().total_cmp(&axes[a][j].abs()))
            .unwrap();
        axes[b] = axes[a].cross(unit[k]);
    }
    axes[b] = axes[b].normalize();
    if scale[c] < 1e-4 {
        axes[c] = axes[a].cross(axes[b]);
    }
    axes[c] = axes[c].normalize();
    let det = axes[0].dot(axes[1].cross(axes[2]));
    ensure!((det.abs() - 1.).abs() < 0.01, "invalid X key basis");
    if det < 0. {
        axes[a] = -axes[a];
        scale[a] = -scale[a];
    }
    let q = Quat::from_mat3(&Mat3::from_cols(axes[0], axes[1], axes[2])).normalize();
    Ok((scale.into(), q, m.w_axis.truncate()))
}

pub(in crate::age::weather) struct Animation {
    frames: Vec<Frame>,
    tracks: BTreeMap<String, Track>,
    ticks: u32,
    period: u32,
}
impl Default for Animation {
    fn default() -> Self {
        Self {
            frames: vec![Frame::default()],
            tracks: Default::default(),
            ticks: 4800,
            period: 0,
        }
    }
}
impl Animation {
    pub(super) fn frame(&mut self, parent: usize, name: &str) -> Result<usize> {
        let i = self.frames.len();
        ensure!(i < 65536, "AGE X frame budget");
        self.frames.push(Frame {
            parent,
            name: name.to_owned(),
            ..Default::default()
        });
        self.frames[parent].children.push(i);
        Ok(i)
    }
    pub(super) fn matrix(&mut self, i: usize, m: Mat4) {
        self.frames[i].local = m;
    }
    pub(super) fn container(&mut self, i: usize, groups: Range<usize>) {
        self.frames[i].meshes.push(groups);
    }
    pub(super) fn rate(&mut self, ticks: u32) -> Result<()> {
        ensure!(ticks > 0, "invalid X tick rate");
        self.ticks = ticks;
        Ok(())
    }
    pub(super) fn set(&mut self, t: &mut Tokens<'_>) -> Result<()> {
        self.tracks.clear();
        self.period = 0;
        t.open()?;
        loop {
            match t.take()?.as_ref() {
                "}" => return Ok(()),
                "Animation" => {
                    t.open()?;
                    let mut name = None;
                    let mut track = Track::default();
                    loop {
                        match t.take()?.as_ref() {
                            "{" => {
                                name = Some(t.take()?.into_owned());
                                t.end()?;
                            }
                            "AnimationKey" => track.read(t, &mut self.period)?,
                            "}" => break,
                            _ => {
                                t.open()?;
                                t.end()?;
                            }
                        }
                    }
                    track.scale.sort_by_key(|v| v.0);
                    track.position.sort_by_key(|v| v.0);
                    track.rotation.sort_by_key(|v| v.0);
                    self.tracks
                        .insert(name.context("X animation with no frame")?, track);
                }
                _ => {
                    t.open()?;
                    t.end()?;
                }
            }
        }
    }
    pub(super) fn finish(&self, groups: &mut Vec<Group>) -> Result<()> {
        // Native walks siblings before children. For a frame with multiple
        // mesh containers it invokes the head container once per entry.
        fn walk(
            frames: &[Frame],
            siblings: &[usize],
            src: &[Group],
            dst: &mut Vec<Group>,
            count: &mut usize,
        ) -> Result<()> {
            for &id in siblings {
                let list = &frames[id].meshes;
                if let Some(head) = list.first() {
                    for _ in list {
                        for g in &src[head.clone()] {
                            *count += g.faces.len();
                            ensure!(*count <= MAX && dst.len() < 65536, "AGE X draw budget");
                            dst.push(g.clone());
                        }
                    }
                }
            }
            for &id in siblings.iter().rev() {
                walk(frames, &frames[id].children, src, dst, count)?;
            }
            Ok(())
        }
        let src = std::mem::take(groups);
        walk(&self.frames, &[0], &src, groups, &mut 0)
    }
    pub(in crate::age::weather) fn active(&self) -> bool {
        self.period > 0
    }
    pub(in crate::age::weather) fn pose(&self, ms: u64, world: Mat4) -> Result<Vec<Mat4>> {
        let t = if self.period == 0 {
            0.
        } else {
            (ms as f64 * f64::from(self.ticks) / 1000.) % f64::from(self.period)
        };
        let mut pose = Vec::with_capacity(self.frames.len());
        for (i, f) in self.frames.iter().enumerate() {
            let local = self.tracks.get(&f.name).map_or(f.local, |v| v.at(t));
            let base = if i == 0 { world } else { pose[f.parent] };
            let m = base * local;
            ensure!(m.is_finite(), "nonfinite AGE mesh transform");
            pose.push(m);
        }
        Ok(pose)
    }
}
