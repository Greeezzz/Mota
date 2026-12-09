//! Gaussian blur, ported from the shader in the app's own effect definition
//! (`assets/effects/gaussianblur.xml`) so the radius and falloff match.
//!
//! Four passes, same as the original: downsample by 2 into a half-resolution
//! buffer, blur horizontally, blur vertically, then upscale into the result.
//! The kernel is the incremental-gaussian trick from the original: walk the
//! radius two taps at a time, folding each pair into one sample at its
//! weighted centre. That halves the texture fetches without changing the curve.
//!
//! What is *not* copied: the original assembles its shaders at runtime from
//! their own template language and ships them as GLSL. This is an independent
//! WGSL port written from the published formula.

use bytemuck::{Pod, Zeroable};

use crate::gpu::{Gpu, Texture};

/// The original's magic 1.14/4/3 factor, kept verbatim so the strength slider
/// means the same thing here as it does in the app.
const KERNEL_SCALE: f32 = 1.14 / 4.0 / 3.0;

#[repr(C)]
#[derive(Copy, Clone, Pod, Zeroable)]
struct Params {
    strength: f32,
    pass_index: u32,
    kernel: f32,
    _pad: f32,
}

const WGSL: &str = r#"
struct Params {
    strength: f32,
    pass_index: u32,
    kernel: f32,
    _pad: f32,
};

@group(0) @binding(0) var<uniform> u: Params;
@group(0) @binding(1) var samp: sampler;
@group(0) @binding(2) var t_input: texture_2d<f32>;
@group(0) @binding(3) var t_down: texture_2d<f32>;
@group(0) @binding(4) var t_hblur: texture_2d<f32>;
@group(0) @binding(5) var t_vblur: texture_2d<f32>;

struct VOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

@vertex
fn vs_main(@builtin(vertex_index) i: u32) -> VOut {
    var corners = array<vec2<f32>, 3>(
        vec2<f32>(-1.0, -1.0),
        vec2<f32>( 3.0, -1.0),
        vec2<f32>(-1.0,  3.0),
    );
    let xy = corners[i];
    var result: VOut;
    result.pos = vec4<f32>(xy, 0.0, 1.0);
    // Clip space is y-up, image rows are y-down.
    result.uv = vec2<f32>((xy.x + 1.0) * 0.5, 1.0 - (xy.y + 1.0) * 0.5);
    return result;
}

// WGSL has no assignment to a swizzle, so the original's `inc.xy *= inc.yz`
// needs to be spelled out component by component.
fn advance(inc: ptr<function, vec3<f32>>) {
    let nx = (*inc).x * (*inc).y;
    let ny = (*inc).y * (*inc).z;
    *inc = vec3<f32>(nx, ny, (*inc).z);
}

// The original's blurInternal(). Walks the kernel in steps of two, merging each
// adjacent pair (i, i+1) into a single sample placed at their weighted centre.
fn blur_internal(t: texture_2d<f32>, tex_offset: vec2<f32>, st: vec2<f32>, n: f32) -> vec4<f32> {
    if (u.strength <= 0.0) {
        return vec4<f32>(0.0, 0.0, 0.0, 0.0);
    }
    let adj_sigma = n / 2.14596602;

    var inc: vec3<f32>;
    inc.x = 1.0 / (sqrt(2.0 * 3.14159265) * adj_sigma);
    inc.y = exp(-0.5 / (adj_sigma * adj_sigma));
    inc.z = inc.y * inc.y;

    var avg = vec4<f32>(0.0, 0.0, 0.0, 0.0);
    var coefficient_sum = 0.0;

    avg += textureSampleLevel(t, samp, st, 0.0) * inc.x;
    coefficient_sum += inc.x;

    var i = 1.0;
    loop {
        if (i > n) { break; }
        let offset0 = i;
        let offset1 = i + 1.0;

        advance(&inc);
        coefficient_sum += 2.0 * inc.x;
        let weight0 = inc.x;

        advance(&inc);
        coefficient_sum += 2.0 * inc.x;
        let weight1 = inc.x;

        let weight_l = weight0 + weight1;
        let offset_l = (offset0 * weight0 + offset1 * weight1) / weight_l;
        avg += textureSampleLevel(t, samp, st - offset_l * tex_offset, 0.0) * weight_l;
        avg += textureSampleLevel(t, samp, st + offset_l * tex_offset, 0.0) * weight_l;

        i += 2.0;
    }

    return avg / coefficient_sum;
}

@fragment
fn fs_main(v: VOut) -> @location(0) vec4<f32> {
    let st = v.uv;
    switch u.pass_index {
        case 0u: {
            return textureSampleLevel(t_input, samp, st, 0.0);
        }
        case 1u: {
            let dx = 1.0 / f32(textureDimensions(t_down).x);
            return blur_internal(t_down, vec2<f32>(dx, 0.0), st, u.kernel);
        }
        case 2u: {
            let dy = 1.0 / f32(textureDimensions(t_hblur).y);
            if (u.strength <= 0.0) {
                return textureSampleLevel(t_input, samp, st, 0.0);
            }
            return blur_internal(t_hblur, vec2<f32>(0.0, dy), st, u.kernel);
        }
        default: {
            return textureSampleLevel(t_vblur, samp, st, 0.0);
        }
    }
}
"#;

/// Kills the read/write hazard that would otherwise make a pass sample the very
/// texture it is rendering into: the target slot is bound to a 1x1 stand-in.
fn empty_texture(gpu: &Gpu) -> Texture {
    gpu.upload(&crate::frame::Frame::filled(1, 1, [0, 0, 0, 0]))
}

/// Blurs `input` by `strength` (the effect's spinner value, 0.0 ..= 2.0).
///
/// A strength at or below zero returns the input untouched, matching the
/// original's short circuit.
pub fn gaussian_blur(gpu: &Gpu, input: &Texture, strength: f32) -> Texture {
    run(gpu, input, strength).out
}

/// Every intermediate buffer, so a test can say exactly which pass went wrong.
pub struct Stages {
    pub down: Texture,
    pub hblur: Texture,
    pub vblur: Texture,
    pub out: Texture,
}

pub fn run(gpu: &Gpu, input: &Texture, strength: f32) -> Stages {
    if strength <= 0.0 {
        let copy_of_input = gpu.texture(input.width, input.height);
        copy(gpu, input, &copy_of_input);
        // Callers read `out`, so that is the copy; the other stages are unused
        // placeholders kept so the struct shape stays uniform.
        return Stages {
            down: gpu.texture(input.width, input.height),
            hblur: gpu.texture(input.width, input.height),
            vblur: gpu.texture(input.width, input.height),
            out: copy_of_input,
        };
    }

    let half_w = input.width.div_ceil(2).max(1);
    let half_h = input.height.div_ceil(2).max(1);

    let down = gpu.texture(half_w, half_h);
    let hblur = gpu.texture(half_w, half_h);
    let vblur = gpu.texture(half_w, half_h);
    let out = gpu.texture(input.width, input.height);
    let dummy = empty_texture(gpu);

    // Radius in half-resolution texels, from the original's formula:
    // strength / 2 * 1.14/4/3 * length(preview size in pixels).
    let preview_len = ((input.width * input.width + input.height * input.height) as f32).sqrt();
    let kernel = strength / 2.0 * KERNEL_SCALE * preview_len;

    let module = gpu
        .device
        .create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("gaussian_blur"),
            source: wgpu::ShaderSource::Wgsl(WGSL.into()),
        });

    let bgl = gpu
        .device
        .create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("gaussian_blur bgl"),
            entries: &[
                uniform_entry(0),
                sampler_entry(1),
                texture_entry(2),
                texture_entry(3),
                texture_entry(4),
                texture_entry(5),
            ],
        });

    let layout = gpu
        .device
        .create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("gaussian_blur layout"),
            bind_group_layouts: &[Some(&bgl)],
            immediate_size: 0,
        });

    let pipeline = gpu
        .device
        .create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("gaussian_blur pipeline"),
            layout: Some(&layout),
            vertex: wgpu::VertexState {
                module: &module,
                entry_point: Some("vs_main"),
                compilation_options: Default::default(),
                buffers: &[],
            },
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            fragment: Some(wgpu::FragmentState {
                module: &module,
                entry_point: Some("fs_main"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format: crate::gpu::FORMAT,
                    blend: None,
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            cache: None,
            multiview_mask: None,
        });

    let sampler = gpu.device.create_sampler(&wgpu::SamplerDescriptor {
        label: Some("gaussian_blur sampler"),
        address_mode_u: wgpu::AddressMode::ClampToEdge,
        address_mode_v: wgpu::AddressMode::ClampToEdge,
        address_mode_w: wgpu::AddressMode::ClampToEdge,
        mag_filter: wgpu::FilterMode::Linear,
        min_filter: wgpu::FilterMode::Linear,
        ..Default::default()
    });

    // Each pass writes somewhere different; the slot for that pass's own target
    // gets the dummy so nothing is sampled while it is being written.
    let passes: [(&Texture, [&Texture; 4], u32); 4] = [
        (&down, [input, &dummy, &dummy, &dummy], 0),
        (&hblur, [input, &down, &dummy, &dummy], 1),
        (&vblur, [input, &down, &hblur, &dummy], 2),
        (&out, [input, &down, &hblur, &vblur], 3),
    ];

    let mut encoder = gpu
        .device
        .create_command_encoder(&wgpu::CommandEncoderDescriptor::default());

    for (target, textures, pass_index) in passes {
        let params = Params {
            strength,
            pass_index,
            kernel,
            _pad: 0.0,
        };
        let buffer = gpu.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("gaussian_blur params"),
            size: std::mem::size_of::<Params>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        gpu.queue
            .write_buffer(&buffer, 0, bytemuck::bytes_of(&params));

        let bind_group = gpu.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("gaussian_blur bind group"),
            layout: &bgl,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: buffer.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(&sampler),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::TextureView(&textures[0].view),
                },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: wgpu::BindingResource::TextureView(&textures[1].view),
                },
                wgpu::BindGroupEntry {
                    binding: 4,
                    resource: wgpu::BindingResource::TextureView(&textures[2].view),
                },
                wgpu::BindGroupEntry {
                    binding: 5,
                    resource: wgpu::BindingResource::TextureView(&textures[3].view),
                },
            ],
        });

        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("gaussian_blur pass"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &target.view,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                    store: wgpu::StoreOp::Store,
                },
                depth_slice: None,
            })],
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
            ..Default::default()
        });
        pass.set_pipeline(&pipeline);
        pass.set_bind_group(0, &bind_group, &[]);
        pass.draw(0..3, 0..1);
    }

    gpu.queue.submit([encoder.finish()]);
    Stages {
        down,
        hblur,
        vblur,
        out,
    }
}

fn copy(gpu: &Gpu, from: &Texture, to: &Texture) {
    let mut encoder = gpu
        .device
        .create_command_encoder(&wgpu::CommandEncoderDescriptor::default());
    encoder.copy_texture_to_texture(
        wgpu::TexelCopyTextureInfo {
            texture: &from.texture,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        wgpu::TexelCopyTextureInfo {
            texture: &to.texture,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        wgpu::Extent3d {
            width: from.width,
            height: from.height,
            depth_or_array_layers: 1,
        },
    );
    gpu.queue.submit([encoder.finish()]);
}

fn uniform_entry(binding: u32) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::FRAGMENT,
        ty: wgpu::BindingType::Buffer {
            ty: wgpu::BufferBindingType::Uniform,
            has_dynamic_offset: false,
            min_binding_size: None,
        },
        count: None,
    }
}

fn sampler_entry(binding: u32) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::FRAGMENT,
        ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
        count: None,
    }
}

fn texture_entry(binding: u32) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::FRAGMENT,
        ty: wgpu::BindingType::Texture {
            sample_type: wgpu::TextureSampleType::Float { filterable: true },
            view_dimension: wgpu::TextureViewDimension::D2,
            multisampled: false,
        },
        count: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::frame::Frame;
    use std::sync::OnceLock;

    /// One device for the whole test binary: creating several Vulkan instances
    /// concurrently is racy, and the passes are independent anyway.
    fn gpu() -> &'static Gpu {
        static GPU: OnceLock<Gpu> = OnceLock::new();
        GPU.get_or_init(|| Gpu::new().expect("no GPU adapter available"))
    }

    #[test]
    fn shader_parses() {
        let gpu = gpu();
        let guard = gpu.device.push_error_scope(wgpu::ErrorFilter::Validation);
        let m = gpu
            .device
            .create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some("probe"),
                source: wgpu::ShaderSource::Wgsl(WGSL.into()),
            });
        if let Some(e) = pollster::block_on(guard.pop()) {
            let info = pollster::block_on(m.get_compilation_info());
            panic!("WGSL ERROR: {e}\n{info:#?}");
        }
    }

    /// A solid white square on black. Realistic content: after blurring, most
    /// pixels are far above the 1/255 floor, so a conservation check means
    /// something (a one-pixel delta does not survive 8-bit readback).
    fn square_image(n: u32, half: u32) -> Frame {
        let mut f = Frame::new(n, n);
        let c = n / 2;
        for y in (c - half)..(c + half) {
            for x in (c - half)..(c + half) {
                f.set(x, y, [255, 255, 255, 255]);
            }
        }
        f
    }

    #[test]
    fn blur_spreads_and_conserves() {
        let gpu = gpu();
        let n = 192u32;
        let src = square_image(n, 20);
        let c = n / 2;

        let input = gpu.upload(&src);
        let out = gpu.read(&gaussian_blur(gpu, &input, 0.6));

        // The block is wide compared with the radius, so the core holds up.
        let core = out.get(c, c)[0];
        assert!(core > 200, "core should stay bright, got {core}");

        // The hard step becomes a gradient that falls off with distance.
        let near = out.get(c + 16, c)[0];
        let edge = out.get(c + 22, c)[0];
        let far = out.get(c + 40, c)[0];
        assert!(
            near >= edge,
            "edge should fall off: near={near} edge={edge}"
        );
        assert!(edge > 0, "light should bleed past the edge, got {edge}");
        assert!(far < edge, "falloff should continue: far={far} edge={edge}");
        assert_eq!(out.get(c + 80, c)[0], 0, "nothing that far out");

        // Redistributed, not created or destroyed. Edges clamp, so allow a little.
        let before = src.channel_sum(0) as f64;
        let after = out.channel_sum(0) as f64;
        let err = (after - before).abs() / before;
        assert!(err < 0.05, "energy drifted by {:.1}%", err * 100.0);

        // Far corner stays dark.
        assert_eq!(out.get(2, 2)[0], 0, "corner should stay black");
    }

    /// The original short-circuits at strength 0 and returns its input.
    #[test]
    fn zero_strength_is_identity() {
        let gpu = gpu();
        let mut src = Frame::new(32, 32);
        src.set(5, 7, [10, 200, 30, 255]);
        let input = gpu.upload(&src);
        let out = gpu.read(&gaussian_blur(gpu, &input, 0.0));
        assert_eq!(out.get(5, 7), [10, 200, 30, 255]);
    }

    /// More strength must mean a wider spread, not just a dimmer core.
    #[test]
    fn larger_strength_spreads_further() {
        let gpu = gpu();
        let n = 224u32;
        let src = square_image(n, 12);
        let c = n / 2;
        let input = gpu.upload(&src);

        let weak = gpu.read(&gaussian_blur(gpu, &input, 0.15));
        let strong = gpu.read(&gaussian_blur(gpu, &input, 0.8));

        let probe = c + 22;
        assert!(
            strong.get(probe, c)[0] > weak.get(probe, c)[0],
            "strong blur should reach further: weak={} strong={}",
            weak.get(probe, c)[0],
            strong.get(probe, c)[0]
        );
        assert!(
            strong.get(c, c)[0] < weak.get(c, c)[0],
            "strong blur should flatten the core more"
        );
    }

    /// The renderer must survive being handed an image it cannot blur out of
    /// existence: an all-white frame stays all-white.
    #[test]
    fn uniform_field_is_unchanged() {
        let gpu = gpu();
        let src = Frame::filled(64, 64, [128, 128, 128, 255]);
        let input = gpu.upload(&src);
        let out = gpu.read(&gaussian_blur(gpu, &input, 0.5));
        let mid = out.get(32, 32)[0];
        assert!(
            mid.abs_diff(128) <= 2,
            "uniform field should survive a blur, got {mid}"
        );
    }
}
