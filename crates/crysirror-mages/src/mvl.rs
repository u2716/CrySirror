// SPDX-License-Identifier: MPL-2.0
//! Indexed MVL1 character and speaker portrait states. See Impacto's
//! character2d.cpp (MVL branch). The host mesh accepts normalized atlas UVs.
use crate::{
    bytes::{slice, u16, u32},
    draw::{Canvas, Draw, Paint, SCREEN, Texture, Vertex, rgb, with_opacity},
    engine::Engine,
    files::Mount,
    geometry::{Affine, vec2},
    vm::Flow,
};
use anyhow::{Context, Result, ensure};
use std::{collections::BTreeMap, sync::Arc};

pub(crate) struct Actor {
    file: u32,
    states: BTreeMap<u32, Arc<[Vertex]>>,
}
fn state_id(name: &[u8]) -> Result<u32> {
    let name = name.split(|b| *b == 0).next().unwrap_or_default();
    let digits = |s: &[u8]| -> Result<u32> {
        ensure!(
            s.len() == 2 && s.iter().all(u8::is_ascii_digit),
            "invalid MVL state"
        );
        Ok(u32::from(s[0] - b'0') * 10 + u32::from(s[1] - b'0'))
    };
    match name {
        [.., a, b, part @ (b'E' | b'L'), n @ b'1'..=b'9'] => {
            let tag = if *part == b'E' {
                0x30000000
            } else {
                0x40000000
            };
            Ok(tag | (digits(&[*a, *b])? << 8) | u32::from(*n - b'1'))
        }
        [.., a, b] => digits(&[*a, *b]),
        _ => anyhow::bail!("missing MVL state name"),
    }
}
impl Actor {
    fn read(file: u32, data: &[u8]) -> Result<Self> {
        ensure!(data.starts_with(b"MVL1"), "expected MVL1 character layout");
        let count = u32(data, 4)? as usize;
        let vertices = u32(data, 112)? as usize;
        let offset = u32(data, 116)? as usize;
        ensure!(count <= 4096 && vertices <= 65536, "MVL table bounds");
        let buffer = slice(data, offset, 20 * vertices)?;
        let mut states = BTreeMap::new();
        let mut remaining = 1_000_000usize;
        for header in slice(data, 120, count * 64)?.chunks_exact(64) {
            let n = u32(header, 0)? as usize;
            ensure!(n % 3 == 0 && n <= remaining, "MVL triangle count");
            remaining -= n;
            let indices = slice(data, u32(header, 4)? as usize, n * 2)?;
            let id = state_id(&header[8..40])?;
            let mut mesh = Vec::with_capacity(n);
            for i in (0..indices.len()).step_by(2) {
                let base = usize::from(u16(indices, i)?) * 20;
                let f = |k| -> Result<f32> {
                    let x = f32::from_bits(u32(buffer, base + k)?);
                    ensure!(x.is_finite() && x.abs() <= 65536., "invalid MVL coordinate");
                    Ok(x)
                };
                mesh.push(Vertex {
                    at: vec2(f(0)?, f(4)?),
                    source: vec2(f(12)?, f(16)?),
                    opacity: 1.,
                });
            }
            ensure!(
                states.insert(id, mesh.into()).is_none(),
                "duplicate MVL state"
            );
        }
        Ok(Self { file, states })
    }
}

impl Engine {
    pub(crate) fn actor(&mut self, portrait: bool, bits: i32, packed: Option<i32>) -> Result<Flow> {
        ensure!(
            bits > 0 && bits.count_ones() == 1,
            "invalid MVL buffer {bits}"
        );
        let slot = bits.trailing_zeros() as usize;
        ensure!(
            slot < if self.vm.external_wave { 16 } else { 8 },
            "MVL buffer out of bounds"
        );
        let key = (portrait, slot);
        let Some(packed) = packed else {
            self.actors.remove(&key);
            return Ok(Flow::Next);
        };
        let file = packed as u32 & 0xffff;
        let face = packed as u32 >> 16;
        if self.vm.external_wave {
            self.vars[5109 + slot * 40] = file as i32;
        }
        if face != 0 {
            self.vars[if portrait {
                5597 + slot * 5
            } else if self.vm.external_wave {
                5112 + 40 * slot
            } else {
                4944 + slot * 24
            }] = face as i32;
        }
        if self.actors.get(&key).is_some_and(|a| a.file == file) {
            return Ok(Flow::Next);
        }
        let mount = if portrait {
            Mount::Face
        } else {
            Mount::Character
        };
        self.actors.remove(&key);
        if !self.files.exists(mount, file + 1) {
            self.note(format!("missing {mount:?} MVL for {file}"));
            return Ok(Flow::Next);
        }
        let bytes = self.files.read(mount, file + 1)?;
        self.actors.insert(
            key,
            Actor::read(file, &bytes).with_context(|| format!("{mount:?} MVL {file}"))?,
        );
        Ok(Flow::Block)
    }
    pub(crate) fn draw_actors(&self, canvas: &mut Canvas, portrait: bool) {
        let wave = self.vm.external_wave;
        let origin = |i: usize| if wave { 5100 + i * 40 } else { 4932 + i * 24 };
        let mut order: Vec<_> = self
            .actors
            .iter()
            .filter_map(|(&(p, i), actor)| {
                (p == portrait
                    && self.vars.flag(if p {
                        3250 + i
                    } else if wave {
                        2410 + i
                    } else {
                        3214 + i
                    }))
                .then_some((i, actor))
            })
            .collect();
        order.sort_by_key(|(i, _)| self.vars[if wave { origin(*i) + 10 } else { 4928 + 24 * i }]);
        for (i, actor) in order {
            let base = origin(i);
            let v = |index: usize| self.vars[base + index];
            let face =
                self.vars[if portrait { 5597 + i * 5 } else { base + 12 }].clamp(1, 99) as u32;
            let transform = if portrait {
                Affine::translate(vec2(0., 720.)).after(Affine::scale(2. / 3., 2. / 3.))
            } else {
                Affine::scale(2. / 3., 2. / 3.)
                    .after(Affine::translate(vec2(v(0) as f32, v(1) as f32)))
                    .after(Affine::rotate(v(2), v(3), v(4)))
                    .after(Affine::scale(v(5) as f32 / 1000., v(6) as f32 / 1000.))
            };
            let color = if portrait {
                [1.; 4]
            } else {
                with_opacity(rgb(v(8) as u32), v(7).clamp(0, 256) as f32 / 256.)
            };
            // E1/L1 are the resting overlays. A face with no alternate
            // expression keeps its base overlay throughout the animation.
            let eye = self.scene.mouths.eye_frame(i);
            let mouth = if portrait {
                self.sounds.mouth(0).unwrap_or(0) as u32
            } else {
                self.scene.mouths.mouth(&self.vars, i).max(0) as u32
            };
            for (base, frame) in [
                (face, 0),
                (0x40000000 | (face << 8), mouth),
                (0x30000000 | (face << 8), eye),
            ] {
                let id = if actor.states.contains_key(&(base | frame)) {
                    base | frame
                } else {
                    base
                };
                if let Some(mesh) = actor.states.get(&id) {
                    canvas.push(Draw {
                        paint: Paint::Mesh(
                            Some(Texture::Mvl {
                                file: actor.file,
                                portrait,
                            }),
                            mesh.clone(),
                        ),
                        target: SCREEN,
                        transform,
                        color,
                        clip: None,
                        mask: None,
                    });
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn state_names_and_indexed_uvs() -> Result<()> {
        assert_eq!(state_id(b"TEST03L1")?, 0x40000300);
        assert_eq!(state_id(b"TEST03E2")?, 0x30000301);
        let mut b = vec![0u8; 184];
        b[..4].copy_from_slice(b"MVL1");
        for (at, n) in [(4, 1u32), (112, 3), (116, 190), (120, 3), (124, 184)] {
            b[at..at + 4].copy_from_slice(&n.to_le_bytes());
        }
        b[128..134].copy_from_slice(b"TEST03");
        b.extend([0, 0, 2, 0, 1, 0]);
        for pos in [0f32, 0.5, 1.] {
            for f in [pos * 64., -30., 0., pos, 0.5] {
                b.extend(f.to_le_bytes());
            }
        }
        let actor = Actor::read(0, &b)?;
        let triangles = &actor.states[&3];
        assert_eq!(triangles[1].at, vec2(64., -30.));
        assert_eq!(triangles[2].source, vec2(0.5, 0.5));
        b[186] = 3;
        assert!(Actor::read(0, &b).is_err());
        Ok(())
    }
}
