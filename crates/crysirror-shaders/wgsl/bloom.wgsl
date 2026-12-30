// SPDX-License-Identifier: MPL-2.0
// ---- Bloom (dual filter: 13-tap downsample, 9-tap tent upsample) ----
struct BloomStep {
    // xy: source texel size, z: 1 on the first (thresholded) downsample
    params: vec4<f32>,
    filter_params: vec4<f32>,
};
@group(0) @binding(0) var<uniform> bloom_step: BloomStep;
@group(0) @binding(1) var bloom_src: texture_2d<f32>;
@group(0) @binding(2) var bloom_sampler: sampler;

// Apply the soft knee to each bilinear sample in the camera exposure
// domain. Store scene-linear colour times its Karis weight, plus that
// weight, so each overlapping 2x2 group normalizes independently.
fn highlight_sample(uv: vec2<f32>) -> vec4<f32> {
    let f = bloom_step.filter_params;
    let src = textureSampleLevel(bloom_src, bloom_sampler, uv, 0.0).rgb;
    let c = clamp(select(src, vec3<f32>(0.0), src != src), vec3<f32>(0.), vec3<f32>(f.z));
    let peak = max(c.r, max(c.g, c.b)) * f.w;
    let ramp = clamp(peak - f.x + f.y, 0.0, 2.0 * f.y);
    let light = c * (max(ramp * ramp / (4.0 * f.y), peak - f.x) / max(peak, 1e-4));
    let weight = 1.0 / (1.0 + f.w * dot(light, vec3<f32>(0.2126729, 0.7151522, 0.0721750)));
    return vec4<f32>(light * weight, weight);
}

fn weighted_highlights(sum: vec4<f32>) -> vec3<f32> {
    return sum.rgb / sum.w;
}

fn prefilter_highlights(uv: vec2<f32>, t: vec2<f32>) -> vec3<f32> {
    let x = vec2<f32>(t.x, 0.0);
    let y = vec2<f32>(0.0, t.y);
    let l = highlight_sample(uv - x);
    let r = highlight_sample(uv + x);
    let u = highlight_sample(uv - y);
    let d = highlight_sample(uv + y);
    let c = highlight_sample(uv);
    let corners = weighted_highlights(l + u + c + highlight_sample(uv - x - y))
        + weighted_highlights(r + u + c + highlight_sample(uv + x - y))
        + weighted_highlights(l + d + c + highlight_sample(uv - x + y))
        + weighted_highlights(r + d + c + highlight_sample(uv + x + y));
    let inner = highlight_sample(uv + (x + y) * 0.5) + highlight_sample(uv - (x + y) * 0.5)
        + highlight_sample(uv + (x - y) * 0.5) + highlight_sample(uv - (x - y) * 0.5);
    return weighted_highlights(inner) * 0.5 + corners * 0.125;
}

@fragment
fn fs_bloom_down(i: FsOut) -> @location(0) vec4<f32> {
    let t = bloom_step.params.xy;
    let uv = i.uv;
    if bloom_step.params.z > 0.5 && bloom_step.filter_params.w > 0.0 {
        return vec4<f32>(prefilter_highlights(uv, t), 1.0);
    }
    var c = textureSampleLevel(bloom_src, bloom_sampler, uv, 0.0).rgb * 0.125;
    c = c + (textureSampleLevel(bloom_src, bloom_sampler, uv + t * vec2<f32>(-1.0, -1.0), 0.0).rgb
        + textureSampleLevel(bloom_src, bloom_sampler, uv + t * vec2<f32>(1.0, -1.0), 0.0).rgb
        + textureSampleLevel(bloom_src, bloom_sampler, uv + t * vec2<f32>(-1.0, 1.0), 0.0).rgb
        + textureSampleLevel(bloom_src, bloom_sampler, uv + t * vec2<f32>(1.0, 1.0), 0.0).rgb) * 0.125;
    c = c + (textureSampleLevel(bloom_src, bloom_sampler, uv + t * vec2<f32>(-2.0, -2.0), 0.0).rgb
        + textureSampleLevel(bloom_src, bloom_sampler, uv + t * vec2<f32>(2.0, -2.0), 0.0).rgb
        + textureSampleLevel(bloom_src, bloom_sampler, uv + t * vec2<f32>(-2.0, 2.0), 0.0).rgb
        + textureSampleLevel(bloom_src, bloom_sampler, uv + t * vec2<f32>(2.0, 2.0), 0.0).rgb) * 0.03125;
    c = c + (textureSampleLevel(bloom_src, bloom_sampler, uv + t * vec2<f32>(-2.0, 0.0), 0.0).rgb
        + textureSampleLevel(bloom_src, bloom_sampler, uv + t * vec2<f32>(2.0, 0.0), 0.0).rgb
        + textureSampleLevel(bloom_src, bloom_sampler, uv + t * vec2<f32>(0.0, -2.0), 0.0).rgb
        + textureSampleLevel(bloom_src, bloom_sampler, uv + t * vec2<f32>(0.0, 2.0), 0.0).rgb) * 0.0625;
    if bloom_step.params.z > 0.5 {
        // Karis average against fireflies on the first mip; drop non-finite input.
        c = select(c, vec3<f32>(0.0), c != c);
        c = select(c, vec3<f32>(0.0), c > vec3<f32>(60000.0));
        if bloom_step.params.w > 0.5 {
            let f = bloom_step.filter_params;
            c = clamp(c, vec3<f32>(0.0), vec3<f32>(f.z));
            let peak = max(c.r, max(c.g, c.b));
            let ramp = clamp(peak - f.x + f.y, 0.0, 2.0 * f.y);
            let soft = ramp * ramp / max(4.0 * f.y, 1e-5);
            c *= max(soft, peak - f.x) / max(peak, 1e-5);
        } else {
            c = c / (1.0 + max(c.r, max(c.g, c.b)));
        }
    }
    return vec4<f32>(c, 1.0);
}

@fragment
fn fs_bloom_up(i: FsOut) -> @location(0) vec4<f32> {
    let t = bloom_step.params.xy;
    let uv = i.uv;
    var c = textureSampleLevel(bloom_src, bloom_sampler, uv, 0.0).rgb * 4.0;
    c = c + (textureSampleLevel(bloom_src, bloom_sampler, uv + t * vec2<f32>(-1.0, 0.0), 0.0).rgb
        + textureSampleLevel(bloom_src, bloom_sampler, uv + t * vec2<f32>(1.0, 0.0), 0.0).rgb
        + textureSampleLevel(bloom_src, bloom_sampler, uv + t * vec2<f32>(0.0, -1.0), 0.0).rgb
        + textureSampleLevel(bloom_src, bloom_sampler, uv + t * vec2<f32>(0.0, 1.0), 0.0).rgb) * 2.0;
    c = c + textureSampleLevel(bloom_src, bloom_sampler, uv + t * vec2<f32>(-1.0, -1.0), 0.0).rgb
        + textureSampleLevel(bloom_src, bloom_sampler, uv + t * vec2<f32>(1.0, -1.0), 0.0).rgb
        + textureSampleLevel(bloom_src, bloom_sampler, uv + t * vec2<f32>(-1.0, 1.0), 0.0).rgb
        + textureSampleLevel(bloom_src, bloom_sampler, uv + t * vec2<f32>(1.0, 1.0), 0.0).rgb;
    return vec4<f32>(c / 16.0, 1.0);
}
