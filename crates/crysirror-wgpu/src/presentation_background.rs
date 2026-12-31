// SPDX-License-Identifier: MPL-2.0
//! Optional presentation-only artwork. The game has already been written
//! (including any transparent texels) when the four margins are filled.
use crate::{Renderer, geometry::Viewport};
use anyhow::{Result, ensure};
use std::sync::{Arc, Weak};
use wgpu::util::DeviceExt;

#[derive(Debug)]
struct Source {
    size: [u32; 2],
    rgba: Weak<[u8]>,
}

impl Source {
    fn matches(&self, size: [u32; 2], rgba: &Arc<[u8]>) -> bool {
        self.size == size && self.rgba.ptr_eq(&Arc::downgrade(rgba))
    }
}

pub(super) struct Background {
    source: Source,
    pipeline: wgpu::RenderPipeline,
    bind: wgpu::BindGroup,
}

fn validate([width, height]: [u32; 2], len: usize, limit: u32) -> Result<()> {
    // Match the host service's bounded RGBA payload, subject to stricter
    // device limits. No image decoding or resampling occurs on the CPU.
    let admissible = 1..=limit.min(16384);
    ensure!(
        admissible.contains(&width) && admissible.contains(&height),
        "presentation background exceeds device limits"
    );
    ensure!(
        len <= 256 * 1024 * 1024 && width as usize * height as usize * 4 == len,
        "invalid RGBA presentation background length"
    );
    Ok(())
}

impl Renderer {
    /// Install a tightly packed, straight-alpha RGBA8 sRGB image covering
    /// the full output. Only the margins outside the game viewport are shown.
    /// Reusing the same allocation and dimensions requires no new upload.
    /// None releases the renderer's texture binding and the lazy pipeline.
    pub fn set_presentation_background(
        &mut self,
        image: Option<([u32; 2], Arc<[u8]>)>,
    ) -> Result<()> {
        let Some((size, rgba)) = image else {
            self.transitions.background = None;
            return Ok(());
        };
        let current = self.transitions.background.as_ref();
        if current.is_some_and(|bg| bg.source.matches(size, &rgba)) {
            return Ok(());
        }
        let device = &self.gpu.device;
        validate(size, rgba.len(), device.limits().max_texture_dimension_2d)?;
        let pipeline = current
            .map(|b| b.pipeline.clone())
            .unwrap_or_else(|| pipeline(device, self.format, self.transitions.encode));
        let texture = device.create_texture_with_data(
            &self.gpu.queue,
            &wgpu::TextureDescriptor {
                label: Some("presentation background"),
                size: wgpu::Extent3d {
                    width: size[0],
                    height: size[1],
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Rgba8UnormSrgb,
                usage: wgpu::TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
            },
            wgpu::util::TextureDataOrder::LayerMajor,
            &rgba,
        );
        let view = texture.create_view(&Default::default());
        let bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("presentation background"),
            layout: &pipeline.get_bind_group_layout(0),
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&view),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(&self.transitions.pipelines.sampler),
                },
            ],
        });
        self.transitions.background = Some(Background {
            source: Source {
                size,
                rgba: Arc::downgrade(&rgba),
            },
            pipeline,
            bind,
        });
        Ok(())
    }
}

// Match the scene scissor convention, rounding the protected viewport
// outwards. A fractional edge can touch a game pixel, so exclude it too.
fn margins([w, h]: [u32; 2], vp: Viewport) -> [[u32; 4]; 4] {
    let x = vp.x.floor().clamp(0., w as f32) as u32;
    let y = vp.y.floor().clamp(0., h as f32) as u32;
    let r = (vp.x + vp.width).ceil().clamp(x as f32, w as f32) as u32;
    let b = (vp.y + vp.height).ceil().clamp(y as f32, h as f32) as u32;
    [
        [0, 0, w, y],
        [0, b, w, h - b],
        [0, y, x, b - y],
        [r, y, w - r, b - y],
    ]
}

impl Background {
    pub(super) fn draw(&self, pass: &mut wgpu::RenderPass<'_>, size: [u32; 2], vp: Viewport) {
        let mut first = true;
        for [x, y, w, h] in margins(size, vp) {
            if w == 0 || h == 0 {
                continue;
            }
            if first {
                pass.set_pipeline(&self.pipeline);
                pass.set_bind_group(0, &self.bind, &[]);
                first = false;
            }
            pass.set_scissor_rect(x, y, w, h);
            pass.draw(0..3, 0..1);
        }
    }
}

// Sample in linear light, flatten the artwork over black and apply the
// display transfer only for surfaces without automatic sRGB encoding.
const FRAGMENT: &str = r#"
@group(0) @binding(0) var artwork: texture_2d<f32>;
@group(0) @binding(1) var linear_sampler: sampler;
fn background(i: FsOut) -> vec3<f32> {
    let c = textureSampleLevel(artwork, linear_sampler, i.uv, 0.0);
    return c.rgb * c.a;
}
@fragment fn fs_linear(i: FsOut) -> @location(0) vec4<f32> {
    return vec4<f32>(background(i), 1.0);
}
@fragment fn fs_encoded(i: FsOut) -> @location(0) vec4<f32> {
    let x = background(i);
    let encoded = select(1.055 * pow(x, vec3<f32>(1.0 / 2.4)) - 0.055,
                         12.92 * x, x <= vec3<f32>(0.0031308));
    return vec4<f32>(encoded, 1.0);
}
"#;
fn source() -> String {
    format!("{}\n{FRAGMENT}", crysirror_shaders::wgsl::FULLSCREEN)
}
fn pipeline(
    device: &wgpu::Device,
    format: wgpu::TextureFormat,
    encode: bool,
) -> wgpu::RenderPipeline {
    let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("presentation background"),
        source: wgpu::ShaderSource::Wgsl(source().into()),
    });
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("presentation background"),
        layout: None,
        cache: None,
        vertex: wgpu::VertexState {
            module: &module,
            entry_point: Some("vs_main"),
            buffers: &[],
            compilation_options: Default::default(),
        },
        fragment: Some(wgpu::FragmentState {
            module: &module,
            entry_point: Some(if encode { "fs_encoded" } else { "fs_linear" }),
            targets: &[Some(format.into())],
            compilation_options: Default::default(),
        }),
        primitive: Default::default(),
        depth_stencil: None,
        multisample: Default::default(),
        multiview_mask: None,
    })
}

#[cfg(test)]
#[path = "presentation_background_tests.rs"]
mod tests;
