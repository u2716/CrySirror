// SPDX-License-Identifier: MPL-2.0
//! Single-frame post AA. All three draws belong to the caller's encoder.
use super::{Gpu, shader};
use wgpu::util::DeviceExt;

pub(super) struct Smaa {
    pub size: [u32; 2],
    pub quality: u8,
    pub color: wgpu::TextureView,
    pub hdr_src: Option<wgpu::TextureView>,
    edges: wgpu::TextureView,
    weights: wgpu::TextureView,
    stages: [(wgpu::RenderPipeline, wgpu::BindGroup); 3],
}

impl Smaa {
    pub fn new(gpu: &Gpu, output: wgpu::TextureFormat, size: [u32; 2], quality: u8, hdr_src: Option<&wgpu::TextureView>) -> Self {
        let d = &gpu.device;
        let desc = |label, format, extent: [u32; 2]| wgpu::TextureDescriptor {
            label: Some(label),
            size: wgpu::Extent3d {
                width: extent[0],
                height: extent[1],
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        };
        let view = |label, format| {
            d.create_texture(&desc(label, format, size))
                .create_view(&Default::default())
        };
        // In the HDR path the caller supplies the input and color is the
        // destination. The display path uses color as the tonemap output.
        let output = if hdr_src.is_some() { super::HDR } else { output };
        let mut color_desc = desc("SMAA color", output, size);
        if hdr_src.is_some() {
            color_desc.usage |= super::hdr_probe::copy_usage();
        }
        let color = d.create_texture(&color_desc).create_view(&Default::default());
        let edges = view("SMAA edges", wgpu::TextureFormat::Rg8Unorm);
        let weights = view("SMAA weights", wgpu::TextureFormat::Rgba8Unorm);
        let table = d
            .create_texture_with_data(
                &gpu.queue,
                &desc("SMAA 1x area", wgpu::TextureFormat::Rg8Unorm, [80, 80]),
                wgpu::util::TextureDataOrder::LayerMajor,
                include_bytes!("smaa-area.rg8"),
            )
            .create_view(&Default::default());
        let sampler = d.create_sampler(&wgpu::SamplerDescriptor {
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        let module = shader(
            d,
            "SMAA 1x",
            format!(
                "{}\n{}",
                crysirror_shaders::wgsl::FULLSCREEN,
                crysirror_shaders::wgsl::SMAA
            ),
        );
        let stages = ["fs_edges", "fs_weights", "fs_neighborhood"].map(|entry| {
            let format = match entry {
                "fs_edges" => wgpu::TextureFormat::Rg8Unorm,
                "fs_weights" => wgpu::TextureFormat::Rgba8Unorm,
                _ => output,
            };
            let pipe = d.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(entry),
                layout: None,
                cache: None,
                vertex: wgpu::VertexState {
                    module: &module,
                    entry_point: Some("vs_main"),
                    buffers: &[],
                    compilation_options: Default::default(),
                },
                primitive: Default::default(),
                depth_stencil: None,
                multisample: Default::default(),
                multiview_mask: None,
                fragment: Some(wgpu::FragmentState {
                    module: &module,
                    entry_point: Some(entry),
                    targets: &[Some(format.into())],
                    compilation_options: wgpu::PipelineCompilationOptions {
                        constants: &[("preset", quality as f64)],
                        ..Default::default()
                    },
                }),
            });
            let pass = entry == "fs_weights";
            let entries = [
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(if pass {
                        &edges
                    } else {
                        hdr_src.unwrap_or(&color)
                    }),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(if pass {
                        &table
                    } else {
                        &weights
                    }),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::Sampler(&sampler),
                },
            ];
            let count = if pass {
                3
            } else if entry == "fs_edges" {
                1
            } else {
                2
            };
            let group = d.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some(entry),
                layout: &pipe.get_bind_group_layout(0),
                entries: &entries[..count],
            });
            (pipe, group)
        });
        Self {
            size,
            quality,
            color,
            hdr_src: hdr_src.cloned(),
            edges,
            weights,
            stages,
        }
    }
    // Camera composition and distortion may switch the HDR source between
    // frames. Rebind only the two readers without rebuilding the pipelines.
    pub fn rebind(&mut self, device: &wgpu::Device, input: &wgpu::TextureView) {
        if self.hdr_src.as_ref() == Some(input) {
            return;
        }
        let entries = [
            wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(input) },
            wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(&self.weights) },
        ];
        for (stage, count) in [(0, 1), (2, 2)] {
            let (pipe, group) = &mut self.stages[stage];
            *group = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("SMAA HDR input"),
                layout: &pipe.get_bind_group_layout(0),
                entries: &entries[..count],
            });
        }
        self.hdr_src = Some(input.clone());
    }

    pub fn encode(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        target: &wgpu::TextureView,
        vp: [f32; 4],
    ) {
        for (i, view) in [&self.edges, &self.weights, target].into_iter().enumerate() {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("SMAA 1x"),
                multiview_mask: None,
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    depth_slice: None,
                    view,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: if i == 2 && self.hdr_src.is_none() {
                            wgpu::LoadOp::Load
                        } else {
                            wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT)
                        },
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
            });
            if i == 2 {
                pass.set_viewport(vp[0], vp[1], vp[2], vp[3], 0., 1.);
            }
            let (pipe, bind) = &self.stages[i];
            pass.set_pipeline(pipe);
            pass.set_bind_group(0, bind, &[]);
            pass.draw(0..3, 0..1);
        }
    }
}
