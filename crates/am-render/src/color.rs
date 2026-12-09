//! Single-pass colour effects: brightness/contrast, posterize, invert and RGB
//! split. These are transcribed from the GLSL in the app's own effect
//! definitions rather than written from scratch, so the numbers mean what the
//! sliders say.
//!
//! Every one of them is written against **premultiplied** colour — that is why
//! `invert` computes `alpha - channel` and `brightness-contrast-2` scales by
//! `alpha`. Our pipeline stores premultiplied too, so they slot in unchanged
//! with no conversion on either side.
//!
//! One pipeline serves all four. They differ only in the maths inside the
//! fragment shader, which is selected by `kind`, so adding the next colour
//! effect is a new `case` plus one enum variant — no new bind group, no new
//! buffer layout.

use bytemuck::{Pod, Zeroable};

use crate::gpu::{sampler_entry, texture_entry, uniform_entry, Gpu, Texture};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ColorKind {
    /// `brightness-contrast-2`: `a`: brightness, contrast.
    BrightnessContrast,
    /// `posterize`: `a`: step count, offset.
    Posterize,
    /// `invert`: `a`: invert red, green, blue (1.0 = yes).
    Invert,
    /// `rgbsep`: `a`: strength, angle, centre channel (0=R,1=G,2=B), mode.
    RgbSep,
}

impl ColorKind {
    fn code(self) -> u32 {
        match self {
            ColorKind::BrightnessContrast => 0,
            ColorKind::Posterize => 1,
            ColorKind::Invert => 2,
            ColorKind::RgbSep => 3,
        }
    }
}

#[repr(C)]
#[derive(Copy, Clone, Pod, Zeroable)]
struct Params {
    kind: u32,
    _pad: [u32; 3],
    a: [f32; 4],
}

const WGSL: &str = r#"
struct Params {
    kind: u32,
    _pad0: u32,
    _pad1: u32,
    _pad2: u32,
    a: vec4<f32>,
};

@group(0) @binding(0) var<uniform> u: Params;
@group(0) @binding(1) var samp: sampler;
@group(0) @binding(2) var t_input: texture_2d<f32>;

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
    result.uv = vec2<f32>((xy.x + 1.0) * 0.5, 1.0 - (xy.y + 1.0) * 0.5);
    return result;
}

// GLSL matrices are column-major, so the original's `rgb * rgb2yuv` is a dot
// product against each column. Spelled out as dots to avoid transposing by hand.
fn rgb2yuv(c: vec3<f32>) -> vec3<f32> {
    return vec3<f32>(
        dot(c, vec3<f32>( 0.29900,  0.58700,  0.11400)),
        dot(c, vec3<f32>(-0.14713, -0.28886,  0.43600)),
        dot(c, vec3<f32>( 0.61500, -0.51499, -0.10001)),
    );
}

fn yuv2rgb(y: vec3<f32>) -> vec3<f32> {
    return vec3<f32>(
        y.x + 1.13983 * y.z,
        y.x - 0.39465 * y.y - 0.58060 * y.z,
        y.x + 2.03211 * y.y,
    );
}

const LUMINANCE: vec3<f32> = vec3<f32>(0.2126, 0.7152, 0.0722);

@fragment
fn fs_main(v: VOut) -> @location(0) vec4<f32> {
    let mid = textureSampleLevel(t_input, samp, v.uv, 0.0);

    switch u.kind {
        case 0u: {
            let brightness = u.a.x;
            let contrast = u.a.y;
            let alpha = mid.a;
            var yuv = rgb2yuv(mid.rgb);
            yuv.x = (yuv.x - 0.5 * alpha) * (contrast + 1.0) + 0.5 * alpha + brightness * alpha;
            return vec4<f32>(yuv2rgb(yuv), alpha);
        }
        case 1u: {
            let steps = max(u.a.x, 1.0);
            let offset = u.a.y + 0.05;
            var c = mid.rgb * steps + offset;
            c = floor(c) - offset;
            return vec4<f32>(c / steps, mid.a);
        }
        case 2u: {
            let alpha = mid.a;
            var c = mid.rgb;
            if (u.a.x > 0.5) { c.r = alpha - c.r; }
            if (u.a.y > 0.5) { c.g = alpha - c.g; }
            if (u.a.z > 0.5) { c.b = alpha - c.b; }
            return vec4<f32>(c, alpha);
        }
        case 3u: {
            let rad = u.a.y * 0.0174533;
            let adj = u.a.x / 8.0;
            let off = vec2<f32>(cos(rad) * adj, -sin(rad) * adj);
            let low = textureSampleLevel(t_input, samp, v.uv - off, 0.0);
            let high = textureSampleLevel(t_input, samp, v.uv + off, 0.0);

            let centre = u32(round(u.a.z));
            var c: vec3<f32>;
            if (centre == 0u) {
                c = vec3<f32>(mid.r, low.g, high.b);
            } else if (centre == 1u) {
                c = vec3<f32>(low.r, mid.g, high.b);
            } else {
                c = vec3<f32>(low.r, high.g, mid.b);
            }

            let mode = u32(round(u.a.w));
            if (mode == 0u) {
                // "mask"
                return vec4<f32>(c * mid.a, mid.a);
            } else if (mode == 1u) {
                // "luma": lay the split channels over their own luminance
                let lum = dot(LUMINANCE * mid.rgb, vec3<f32>(1.0));
                let m = c / 3.0;
                let m_alpha = (c.r + c.g + c.b) / 3.0;
                return vec4<f32>(vec3<f32>(lum) + m * (1.0 - lum), lum + m_alpha * (1.0 - lum));
            } else if (mode == 2u) {
                // "light": the default
                return vec4<f32>(c, mid.a);
            }
            // "dark": fade by the average of the three samples' coverage
            let k = (low.a + mid.a + high.a) / 3.0;
            return vec4<f32>(c * k, k);
        }
        default: {
            return mid;
        }
    }
}
"#;

/// Runs `kind` over `input`. `a` carries the effect's scalars, meaning depends
/// on the variant (see [`ColorKind`]).
pub fn apply_color(gpu: &Gpu, input: &Texture, kind: ColorKind, a: [f32; 4]) -> Texture {
    let out = gpu.texture(input.width, input.height);

    // ponytail: pipeline rebuilt per call. Effect chains are short and this
    // runs once per layer per frame at preview resolution; cache it if the
    // exporter ever turns this into the bottleneck.
    let module = gpu
        .device
        .create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("color_effect"),
            source: wgpu::ShaderSource::Wgsl(WGSL.into()),
        });

    let bgl = gpu
        .device
        .create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("color_effect bgl"),
            entries: &[uniform_entry(0), sampler_entry(1), texture_entry(2)],
        });

    let layout = gpu
        .device
        .create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("color_effect layout"),
            bind_group_layouts: &[Some(&bgl)],
            immediate_size: 0,
        });

    let pipeline = gpu
        .device
        .create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("color_effect pipeline"),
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
        label: Some("color_effect sampler"),
        address_mode_u: wgpu::AddressMode::ClampToEdge,
        address_mode_v: wgpu::AddressMode::ClampToEdge,
        address_mode_w: wgpu::AddressMode::ClampToEdge,
        mag_filter: wgpu::FilterMode::Linear,
        min_filter: wgpu::FilterMode::Linear,
        ..Default::default()
    });

    let params = Params {
        kind: kind.code(),
        _pad: [0; 3],
        a,
    };
    let buffer = gpu.device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("color_effect params"),
        size: std::mem::size_of::<Params>() as u64,
        usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    gpu.queue
        .write_buffer(&buffer, 0, bytemuck::bytes_of(&params));

    let bind_group = gpu.device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("color_effect bind group"),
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
                resource: wgpu::BindingResource::TextureView(&input.view),
            },
        ],
    });

    let mut encoder = gpu
        .device
        .create_command_encoder(&wgpu::CommandEncoderDescriptor::default());
    {
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("color_effect pass"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &out.view,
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

    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::frame::Frame;
    use std::sync::OnceLock;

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

    /// Invert is written `alpha - channel`, so opaque white must become opaque
    /// black — and the alpha must survive, which is what premultiplied maths
    /// gets wrong if you port it carelessly.
    #[test]
    fn invert_flips_colour_but_not_alpha() {
        let gpu = gpu();
        let src = Frame::filled(16, 16, [255, 255, 255, 255]);
        let input = gpu.upload(&src);
        let out = gpu.read(&apply_color(gpu, &input, ColorKind::Invert, [1.0; 4]));
        assert_eq!(out.get(8, 8), [0, 0, 0, 255]);
    }

    /// Turning off two channels and leaving one on must leave that channel be.
    #[test]
    fn invert_is_per_channel() {
        let gpu = gpu();
        let src = Frame::filled(16, 16, [255, 0, 255, 255]);
        let input = gpu.upload(&src);
        let out = gpu.read(&apply_color(
            gpu,
            &input,
            ColorKind::Invert,
            [0.0, 1.0, 0.0, 0.0],
        ));
        // Red off, green on, blue off. Green was 0, opaque, so it becomes 255.
        assert_eq!(out.get(8, 8), [255, 255, 255, 255]);
    }

    #[test]
    fn posterize_quantises_to_the_step_count() {
        let gpu = gpu();
        let mut src = Frame::new(256, 1);
        for x in 0..256u32 {
            src.set(x, 0, [x as u8, x as u8, x as u8, 255]);
        }
        let input = gpu.upload(&src);
        let out = gpu.read(&apply_color(
            gpu,
            &input,
            ColorKind::Posterize,
            [4.0, 0.0, 0.0, 0.0],
        ));

        let levels: std::collections::BTreeSet<u8> = (0..256).map(|x| out.get(x, 0)[0]).collect();
        assert!(
            levels.len() <= 5,
            "4 steps should collapse 256 shades to at most 5 bands, got {}",
            levels.len()
        );
        assert!(
            levels.len() >= 3,
            "and should not collapse it to a single band"
        );
        assert_eq!(out.get(0, 0)[0], 0, "black stays black");
    }

    #[test]
    fn brightness_moves_the_mean_both_ways() {
        let gpu = gpu();
        let src = Frame::filled(32, 32, [128, 128, 128, 255]);
        let input = gpu.upload(&src);

        let mean = |a: [f32; 4]| -> f32 {
            let out = gpu.read(&apply_color(gpu, &input, ColorKind::BrightnessContrast, a));
            let pixels = out.data.as_chunks::<4>().0;
            pixels.iter().map(|p| p[0] as f32).sum::<f32>() / pixels.len() as f32
        };

        let up = mean([0.5, 0.0, 0.0, 0.0]);
        let flat = mean([0.0, 0.0, 0.0, 0.0]);
        let down = mean([-0.5, 0.0, 0.0, 0.0]);

        assert!(
            up > flat + 20.0,
            "brightness +0.5 should lift: {up} vs {flat}"
        );
        assert!(
            down < flat - 20.0,
            "brightness -0.5 should drop: {down} vs {flat}"
        );
    }

    #[test]
    fn contrast_pushes_away_from_mid_grey() {
        let gpu = gpu();
        let mut src = Frame::new(2, 1);
        src.set(0, 0, [64, 64, 64, 255]); // dark
        src.set(1, 0, [192, 192, 192, 255]); // light
        let input = gpu.upload(&src);

        let flat = gpu.read(&apply_color(
            gpu,
            &input,
            ColorKind::BrightnessContrast,
            [0.0, 0.0, 0.0, 0.0],
        ));
        let punchy = gpu.read(&apply_color(
            gpu,
            &input,
            ColorKind::BrightnessContrast,
            [0.0, 1.0, 0.0, 0.0],
        ));

        assert!(
            punchy.get(0, 0)[0] < flat.get(0, 0)[0],
            "darks should darken"
        );
        assert!(
            punchy.get(1, 0)[0] > flat.get(1, 0)[0],
            "lights should lighten"
        );
    }

    /// The point of the effect: one colour channel is displaced from the others.
    /// A red bar on opaque black, centred on green, must smear its red sideways
    /// while green and blue stay empty.
    #[test]
    fn rgb_split_displaces_a_channel() {
        let gpu = gpu();
        let (w, h) = (128u32, 32u32);
        let mut src = Frame::new(w, h);
        for y in 0..h {
            for x in 56..72 {
                src.set(x, y, [255, 0, 0, 255]);
            }
        }
        let input = gpu.upload(&src);

        let out = gpu.read(&apply_color(
            gpu,
            &input,
            ColorKind::RgbSep,
            // strength is a fraction of the frame, so 0.15 is ~2.4 px at this
            // width — the app's own default, and roughly how it is used.
            [0.15, 0.0, 1.0, 2.0], // angle 0, centre green, "light" mode
        ));

        // Past the bar's right edge there must now be red, and still no green.
        let smear = out.get(74, 16);
        assert!(
            smear[0] > 0,
            "red should smear past the edge, got {smear:?}"
        );
        assert_eq!(smear[1], 0, "green must not appear, got {smear:?}");
        assert_eq!(smear[2], 0, "blue must not appear, got {smear:?}");

        // Far from the bar nothing should reach.
        assert_eq!(out.get(90, 16)[0], 0, "the smear must stay local");
    }
}
