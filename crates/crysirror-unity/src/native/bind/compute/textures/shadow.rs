// SPDX-License-Identifier: MPL-2.0
//! Single-sample, raw shadow SRV -> color RTV. Keep the float plane through
//! filtering and round only on store, as for another typed render target.
use super::*;
use crate::native::bind::graphics::offscreen::sampling;
use crysirror_image::mip_sampler::{Filter, bilinear_at, wrapped_index};
use glam::Vec2;

pub(in crate::native::bind) fn blit(
    e: &Engine,
    src: i32,
    dst: i32,
    scale: Vec2,
    offset: Vec2,
) -> R<()> {
    use rendertexture::msaa::{self, Depth};
    let depth = Depth::target(e, src)?;
    if depth == Depth::Disabled || src == dst || msaa::count(e, src)? != 1 {
        return Err(host(
            "raw shadow blit requires a separate single-sample depth source",
        ));
    }
    let (wrap, filter, _, _) = sampling(e, src)?;
    let (encoding, channels, srgb) = props::with_fields(e, dst, |f, _| {
        let fmt = graphics_format(f);
        let flags = f.int("m_Flags").unwrap_or(0);
        if f.int("m_Dimension").unwrap_or(2) != 2 {
            return None;
        }
        match fmt {
            9 => Some((cs::Encoding::Unorm8, 4, true)),
            _ => color_layout(fmt, 0).map(|(enc, ch)| (enc, ch, flags & 4 != 0)),
        }
    })?
    .ok_or_else(|| host("unsupported shadow blit destination format"))?;
    if integer(encoding) {
        return Err(host("shadow blit requires a float or normalized target"));
    }
    let encode = srgb && e.settings()?.quality.color_space == 1;
    let g = e.gfx()?;
    let source = g
        .textures
        .get(&src)
        .ok_or_else(|| host("shadow source is not allocated"))?;
    let target = g
        .textures
        .get(&dst)
        .ok_or_else(|| host("shadow destination is not allocated"))?;
    let (sw, sh) = (source.width, source.height);
    let (width, height) = (target.width, target.height);
    let samples = rendertexture::sample_len(sw, sh, 1)?;
    let count = rendertexture::sample_len(width, height, 1)?;
    let raw = g.offscreen_depth.get(&src);
    if samples == 0 || raw.is_some_and(|z| z.len() != samples) {
        return Err(host("invalid shadow depth extent"));
    }
    let fetch = |x, y| {
        let index = wrapped_index(y, sh, wrap[1]) * sw as usize + wrapped_index(x, sw, wrap[0]);
        [depth.shader(raw.map_or(1., |z| z[index])), 0., 0., 1.]
    };
    let mut data = Vec::new();
    data.try_reserve_exact(count)
        .map_err(|_| host("shadow blit allocation"))?;
    for y in 0..height {
        let v = ((y as f32 + 0.5) / height as f32 * scale.y + offset.y) * sh as f32;
        for x in 0..width {
            let u = ((x as f32 + 0.5) / width as f32 * scale.x + offset.x) * sw as f32;
            let r = if filter == Filter::Point {
                fetch(u.floor() as i32, v.floor() as i32)[0]
            } else {
                bilinear_at(u - 0.5, v - 0.5, fetch)[0]
            };
            let r = if encode {
                f32::from(crysirror_image::color::linear_to_srgb8(r)) / 255.
            } else {
                r
            };
            data.push([encoding.encode(r.to_bits()), 0, 0, 1f32.to_bits()]);
        }
    }
    drop(g);
    let kind = cs::ImageKind::Plane;
    let view = View {
        id: dst,
        mip: 0,
        kind,
        channels,
        encoding,
        render: true,
        element: 0,
    };
    view.publish(
        e,
        cs::Image {
            width,
            height,
            kind,
            encoding,
            channels,
            levels: vec![data],
        },
    )?;
    msaa::replace_color(&mut *e.gfx()?, dst);
    Ok(())
}
