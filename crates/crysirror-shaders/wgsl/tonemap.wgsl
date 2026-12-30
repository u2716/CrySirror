// SPDX-License-Identifier: MPL-2.0
// ---- Tonemapping ----
struct Post {
    // x: exposure multiplier, y: tonemap (0 PBR Neutral, 1 ACES, 2 none, 3 filmic,
    // 4 Reinhard, 5 Cineon, 6 fitted ACES), z: bloom strength
    params: vec4<f32>,
    // x: auto exposure enabled, y: compensation (stops), z: unencoded output, w: bloom pre-exposure
    adapt: vec4<f32>,
    // rgb: colour filter, w: bloom threshold
    tint: vec4<f32>,
    // x: contrast, y: saturation (1 neutral), z: pre-RGB-levels desaturation, w: bloom knee
    grade: vec4<f32>,
    // Filmic curve: A shoulder, B linear, C angle, D toe; E, F, white, 2^bias.
    curve: vec4<f32>,
    curve2: vec4<f32>,
    color_offset: vec4<f32>, // w: source highlight share
    glow: vec4<f32>,
    vignette: vec4<f32>,
    edge: vec4<f32>,
    // x: circular vignette, y: RGB cube, z: admitted native title SDR table
    lens: vec4<f32>,
    shadows: vec4<f32>, // w enables the optional three-way grade
    midtones: vec4<f32>, // w selects contrast in LogC before filtering
    highlights: vec4<f32>,
    limits: vec4<f32>,
    boost: vec4<f32>,
    hard_light: vec4<f32>, // blend, intensity, dither, ACES multiplier (-1 disables)
    sharpen: vec4<f32>,
    depth_range: vec4<f32>, // near, far, falloff, adjustment enabled
    planes: vec4<f32>,
};
@group(0) @binding(6) var scene_depth: texture_depth_2d;
@group(0) @binding(0) var<uniform> post: Post;
@group(0) @binding(1) var hdr: texture_2d<f32>;
@group(0) @binding(2) var hdr_sampler: sampler;
@group(0) @binding(3) var bloom: texture_2d<f32>;
@group(0) @binding(4) var adapted: texture_2d<f32>;

fn pbr_neutral(c_in: vec3<f32>) -> vec3<f32> {
    let start = 0.8 - 0.04;
    let desat = 0.15;
    var c = c_in;
    let x = min(c.r, min(c.g, c.b));
    let offset = select(0.04, x - 6.25 * x * x, x < 0.08);
    c = c - vec3<f32>(offset);
    let peak = max(c.r, max(c.g, c.b));
    if peak < start {
        return c;
    }
    let d = 1.0 - start;
    let new_peak = 1.0 - d * d / (peak + d - start);
    c = c * (new_peak / peak);
    let g = 1.0 - 1.0 / (desat * (peak - new_peak) + 1.0);
    return mix(c, vec3<f32>(new_peak), g);
}
fn aces(x: vec3<f32>) -> vec3<f32> {
    return clamp((x * (2.51 * x + 0.03)) / (x * (2.43 * x + 0.59) + 0.14), vec3<f32>(0.0), vec3<f32>(1.0));
}
// Hable's filmic operator (Uncharted 2) with the environment's curve,
// normalised by its white point.
fn hable(x: vec3<f32>) -> vec3<f32> {
    let a = post.curve.x;
    let b = post.curve.y;
    let c = post.curve.z;
    let d = post.curve.w;
    let e = post.curve2.x;
    let f = post.curve2.y;
    return ((x * (a * x + c * b) + d * e) / (x * (a * x + b) + d * f)) - e / f;
}
fn filmic(x: vec3<f32>) -> vec3<f32> {
    return clamp(hable(post.curve2.w * x) / hable(vec3<f32>(post.curve2.z)), vec3<f32>(0.0), vec3<f32>(1.0));
}

fn reinhard(c: vec3<f32>) -> vec3<f32> {
    return clamp(c / (vec3<f32>(1.0) + c), vec3<f32>(0.0), vec3<f32>(1.0));
}

fn cineon(c: vec3<f32>) -> vec3<f32> {
    let x = max(vec3<f32>(0.0), c - vec3<f32>(0.004));
    return pow((x * (6.2 * x + 0.5)) / (x * (6.2 * x + 1.7) + 0.06), vec3<f32>(2.2));
}

// Stephen Hill's fit: sRGB → ACEScg-like input, RRT + ODT, back (row-major
// constants written as WGSL columns).
fn aces_fitted(c: vec3<f32>) -> vec3<f32> {
    let input = mat3x3<f32>(
        vec3<f32>(0.59719, 0.07600, 0.02840),
        vec3<f32>(0.35458, 0.90834, 0.13383),
        vec3<f32>(0.04823, 0.01566, 0.83777));
    let output = mat3x3<f32>(
        vec3<f32>(1.60475, -0.10208, -0.00327),
        vec3<f32>(-0.53108, 1.10813, -0.07276),
        vec3<f32>(-0.07367, -0.00605, 1.07602));
    var v = input * c;
    let a = v * (v + 0.0245786) - 0.000090537;
    let b = v * (0.983729 * v + 0.4329510) + 0.238081;
    v = output * (a / b);
    return clamp(v, vec3<f32>(0.0), vec3<f32>(1.0));
}

fn srgb_decode(c: vec3<f32>) -> vec3<f32> {
    let lo = c / 12.92;
    let hi = pow((c + 0.055) / 1.055, vec3<f32>(2.4));
    return select(hi, lo, c <= vec3<f32>(0.04045));
}

// In the retail SPU local constants the coefficient comes from bank +48:
 // first mix exposed linear HDR toward its luminance, then apply the three
 // independent RGB gains/lifts. Do not desaturate the already tinted result.
fn pre_filter_desaturate(c:vec3<f32>, amount:f32) -> vec3<f32> {
    let lum=fma(c.b,0.07210,fma(c.g,0.71540,c.r*0.21250));
    return fma(vec3<f32>(1.0-amount),c,vec3<f32>(amount*lum));
}

@group(0) @binding(5) var display_lut: texture_2d<f32>;

// Bilinear RG in each of the two surrounding blue slices. Half-texel
// centres ensure that red=1 never bleeds into red=0 of the next slice.
fn grade_display(c:vec3<f32>) -> vec3<f32> {
    let rgb = clamp(c,vec3<f32>(0.),vec3<f32>(1.));
    let encoded = select(1.055*pow(rgb,vec3<f32>(1./2.4))-0.055,12.92*rgb,rgb<=vec3<f32>(0.0031308));
    let dims = vec2<f32>(textureDimensions(display_lut));
    let n = dims.y;
    let p = encoded * (n-1.);
    let uv = vec2<f32>(p.x+0.5,n-0.5-p.y);
    let lo = floor(p.z);
    let hi = min(lo+1.,n-1.);
    let a = textureSampleLevel(display_lut,hdr_sampler,(uv+vec2<f32>(n*lo,0.))/dims,0.).rgb;
    let b = textureSampleLevel(display_lut,hdr_sampler,(uv+vec2<f32>(n*hi,0.))/dims,0.).rgb;
    return srgb_decode(mix(encoded,mix(a,b,fract(p.z)),post.lens.y));
}

// Original RT141 output transfer, applied only to the completed linear
// filmic result. One R8 table index per channel (not an RGB colour cube).
fn nd_title_display_channel(c: f32) -> f32 {
    let i = u32(clamp(c, 0.0, 1.0) * 8192.0);
    let j = min(i, 8191u);
    return textureLoad(display_lut, vec2<i32>(i32(j & 255u), i32(j >> 8u)), 0).r;
}

fn luminance_band(x: f32, lo: f32, hi: f32) -> f32 {
    if hi == lo { return step(lo, x); }
    let t = clamp((x - lo) / (hi - lo), 0.0, 1.0);
    return t * t * (3.0 - 2.0 * t);
}

// Cubic B-spline reconstruction at the final HDR bloom composite.
// Group the four coefficients on each axis into two interpolated taps.
// The source and destination can have different, odd pixel dimensions.
fn cubic_halo(uv: vec2<f32>) -> vec3<f32> {
    let size = vec2<f32>(textureDimensions(bloom));
    let p = uv * size - 0.5;
    let base = floor(p) + 0.5;
    let t = fract(p);
    let r = 1.0 - t;
    let left = (r * r * r) / 6.0;
    let right = (t * t * t) / 6.0;
    let lo = left + (4.0 + t * t * (3.0 * t - 6.0)) / 6.0;
    let hi = 1.0 - lo;
    let a = (base - left / lo) / size;
    let b = (base + 1.0 + right / hi) / size;
    let aa = textureSampleLevel(bloom, hdr_sampler, a, 0.0).rgb;
    let ba = textureSampleLevel(bloom, hdr_sampler, vec2<f32>(b.x, a.y), 0.0).rgb;
    let ab = textureSampleLevel(bloom, hdr_sampler, vec2<f32>(a.x, b.y), 0.0).rgb;
    let bb = textureSampleLevel(bloom, hdr_sampler, b, 0.0).rgb;
    return mix(mix(aa, ba, hi.x), mix(ab, bb, hi.x), hi.y);
}

@fragment
fn fs_tonemap(i: FsOut) -> @location(0) vec4<f32> {
    let sample = textureSampleLevel(hdr, hdr_sampler, i.uv, 0.0);
    var c = sample.rgb;
    if post.params.w > 0.5 && sample.a > 0.0 {
        c /= sample.a;
    }
    var halo: vec3<f32>;
    if post.glow.w > 0.5 && post.adapt.w > 0.0 {
        halo = cubic_halo(i.uv);
    } else {
        halo = textureSampleLevel(bloom, hdr_sampler, i.uv, 0.0).rgb;
    }
    if post.glow.w > 0.5 {
        if post.adapt.w > 0.0 {
            // Remove the same pre-exposed highlight that contributed to
            // the blur, independent of the tint of the returning light.
            let peak = max(c.r, max(c.g, c.b)) * post.adapt.w;
            let knee = post.grade.w;
            let ramp = clamp(peak - post.tint.w + knee, 0.0, 2.0 * knee);
            let q = max(ramp * ramp / (4.0 * knee), peak - post.tint.w) / max(peak, 1e-4);
            c *= 1.0 - q * post.color_offset.w;
        }
        c += halo * post.glow.rgb;
    } else {
        c = mix(c, halo, post.params.z);
    }
    if post.vignette.z > 0.0 {
        let size = vec2<f32>(textureDimensions(hdr));
        let aspect = select(1.0, size.x / size.y, post.lens.x > 0.5);
        let delta = abs(i.uv - post.vignette.xy) * vec2<f32>(aspect, 1.0) * post.vignette.z;
        let d = pow(delta, vec2<f32>(post.vignette.w));
        let attenuation = pow(clamp(1.0 - dot(d,d), 0.0, 1.0), post.edge.w);
        c *= mix(post.edge.rgb, vec3<f32>(1.0), attenuation);
    }
    c = select(c, vec3<f32>(0.0), c != c);
    c = c * post.params.x;
    if post.adapt.x > 0.5 {
        // Metered average → middle gray.
        let avg_log = textureLoad(adapted, vec2<i32>(0, 0), 0).r;
        c = c * (0.18 * exp2(post.adapt.y - avg_log));
    }
    // Colour adjustments: filter, contrast around middle grey, saturation.
    if post.grade.z > 0.0 { c = pre_filter_desaturate(c,post.grade.z); }
    if post.midtones.w > 0.0 {
        // Combine LogC encode, contrast about 0.4135884 and decode.
        // Pivot in the logarithm's argument = 10^((0.4135884 - d) / c).
        if post.grade.x != 1.0 {
            let pivot = 1.296717;
            let x = 5.555556 * max(c, vec3<f32>(0.0)) + vec3<f32>(0.047996);
            c = (pivot * pow(x / pivot, vec3<f32>(post.grade.x)) - vec3<f32>(0.047996)) / 5.555556;
        }
        c = max(c * post.tint.rgb + post.color_offset.rgb, vec3<f32>(0.0));
    } else {
        c = c * post.tint.rgb + post.color_offset.rgb;
        c = 0.18 * pow(max(c, vec3<f32>(0.0)) / 0.18, vec3<f32>(post.grade.x));
    }
    if post.shadows.w > 0.0 {
        let y = dot(c, vec3<f32>(0.2126729, 0.7151522, 0.0721750));
        let low = 1.0 - luminance_band(y, post.limits.x, post.limits.y);
        let high = luminance_band(y, post.limits.z, post.limits.w);
        c *= low * post.shadows.rgb + (1.0 - low - high) * post.midtones.rgb + high * post.highlights.rgb;
    }
    let luma = dot(c, vec3<f32>(0.2126, 0.7152, 0.0722));
    c = max(mix(vec3<f32>(luma), c, post.grade.y), vec3<f32>(0.0));
    var o: vec3<f32>;
    if post.params.y < 0.5 {
        o = pbr_neutral(c);
    } else if post.params.y < 1.5 {
        o = aces(c);
    } else if post.params.y < 2.5 {
        // Keep the over-white range when feeding a downstream HDR pass.
        o = select(clamp(c, vec3<f32>(0.0), vec3<f32>(1.0)), c, post.depth_range.w > 0.5);
    } else if post.params.y < 3.5 {
        o = filmic(c);
    } else if post.params.y < 4.5 {
        o = reinhard(c);
    } else if post.params.y < 5.5 {
        o = cineon(c);
    } else {
        o = aces_fitted(c / 0.6);
    }
    if post.lens.z > 0.5 {
        // The destination is an 8-bit sRGB view. Decode each selected byte to
        // prevent its attachment from applying the transfer a second time.
        o = srgb_decode(vec3<f32>(nd_title_display_channel(o.r),
            nd_title_display_channel(o.g), nd_title_display_channel(o.b)));
    } else if post.lens.y > 0.0 { o = grade_display(o); }
    // The output view is sRGB: write linear values. Unencoded output
    // pre-decodes so the view's encoding restores the shaded values.
    if post.adapt.z > 0.5 && post.depth_range.w < 0.5 {
        o = srgb_decode(clamp(o, vec3<f32>(0.0), vec3<f32>(1.0)));
    }
    return vec4<f32>(o, select(1.0, sample.a, post.params.w > 0.5));
}

fn display_luma(c: vec3<f32>) -> f32 {
    return dot(c, vec3<f32>(0.299, 0.587, 0.114));
}

// Normalized eye depth, accounting for the renderer's forward depth range.
fn display_neighbor(p: vec2<i32>) -> vec2<f32> {
    // The colour sampler clamps at the image edge. The depth fetch
    // truncates pixel-centre UV * size towards zero, so -0.5 reads texel
    // zero, while the positive out-of-range load returns far depth.
    let last = vec2<i32>(textureDimensions(hdr)) - 1;
    let uv = clamp(p, vec2<i32>(0), last);
    let d = select(textureLoad(scene_depth, uv, 0), 1., any(p > last));
    let z = post.planes.x / mix(post.planes.y, post.planes.x, d);
    return vec2<f32>(display_luma(textureLoad(hdr, uv, 0).rgb), z);
}

fn edge_boost(p: vec2<i32>, y: f32) -> f32 {
    if post.sharpen.x <= 0.0 { return 1.; }
    let l = display_neighbor(p + vec2<i32>(-1, 0));
    let r = display_neighbor(p + vec2<i32>(1, 0));
    let t = display_neighbor(p + vec2<i32>(0, -1));
    let b = display_neighbor(p + vec2<i32>(0, 1));
    let lo = min(min(l,r),min(t,b)) - vec2<f32>(1e-6, 0.);
    let hi = max(max(l,r),max(t,b));
    let delta = hi - lo;
    let weight = saturate(post.sharpen.w / max(delta.x, 1e-6))
               * saturate(post.sharpen.y / (delta.y + 1e-5));
    let amount = (2.*y - lo.x - hi.x) * weight * post.sharpen.x;
    let interval = post.depth_range.xy;
    let q = abs(interval.y - interval.x) / max(abs(2.*l.y - interval.x - interval.y), 1e-7);
    let fade = select(saturate(q * post.depth_range.z), 1., q > 1.);
    return 1. + clamp(amount, -post.sharpen.z, post.sharpen.z) * fade;
}

@fragment
fn fs_adjust_display(i: FsOut) -> @location(0) vec4<f32> {
    let dims = vec2<f32>(textureDimensions(hdr));
    let coord = i.uv * dims;
    let p = vec2<i32>(coord);
    let src = textureLoad(hdr, p, 0);
    let x = max(src.rgb, vec3<f32>(0.));
    let y = display_luma(x);
    let d = vec3<f32>(1.) - saturate(x);
    var c = x * (vec3<f32>(1.) + post.boost.w * x * d.gbr * d.brg);
    c *= y / (display_luma(c) + 0.0001);
    c *= edge_boost(p, y);
    if post.hard_light.w >= 0. { c = aces_fitted(c * post.hard_light.w); }
    let value = display_luma(c);
    let chroma = max(c.r,max(c.g,c.b)) - min(c.r,min(c.g,c.b));
    let k = (1. - chroma) * post.boost.z;
    let adjusted = saturate((c * (1. + k * (c - value)) - 0.5) * post.boost.y + 0.5);
    let h = post.hard_light.y;
    let hard = select(1. - 2. * (1. - adjusted) * (1. - adjusted * h),
        2. * adjusted * adjusted * h, value < 0.5);
    let noise = fract(52.98292 * fract(dot(coord, vec2<f32>(0.06711056, 0.00583715)))) - 0.5;
    var out_rgb = max(vec3<f32>(0.), mix(adjusted, hard, post.hard_light.x) * post.boost.x
        + noise * post.hard_light.z);
    if post.adapt.z > 0.5 { out_rgb = srgb_decode(saturate(out_rgb)); }
    return vec4<f32>(out_rgb, src.a);
}
