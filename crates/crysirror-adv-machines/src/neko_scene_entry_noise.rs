// SPDX-License-Identifier: MPL-2.0
//! 2017 CZyamizyami1/2MotionTexture. Native PS 1.4 path (5B76DA,
//! 5B8379). The displacement image belongs to the sprite, not the screen.
use super::*;
use crate::neko::fx::Random;
use crysirror_core::service::HostServices;

#[derive(Default, Serialize, Deserialize)]
pub(super) struct Maps {
    // Two separate function statics at 1011808 and 1010DE8.
    streams: [Option<Random>; 2],
    // Host names never form part of a serialized entry.
    #[serde(skip)]
    live: BTreeSet<String>,
    #[serde(skip)]
    previous: BTreeSet<String>,
    #[serde(skip)]
    frozen: BTreeSet<String>,
}

#[derive(Serialize, Deserialize)]
pub(super) struct Frame {
    pub(super) tick: u32,
    // Rebuild the current texture from its initial MT state on load,
    // without consuming the stream a second time.
    start: Random,
    #[serde(skip)]
    path: Option<String>,
}

impl Clone for Frame {
    fn clone(&self) -> Self {
        Self {
            tick: self.tick,
            start: Random(self.start.0.clone()),
            path: self.path.clone(),
        }
    }
}

// 5B7811..5B7911 and 5B84AD..5B85B0. Both textures are source width
// by 256. A row starts inside a random descending run. Zero radius
// emits one neutral texel and does not consume the initial skip.
fn displacement(width: usize, axis: usize, phase: i32, rng: &mut Random) -> Vec<u8> {
    let choices = ((256 - phase) * 127) >> (8 + axis);
    let mut rgba = vec![128; width * 256 * 4];
    if choices == 0 {
        return rgba;
    }
    for row in rgba.chunks_exact_mut(width * 4) {
        let mut skip = rng.0.signed_remainder(choices);
        let mut x = 0;
        while x < width {
            let radius = rng.0.signed_remainder(choices);
            if radius == 0 {
                x += 1;
                continue;
            }
            for value in (-radius..=radius).rev() {
                if x == width {
                    break;
                }
                if skip > 0 {
                    skip -= 1;
                } else {
                    row[4 * x + axis] = (128 + value) as u8;
                    x += 1;
                }
            }
        }
    }
    rgba
}

impl Entry {
    fn prepare_map(
        &mut self,
        h: &mut dyn HostServices,
        client: ClientId,
        slot: u32,
        maps: &mut Maps,
    ) -> Result<()> {
        if self.selector < 42 {
            return Ok(());
        }
        let phase = self.phase(256);
        // 5B7561, 5B75E8 and their counterparts: hidden, then a
        // displaced image at full tint, finally ordinary texture drawing.
        if !(1..255).contains(&phase) {
            self.map = None;
            return Ok(());
        }
        let [w, height] = self.size.context("unsized Neko displacement source")?;
        ensure!(
            (1..=16384).contains(&w) && (1..=16384).contains(&height),
            "invalid Neko displacement dimensions"
        );
        let axis = (self.selector - 42) as usize;
        let stream = maps.streams[axis].get_or_insert_with(Random::default);
        let saved = self.map.as_ref().filter(|m| m.tick == self.elapsed);
        if let Some(path) = saved.and_then(|m| m.path.as_ref()) {
            maps.live.insert(path.clone());
            return Ok(());
        }
        let mut next = Random(saved.map_or(&*stream, |m| &m.start).0.clone());
        let rgba = displacement(w as usize, axis, phase, &mut next);
        let path = h.upload_rgba_lease(client, 0x54600000 + slot, w as u32, 256, rgba.into())?;
        let path = path.relative().to_owned();
        maps.live.insert(path.clone());
        // Publish the frame and advance the RNG only after a successful upload.
        if let Some(frame) = self.map.as_mut().filter(|m| m.tick == self.elapsed) {
            frame.path = Some(path);
        } else {
            self.map = Some(Frame {
                tick: self.elapsed,
                start: std::mem::replace(stream, next),
                path: Some(path),
            });
        }
        Ok(())
    }

    pub(super) fn apply_map(&self, layer: &mut serde_json::Value) {
        if !(1..255).contains(&self.phase(256)) {
            return;
        }
        let Some(frame) = self.map.as_ref().filter(|m| m.tick == self.elapsed) else {
            return;
        };
        let (Some(path), Some([w, h])) = (&frame.path, self.size) else {
            return;
        };
        // 5B7B8A..5B7C4B / 5B882F..5B88E9: PS input 1 transposes
        // the axes for version 2. Input 0 covers the entire texture.
        let axis = (self.selector - 42) as usize;
        let n = [w, h][axis] as f32;
        let params = [100. / n, [h, w][axis] as f32 / 256., axis as f32, 0.];
        layer.as_object_mut().unwrap().remove("uv");
        layer["filter"] = json!({"program":{
            "glsl":PROGRAM, "params":params.map(f32::to_bits),
            "images":[path],"nearest":true
        }});
    }
}

// 5B735B binds the shader at 686FD0. The native two-stage sampler
// wraps the noise coordinate, scales signed RG by 100 / axis length,
// then clamps dependent reads to the source. Layer programs return
// premultiplied samples, so recover the original bytes before bx2.
const PROGRAM: &str = r#"
varying vec2 vTextureCoord;
uniform sampler2D uSampler;
uniform sampler2D uDisplacement;
uniform vec4 motion;
void main() {
    vec2 uv = vTextureCoord;
    vec2 address = motion.z > 0.5 ? uv.yx : uv;
    address.y = fract(address.y * motion.y);
    vec4 noiseTexel = texture2D(uDisplacement, address);
    vec2 bytes = floor(noiseTexel.rg * (255.0 / noiseTexel.a) + 0.5);
    vec2 p = uv + (bytes * (2.0 / 255.0) - vec2(1.0)) * motion.x;
    gl_FragColor = texture2D(uSampler, clamp(p, vec2(0.0), vec2(1.0)));
}
"#;

impl ContextState {
    pub(crate) fn prepare_entry_maps(
        &mut self,
        h: &mut dyn HostServices,
        client: ClientId,
        retire: &mut Vec<String>,
        scene: &Scene,
    ) -> Result<()> {
        let entries = &mut self.actions.entries;
        let maps = &mut entries.maps;
        let previous = std::mem::take(&mut maps.live);
        let current = entries
            .effects
            .iter_mut()
            .map(|(&id, effect)| (id as u32, effect));
        let staged = self
            .actions
            .bust
            .iter_mut()
            .flat_map(|b| b.old_entries.iter_mut())
            .map(|(&id, effect)| (0x20000 + id as u32, effect));
        for (slot, effect) in current.chain(staged) {
            if let Err(err) = effect.prepare_map(h, client, slot, maps) {
                maps.live.extend(previous);
                return Err(err);
            }
        }
        // media_transition can capture either the previously submitted
        // layers or a freshly activated one. Keep both sets over the
        // boundary, but do not retain each subsequent frame of the effect.
        let mut stale = std::mem::replace(&mut maps.previous, previous);
        if let Some((_, 0)) = scene.neko_screen_phase() {
            maps.frozen.append(&mut stale);
            maps.frozen.extend(maps.previous.iter().cloned());
        } else if scene.neko_screen_phase().is_none() {
            stale.append(&mut maps.frozen);
        }
        retire.extend(stale.into_iter().filter(|p| {
            !maps.live.contains(p) && !maps.previous.contains(p) && !maps.frozen.contains(p)
        }));
        Ok(())
    }

    pub(crate) fn frozen_entry_maps(&self) -> bool {
        !self.actions.entries.maps.frozen.is_empty()
    }

    pub(crate) fn discard_entry_maps(&mut self, retire: &mut Vec<String>) {
        let maps = &mut self.actions.entries.maps;
        maps.live.append(&mut maps.previous);
        maps.live.append(&mut maps.frozen);
        retire.extend(std::mem::take(&mut maps.live));
    }
}
