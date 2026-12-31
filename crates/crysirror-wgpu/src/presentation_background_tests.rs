// SPDX-License-Identifier: MPL-2.0
use super::*;
use crysirror_core::service::PresentationScale as Scale;

#[test]
fn presentation_background_covers_only_whole_margin_pixels() {
    for mode in [Scale::Fit, Scale::Stretch, Scale::Center] {
        for canvas in [[5, 5], [3, 2], [2, 3], [12, 12]] {
            for size in [[9, 7], [8, 12], [9, 9], [2, 5]] {
                let vp = Viewport::with_mode(canvas, size, mode);
                let bars = margins(size, vp);
                for [x, y, w, h] in bars {
                    assert!(x + w <= size[0] && y + h <= size[1]);
                }
                for y in 0..size[1] {
                    for x in 0..size[0] {
                        let hits = bars
                            .iter()
                            .filter(|&&[l, t, w, h]| x >= l && y >= t && x < l + w && y < t + h)
                            .count();
                        let outside = (x + 1) as f32 <= vp.x
                            || (y + 1) as f32 <= vp.y
                            || x as f32 >= vp.x + vp.width
                            || y as f32 >= vp.y + vp.height;
                        assert_eq!(
                            hits,
                            usize::from(outside),
                            "{canvas:?} to {size:?}: {vp:?} pixel ({x},{y})"
                        );
                    }
                }
            }
        }
    }
}

#[test]
fn presentation_background_is_keyed_by_allocation_and_size() {
    let image: Arc<[u8]> = Arc::from([7; 16]);
    let source = Source {
        size: [2, 2],
        rgba: Arc::downgrade(&image),
    };
    assert!(source.matches([2, 2], &image.clone()));
    assert!(!source.matches([1, 4], &image));
    assert!(!source.matches([2, 2], &Arc::from([7; 16])));
    assert_eq!(Arc::strong_count(&image), 1);
    assert!(validate([2, 2], 16, 2).is_ok());
    for (size, n) in [([0, 3], 0), ([1, 2], 7), ([1, 2], 9), ([4, 1], 16)] {
        assert!(validate(size, n, 3).is_err());
    }
    assert!(validate([8192, 8192], 256 << 20, 8192).is_ok());
    assert!(validate([8192, 8193], 8192 * 8193 * 4, 16384).is_err());
}

#[test]
fn presentation_background_shader_validates() {
    let module = naga::front::wgsl::parse_str(&source()).unwrap();
    naga::valid::Validator::new(
        naga::valid::ValidationFlags::all(),
        naga::valid::Capabilities::all(),
    )
    .validate(&module)
    .unwrap();
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
#[ignore = "requires a real wgpu adapter; execute explicitly"]
fn presentation_background_pixels_obey_viewport_and_release() -> Result<()> {
    use crate::{Gpu, RenderTarget};
    use crysirror_core::state::SceneState;
    use crysirror_runtime::assets::Assets;
    let gpu = Arc::new(pollster::block_on(Gpu::request(
        &wgpu::Instance::default(),
        None,
    ))?);
    let temp = tempfile::tempdir()?;
    let mut assets = Assets::new(temp.path())?;
    let image: Arc<[u8]> =
        Arc::from([255, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255, 173, 0, 0, 0]);
    for format in [
        wgpu::TextureFormat::Rgba8UnormSrgb,
        wgpu::TextureFormat::Bgra8Unorm,
    ] {
        let mut renderer = Renderer::new_for_surface(gpu.clone(), format);
        let texture = gpu.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("background test"),
            size: wgpu::Extent3d {
                width: 8,
                height: 6,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let view = texture.create_view(&Default::default());
        let mut draw = |r: &mut Renderer, scale| -> Result<image::RgbaImage> {
            r.set_presentation_scale(scale);
            r.render(
                &SceneState::default(),
                &mut assets,
                RenderTarget {
                    view: &view,
                    size: [8, 6],
                },
                [4, 2],
                [0, 0, 0, 0],
            )?;
            r.read_texture(&texture, 8, 6)
        };
        renderer.set_presentation_background(Some(([2, 2], image.clone())))?;
        let first = renderer
            .transitions
            .background
            .as_ref()
            .unwrap()
            .bind
            .clone();
        renderer.set_presentation_background(Some(([2, 2], image.clone())))?;
        assert!(
            renderer
                .set_presentation_background(Some(([2, 1], image.clone())))
                .is_err()
        );
        assert_eq!(
            renderer.transitions.background.as_ref().unwrap().bind,
            first
        );
        drop(first);
        let center = draw(&mut renderer, Scale::Center)?;
        assert_eq!(center.get_pixel(0, 0).0, [255, 0, 0, 255]);
        assert_eq!(center.get_pixel(7, 0).0, [0, 255, 0, 255]);
        assert_eq!(center.get_pixel(0, 5).0, [0, 0, 255, 255]);
        assert_eq!(center.get_pixel(7, 5).0, [0, 0, 0, 255]);
        for y in 0..6 {
            for x in 0..8 {
                let inside = (2..6).contains(&x) && (2..4).contains(&y);
                assert_eq!(center.get_pixel(x, y).0[3], if inside { 0 } else { 255 });
            }
        }
        let fit = draw(&mut renderer, Scale::Fit)?;
        assert_eq!(fit.get_pixel(0, 1).0, [0; 4]);
        assert_eq!(fit.get_pixel(7, 0).0, [0, 255, 0, 255]);
        assert!(
            draw(&mut renderer, Scale::Stretch)?
                .pixels()
                .all(|p| p.0 == [0; 4])
        );
        let replacement: Arc<[u8]> = Arc::from([128, 64, 32, 255]);
        renderer.set_presentation_background(Some(([1, 1], replacement.clone())))?;
        let pixel = draw(&mut renderer, Scale::Fit)?.get_pixel(0, 0).0;
        for (actual, expected) in pixel.into_iter().zip([128, 64, 32, 255]) {
            assert!(
                actual.abs_diff(expected) <= 1,
                "sRGB transfer {format:?}: {pixel:?}"
            );
        }
        renderer.set_presentation_background(None)?;
        assert!(renderer.transitions.background.is_none());
        assert_eq!(Arc::weak_count(&replacement), 0);
        assert!(
            draw(&mut renderer, Scale::Center)?
                .pixels()
                .all(|p| p.0 == [0; 4])
        );
    }
    Ok(())
}
