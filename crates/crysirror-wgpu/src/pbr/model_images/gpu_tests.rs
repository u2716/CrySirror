// SPDX-License-Identifier: MPL-2.0
//! Check the actual material binding numbers, uniform layout and filtered
//! component reconstruction together on a hardware adapter.
use super::{Gpu, channel_pack, material_channels, upload};
use crate::pbr::MaterialUniform;
use bytemuck::Zeroable;
use wgpu::util::DeviceExt;

#[test]
#[ignore = "requires a wgpu adapter"]
fn channel_pack_gpu_decodes_filtered_material_slots() -> anyhow::Result<()> {
    let gpu = pollster::block_on(Gpu::request(&wgpu::Instance::default(), None))?;
    let d = &gpu.device;
    let names = [
        "base",
        "mr",
        "normal",
        "occlusion",
        "emissive",
        "opacity",
        "specular",
    ];
    let pixels = [
        [36u8, 36, 90, 255],
        [255, 42, 88, 255],
        [255, 255, 62, 255],
        [84, 76, 255, 255],
        [92, 92, 255, 255],
        [112, 112, 0, 255],
        [255, 104, 0, 255],
    ];
    let mut uniform = MaterialUniform::zeroed();
    let mut data = Vec::new();
    let mut expected = Vec::new();
    let mut shader = crysirror_shaders::wgsl::MATERIAL.replace("@group(1)", "@group(0)");
    shader.push_str(
        "
        @group(0) @binding(9) var<storage,read_write> result: array<u32>;
        @compute @workgroup_size(1) fn read_slots() {
    ",
    );
    for (i, name) in names.iter().enumerate() {
        let base = pixels[i];
        let tail = base.map(|n| if n == 255 || n == 0 { n } else { n + 20 });
        let levels = [base.repeat(4), tail.to_vec()];
        let packing = channel_pack::detect(&levels, false);
        let (_, view) = upload(&gpu, 2, 2, &levels, packing);
        data.push((view, packing.swizzle()));
        for (k, lod) in ["0.0", "0.5", "1.0"].into_iter().enumerate() {
            let slot = expected.len();
            expected.push(u32::from_le_bytes(base.map(|n| {
                if n == 255 || n == 0 {
                    n
                } else {
                    n + 10 * k as u8
                }
            })));
            shader.push_str(&format!("result[{slot}] = pack4x8unorm(material_sample({i}u, textureSampleLevel(t_{name}, s_material, vec2<f32>(0.5), {lod})));\n"));
        }
    }
    shader.push('}');
    uniform.channels = material_channels(std::array::from_fn(|i| data[i].1));
    let module = d.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("material slot test"),
        source: wgpu::ShaderSource::Wgsl(shader.into()),
    });
    let pipeline = d.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
        label: None,
        layout: None,
        module: &module,
        entry_point: Some("read_slots"),
        compilation_options: Default::default(),
        cache: None,
    });
    let u = d.create_buffer_init(&wgpu::util::BufferInitDescriptor {
        label: None,
        contents: bytemuck::bytes_of(&uniform),
        usage: wgpu::BufferUsages::UNIFORM,
    });
    let size = (expected.len() * 4) as u64;
    let buffer = |usage| {
        d.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size,
            usage,
            mapped_at_creation: false,
        })
    };
    let out = buffer(wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC);
    let staging = buffer(wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST);
    let sampler = d.create_sampler(&wgpu::SamplerDescriptor {
        mipmap_filter: wgpu::MipmapFilterMode::Linear,
        min_filter: wgpu::FilterMode::Linear,
        ..Default::default()
    });
    let mut entries = vec![
        wgpu::BindGroupEntry {
            binding: 0,
            resource: u.as_entire_binding(),
        },
        wgpu::BindGroupEntry {
            binding: 6,
            resource: wgpu::BindingResource::Sampler(&sampler),
        },
        wgpu::BindGroupEntry {
            binding: 9,
            resource: out.as_entire_binding(),
        },
    ];
    for (binding, (v, _)) in [1, 2, 3, 4, 5, 7, 8].into_iter().zip(&data) {
        entries.push(wgpu::BindGroupEntry {
            binding,
            resource: wgpu::BindingResource::TextureView(v),
        });
    }
    let group = d.create_bind_group(&wgpu::BindGroupDescriptor {
        label: None,
        layout: &pipeline.get_bind_group_layout(0),
        entries: &entries,
    });
    let mut enc = d.create_command_encoder(&Default::default());
    {
        let mut pass = enc.begin_compute_pass(&Default::default());
        pass.set_pipeline(&pipeline);
        pass.set_bind_group(0, &group, &[]);
        pass.dispatch_workgroups(1, 1, 1);
    }
    enc.copy_buffer_to_buffer(&out, 0, &staging, 0, size);
    gpu.queue.submit([enc.finish()]);
    let (tx, rx) = std::sync::mpsc::channel();
    staging.slice(..).map_async(wgpu::MapMode::Read, move |r| {
        let _ = tx.send(r);
    });
    d.poll(wgpu::PollType::wait_indefinitely())?;
    rx.recv()??;
    let bytes = staging.slice(..).get_mapped_range()?;
    assert_eq!(bytemuck::cast_slice::<u8, u32>(&bytes), &expected);
    Ok(())
}
