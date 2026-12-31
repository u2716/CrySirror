// SPDX-License-Identifier: MPL-2.0
//! 2017 CTransChangeBustUpInfo focus control. The portrait's own texture
//! is filtered before the world transform. No pixels of the backdrop or
//! of other portraits belong to the kernel.
use super::*;

#[derive(Clone, Serialize, Deserialize)]
pub(super) struct Blur {
    amount: u8,
    half: [u32; 2],
}

impl Blur {
    pub(super) fn new(sp: &Sprite, amount: i32) -> Result<Self> {
        // 4E3D1E uses the field before the enable, 4EA5CA and
        // 506DF3 clamp it to one byte. 507A15 halves each extent.
        let size = sp.size.context("unsized Neko portrait")?;
        ensure!(
            size.iter().all(|&n| (2..=16384).contains(&n)),
            "unsupported Neko blur dimensions"
        );
        Ok(Self {
            amount: amount.clamp(0, 255) as u8,
            half: size.map(|n| n as u32 / 2),
        })
    }

    fn filtered(&self, mut paint: serde_json::Value) -> serde_json::Value {
        // 507A87..507B12 reduces first, then runs 5BA8A0 and
        // 5BB03C. 69D4D8 = 1/256, 69CDE0 = 48, 69C7D8 = 3.
        let [w, h] = self.half;
        let sigma = f32::from(self.amount) * (48.0 / 256.0);
        let radius = (3.0 * sigma).trunc();
        for direction in [None, Some([1. / w as f32, 0.]), Some([0., 1. / h as f32])] {
            let mut pass = json!({"id":1,"rect":[0,0,w,h],"paint":paint,"blend":"opaque"});
            if let Some([dx, dy]) = direction {
                let params = [dx, dy, sigma, radius].map(f32::to_bits);
                pass["filter"] = json!({"program":{"glsl":GAUSS,"params":params,"nearest":true}});
            }
            paint = json!({"kind":"snapshot","size":self.half,"layers":[pass]});
        }
        paint
    }
}

// The screen blur in layer::filters forces alpha to one. Here we need
// all four channels. 5BB482..5BB4C4 normalizes a symmetric finite kernel.
const GAUSS: &str = r#"
varying vec2 vTextureCoord;
uniform sampler2D uSampler;
uniform vec4 kernel;
void main() {
    vec4 sum = texture2D(uSampler, vTextureCoord);
    float total = 1.0;
    for (int i = 1; i <= 143; ++i) {
        float distancePx = float(i);
        if (distancePx > kernel.w) break;
        float weight = exp(-distancePx * distancePx / (2.0 * kernel.z * kernel.z));
        vec2 delta = kernel.xy * distancePx;
        vec2 low = kernel.xy * 0.5;
        vec2 high = vec2(1.0) - low;
        sum += weight * (texture2D(uSampler, clamp(vTextureCoord - delta, low, high))
                        + texture2D(uSampler, clamp(vTextureCoord + delta, low, high)));
        total += 2.0 * weight;
    }
    gl_FragColor = sum / total;
}
"#;

pub(super) fn valid(blur: &BTreeMap<i32, Blur>) -> bool {
    blur.iter().all(|(&id, b)| {
        is_bust_slot(id) && b.amount != 0 && b.half.iter().all(|&n| (1..=8192).contains(&n))
    })
}

pub(super) fn apply(blur: &BTreeMap<i32, Blur>, layers: &mut Layers) {
    for (&id, b) in blur {
        if let Some(layer) = layers.get_mut(&(100002 + id as u32)) {
            let paint = layer["paint"].take();
            layer["paint"] = b.filtered(paint);
        }
    }
}

impl Actions {
    pub(super) fn draw_portraits(&self, layers: &mut Layers) {
        for (&handle, layer) in layers.range_mut(165538..170002) {
            if let Some(alpha) = layer["paint"]["tint"][3].as_u64() {
                layer["paint"]["tint"][3] =
                    json!(self.entry_alpha(handle as i32 - 100002, alpha as u8));
            }
        }
        apply(&self.blur, layers);
    }
}
