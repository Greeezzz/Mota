//! Headless wgpu device and the texture plumbing shared by every effect.

use crate::frame::Frame;

/// Every texture in the pipeline is 16-bit float, not 8-bit. Effects stack:
/// a blur feeding another blur feeding a colour grade. With 8-bit intermediates
/// the rounding error compounds and small values — a thin glow, a soft shadow
/// tail — quantise to zero. This is why the buffers are float even though the
/// images going in and out are ordinary sRGB bytes.
pub const FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba16Float;

/// Bytes per pixel of [`FORMAT`].
pub const BYTES_PER_PIXEL: usize = 8;

pub struct Gpu {
    pub device: wgpu::Device,
    pub queue: wgpu::Queue,
    pub adapter_info: wgpu::AdapterInfo,
    /// The one pipeline every colour effect renders through. They are all the
    /// same WGSL module switched on a uniform, so compiling it per pass was
    /// pure waste — and the exporter runs thousands of passes.
    color_pipeline: std::sync::Mutex<Option<std::sync::Arc<ColorPipeline>>>,
    /// The two passes that move pixels between 8-bit and the float working
    /// format, built on first use.
    convert: std::sync::Mutex<Option<std::sync::Arc<Convert>>>,
}

/// Turns bytes into floats and back on the graphics card.
///
/// A frame crossed the bus as half floats, 16 MB each way for a 1080x1920
/// canvas, after the processor had widened it (and before it narrowed it
/// again). Sent as bytes it is half that, and the card does the conversion
/// with the same rounding the lookup tables below use.
pub(crate) struct Convert {
    bgl: wgpu::BindGroupLayout,
    widen: wgpu::RenderPipeline,
    narrow: wgpu::RenderPipeline,
}

const CONVERT_WGSL: &str = r#"
@group(0) @binding(0) var src: texture_2d<f32>;

struct VOut { @builtin(position) pos: vec4<f32> };

@vertex
fn vs_main(@builtin(vertex_index) i: u32) -> VOut {
    var corners = array<vec2<f32>, 3>(
        vec2<f32>(-1.0, -1.0),
        vec2<f32>( 3.0, -1.0),
        vec2<f32>(-1.0,  3.0),
    );
    var out: VOut;
    out.pos = vec4<f32>(corners[i], 0.0, 1.0);
    return out;
}

@fragment
fn fs_widen(v: VOut) -> @location(0) vec4<f32> {
    return textureLoad(src, vec2<i32>(v.pos.xy), 0);
}

@fragment
fn fs_narrow(v: VOut) -> @location(0) vec4<f32> {
    return clamp(textureLoad(src, vec2<i32>(v.pos.xy), 0), vec4<f32>(0.0), vec4<f32>(1.0));
}
"#;

/// `MOTA_CPU_CONVERT=1` goes back to converting on the processor: a way to
/// compare the two on a machine, and a way out on a driver that misbehaves.
fn cpu_convert() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("MOTA_CPU_CONVERT").is_some())
}

/// What a colour pass needs, built once per device.
pub(crate) struct ColorPipeline {
    pub bgl: wgpu::BindGroupLayout,
    pub pipeline: wgpu::RenderPipeline,
}

/// The three bind-group entries every effect pass needs: one uniform block, one
/// filtering sampler, one input texture. Effect modules bind them in that order
/// starting at binding 0, so the layouts are shared instead of copied.
pub(crate) fn uniform_entry(binding: u32) -> wgpu::BindGroupLayoutEntry {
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

pub(crate) fn sampler_entry(binding: u32) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::FRAGMENT,
        ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
        count: None,
    }
}

pub(crate) fn texture_entry(binding: u32) -> wgpu::BindGroupLayoutEntry {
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

pub struct Texture {
    pub texture: wgpu::Texture,
    pub view: wgpu::TextureView,
    pub width: u32,
    pub height: u32,
}

/// One device for the whole test binary. Creating several Vulkan instances
/// concurrently is racy — one of them loses and reports no adapter — and the
/// effects are independent anyway.
#[cfg(test)]
pub(crate) fn test_gpu() -> &'static Gpu {
    use std::sync::OnceLock;
    static GPU: OnceLock<Gpu> = OnceLock::new();
    GPU.get_or_init(|| Gpu::new().expect("no GPU adapter available"))
}

impl Gpu {
    /// Opens a device. Returns `None` when the machine has no usable adapter,
    /// so callers can fall back to drawing without effects.
    pub fn new() -> Option<Self> {
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
        let adapter =
            pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions::default()))
                .ok()?;
        let adapter_info = adapter.get_info();
        let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            label: Some("am-render"),
            ..Default::default()
        }))
        .ok()?;
        Some(Self {
            device,
            queue,
            adapter_info,
            color_pipeline: std::sync::Mutex::new(None),
            convert: std::sync::Mutex::new(None),
        })
    }

    /// The shared colour-effect pipeline, built on first use.
    pub(crate) fn color_pipeline(&self) -> std::sync::Arc<ColorPipeline> {
        let mut slot = match self.color_pipeline.lock() {
            Ok(slot) => slot,
            Err(poisoned) => poisoned.into_inner(),
        };
        if let Some(pipeline) = slot.as_ref() {
            return std::sync::Arc::clone(pipeline);
        }
        let built = std::sync::Arc::new(crate::color::build_pipeline(self));
        *slot = Some(std::sync::Arc::clone(&built));
        built
    }

    fn convert(&self) -> std::sync::Arc<Convert> {
        let mut slot = match self.convert.lock() {
            Ok(slot) => slot,
            Err(poisoned) => poisoned.into_inner(),
        };
        if let Some(built) = slot.as_ref() {
            return std::sync::Arc::clone(built);
        }
        let module = self
            .device
            .create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some("convert"),
                source: wgpu::ShaderSource::Wgsl(CONVERT_WGSL.into()),
            });
        let bgl = self
            .device
            .create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("convert bgl"),
                entries: &[texture_entry(0)],
            });
        let layout = self
            .device
            .create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("convert layout"),
                bind_group_layouts: &[Some(&bgl)],
                immediate_size: 0,
            });
        let make = |entry: &str, format: wgpu::TextureFormat| {
            self.device
                .create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                    label: Some("convert pipeline"),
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
                        entry_point: Some(entry),
                        compilation_options: Default::default(),
                        targets: &[Some(wgpu::ColorTargetState {
                            format,
                            blend: None,
                            write_mask: wgpu::ColorWrites::ALL,
                        })],
                    }),
                    cache: None,
                    multiview_mask: None,
                })
        };
        let built = std::sync::Arc::new(Convert {
            widen: make("fs_widen", FORMAT),
            narrow: make("fs_narrow", wgpu::TextureFormat::Rgba8Unorm),
            bgl,
        });
        *slot = Some(std::sync::Arc::clone(&built));
        built
    }

    /// One full-frame pass: `from` is read pixel for pixel, `to` is written.
    fn convert_pass(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        pipeline: &wgpu::RenderPipeline,
        bgl: &wgpu::BindGroupLayout,
        from: &wgpu::TextureView,
        to: &wgpu::TextureView,
    ) {
        let group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("convert bind group"),
            layout: bgl,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::TextureView(from),
            }],
        });
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("convert pass"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: to,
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
        pass.set_pipeline(pipeline);
        pass.set_bind_group(0, &group, &[]);
        pass.draw(0..3, 0..1);
    }

    pub fn texture(&self, width: u32, height: u32) -> Texture {
        let texture = self.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("am-render texture"),
            size: wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: FORMAT,
            usage: wgpu::TextureUsages::TEXTURE_BINDING
                | wgpu::TextureUsages::RENDER_ATTACHMENT
                | wgpu::TextureUsages::COPY_SRC
                | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
            texture_binding_view_dimension: None,
        });
        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        Texture {
            texture,
            view,
            width,
            height,
        }
    }

    /// Uploads 8-bit pixels, widening them to the float working format.
    pub fn upload(&self, frame: &Frame) -> Texture {
        if cpu_convert() || frame.width == 0 || frame.height == 0 {
            return self.upload_on_cpu(frame);
        }
        let tex = self.texture(frame.width, frame.height);
        let bytes = self.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("am-render upload"),
            size: wgpu::Extent3d {
                width: frame.width,
                height: frame.height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
            texture_binding_view_dimension: None,
        });
        self.queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &bytes,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            &frame.data,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(frame.width * 4),
                rows_per_image: Some(frame.height),
            },
            wgpu::Extent3d {
                width: frame.width,
                height: frame.height,
                depth_or_array_layers: 1,
            },
        );
        let convert = self.convert();
        let view = bytes.create_view(&wgpu::TextureViewDescriptor::default());
        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor::default());
        self.convert_pass(&mut encoder, &convert.widen, &convert.bgl, &view, &tex.view);
        self.queue.submit([encoder.finish()]);
        tex
    }

    /// [`Gpu::upload`] with the widening done on the processor.
    pub(crate) fn upload_on_cpu(&self, frame: &Frame) -> Texture {
        let tex = self.texture(frame.width, frame.height);
        let wide = widen(frame);
        self.queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &tex.texture,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            &wide,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(frame.width * BYTES_PER_PIXEL as u32),
                rows_per_image: Some(frame.height),
            },
            wgpu::Extent3d {
                width: frame.width,
                height: frame.height,
                depth_or_array_layers: 1,
            },
        );
        tex
    }

    /// Reads back to 8-bit pixels for display or encoding.
    pub fn read(&self, tex: &Texture) -> Frame {
        if cpu_convert() || tex.width == 0 || tex.height == 0 {
            return self.read_on_cpu(tex);
        }
        let mut frame = Frame::new(tex.width, tex.height);
        let row = tex.width as usize * 4;
        let padded = row.div_ceil(256) * 256;
        let bytes = self.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("am-render readback"),
            size: wgpu::Extent3d {
                width: tex.width,
                height: tex.height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
            texture_binding_view_dimension: None,
        });
        let buffer = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("readback"),
            size: (padded * tex.height as usize) as u64,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let convert = self.convert();
        let view = bytes.create_view(&wgpu::TextureViewDescriptor::default());
        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor::default());
        self.convert_pass(&mut encoder, &convert.narrow, &convert.bgl, &tex.view, &view);
        encoder.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo {
                texture: &bytes,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::TexelCopyBufferInfo {
                buffer: &buffer,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(padded as u32),
                    rows_per_image: Some(tex.height),
                },
            },
            wgpu::Extent3d {
                width: tex.width,
                height: tex.height,
                depth_or_array_layers: 1,
            },
        );
        self.queue.submit([encoder.finish()]);
        let slice = buffer.slice(..);
        slice.map_async(wgpu::MapMode::Read, |r| r.expect("map failed"));
        self.device
            .poll(wgpu::PollType::wait_indefinitely())
            .expect("poll");
        let mapped = slice.get_mapped_range().expect("mapped range");
        for (y, out) in frame.data.chunks_exact_mut(row).enumerate() {
            out.copy_from_slice(&mapped[y * padded..y * padded + row]);
        }
        drop(mapped);
        buffer.unmap();
        frame
    }

    /// [`Gpu::read`] with the narrowing done on the processor.
    pub(crate) fn read_on_cpu(&self, tex: &Texture) -> Frame {
        let mut frame = Frame::new(tex.width, tex.height);
        let unpadded = tex.width as usize * BYTES_PER_PIXEL;
        let padded = unpadded.div_ceil(256) * 256;
        let buffer = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("readback"),
            size: (padded * tex.height as usize) as u64,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });

        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor::default());
        encoder.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo {
                texture: &tex.texture,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::TexelCopyBufferInfo {
                buffer: &buffer,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(padded as u32),
                    rows_per_image: Some(tex.height),
                },
            },
            wgpu::Extent3d {
                width: tex.width,
                height: tex.height,
                depth_or_array_layers: 1,
            },
        );
        self.queue.submit([encoder.finish()]);

        let slice = buffer.slice(..);
        slice.map_async(wgpu::MapMode::Read, |r| r.expect("map failed"));
        self.device
            .poll(wgpu::PollType::wait_indefinitely())
            .expect("poll");
        let mapped = slice.get_mapped_range().expect("mapped range");

        narrow(&mapped, padded, &mut frame);
        drop(mapped);
        buffer.unmap();
        frame
    }
}

/// Splits `out` into bands of whole rows and runs `work(first_row, band)` on
/// each band, one band per core. Every conversion below touches each pixel
/// once and independently, and a 1080x1920 frame is eight million bytes: on
/// one core that was the larger part of an effect's time, with the graphics
/// card idle.
fn spread(out: &mut [u8], row_bytes: usize, work: impl Fn(usize, &mut [u8]) + Sync) {
    let rows = out.len().checked_div(row_bytes).unwrap_or(0);
    if rows == 0 {
        return;
    }
    let cores = std::thread::available_parallelism().map_or(1, |n| n.get());
    let per = rows.div_ceil(cores.min(rows));
    if per >= rows {
        work(0, out);
        return;
    }
    std::thread::scope(|scope| {
        for (n, band) in out.chunks_mut(per * row_bytes).enumerate() {
            let work = &work;
            scope.spawn(move || work(n * per, band));
        }
    });
}

/// The half-float bits of `byte / 255`, for every byte.
fn widen_table() -> &'static [u16; 256] {
    static TABLE: std::sync::OnceLock<[u16; 256]> = std::sync::OnceLock::new();
    TABLE.get_or_init(|| {
        let mut table = [0u16; 256];
        for (byte, bits) in table.iter_mut().enumerate() {
            *bits = half::f16::from_f32(byte as f32 / 255.0).to_bits();
        }
        table
    })
}

/// The byte a half-float's bits turn into: clamped to 0..1, scaled, rounded.
fn narrow_table() -> &'static [u8] {
    static TABLE: std::sync::OnceLock<Vec<u8>> = std::sync::OnceLock::new();
    TABLE.get_or_init(|| {
        (0..=u16::MAX)
            .map(|bits| (half::f16::from_bits(bits).to_f32().clamp(0.0, 1.0) * 255.0 + 0.5) as u8)
            .collect()
    })
}

/// 8-bit pixels as little-endian half floats.
pub(crate) fn widen(frame: &Frame) -> Vec<u8> {
    let table = widen_table();
    let mut wide = vec![0u8; frame.data.len() * 2];
    let row = (frame.width as usize * 4).max(1);
    spread(&mut wide, row * 2, |first, band| {
        for (r, out) in band.chunks_exact_mut(row * 2).enumerate() {
            let src = &frame.data[(first + r) * row..(first + r + 1) * row];
            for (byte, pair) in src.iter().zip(out.chunks_exact_mut(2)) {
                pair.copy_from_slice(&table[*byte as usize].to_le_bytes());
            }
        }
    });
    wide
}

/// Half floats, `padded` bytes to a row, back to 8-bit pixels.
pub(crate) fn narrow(mapped: &[u8], padded: usize, frame: &mut Frame) {
    let table = narrow_table();
    let row = (frame.width as usize * 4).max(1);
    spread(&mut frame.data, row, |first, band| {
        for (r, out) in band.chunks_exact_mut(row).enumerate() {
            let at = (first + r) * padded;
            let src = &mapped[at..at + row * 2];
            for (pair, byte) in src.chunks_exact(2).zip(out.iter_mut()) {
                *byte = table[u16::from_le_bytes([pair[0], pair[1]]) as usize];
            }
        }
    });
}

#[cfg(test)]
mod convert_tests {
    use super::*;

    /// The loops this replaced, kept as the reference.
    fn widen_slowly(frame: &Frame) -> Vec<u8> {
        let mut wide = Vec::new();
        for byte in &frame.data {
            wide.extend_from_slice(
                &half::f16::from_f32(*byte as f32 / 255.0)
                    .to_bits()
                    .to_le_bytes(),
            );
        }
        wide
    }

    fn narrow_slowly(mapped: &[u8], padded: usize, frame: &mut Frame) {
        let row_bytes = frame.width as usize * 4;
        for y in 0..frame.height as usize {
            for x in 0..frame.width as usize {
                let o = y * padded + x * BYTES_PER_PIXEL;
                for c in 0..4 {
                    let bits = u16::from_le_bytes([mapped[o + c * 2], mapped[o + c * 2 + 1]]);
                    let v = half::f16::from_bits(bits).to_f32();
                    frame.data[y * row_bytes + x * 4 + c] = (v.clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
                }
            }
        }
    }

    fn noise(n: usize, seed: u32) -> Vec<u8> {
        let mut state = seed;
        (0..n)
            .map(|_| {
                state = state.wrapping_mul(1664525).wrapping_add(1013904223);
                (state >> 24) as u8
            })
            .collect()
    }

    #[test]
    fn widening_gives_the_same_bytes_as_the_plain_loop() {
        for (w, h) in [(1, 1), (7, 5), (64, 33), (180, 320)] {
            let mut frame = Frame::new(w, h);
            frame.data = noise((w * h * 4) as usize, w + h);
            assert_eq!(widen(&frame), widen_slowly(&frame), "{w}x{h}");
        }
    }

    #[test]
    fn narrowing_gives_the_same_pixels_as_the_plain_loop_for_any_bits() {
        for (w, h) in [(1, 1), (7, 5), (64, 33), (180, 320)] {
            let padded = (w as usize * BYTES_PER_PIXEL).div_ceil(256) * 256;
            // Every 16-bit pattern turns up, odd ones too (NaN, infinity, negatives).
            let mapped = noise(padded * h as usize, w * 31 + h);
            let (mut fast, mut slow) = (Frame::new(w, h), Frame::new(w, h));
            narrow(&mapped, padded, &mut fast);
            narrow_slowly(&mapped, padded, &mut slow);
            assert_eq!(fast.data, slow.data, "{w}x{h}");
        }
    }

    #[test]
    fn every_half_float_bit_pattern_narrows_as_before() {
        let table = narrow_table();
        for bits in 0..=u16::MAX {
            let v = half::f16::from_bits(bits).to_f32();
            assert_eq!(table[bits as usize], (v.clamp(0.0, 1.0) * 255.0 + 0.5) as u8);
        }
    }

    /// The card's conversion has to leave exactly the bytes the tables did:
    /// every byte value up, and every ordinary half float back down.
    #[test]
    fn converting_on_the_card_matches_the_tables() {
        let gpu = test_gpu();
        for (w, h) in [(1, 1), (7, 5), (64, 33), (181, 97)] {
            // Up: all 256 values in every channel, then through both ways down.
            let mut frame = Frame::new(w, h);
            for (i, b) in frame.data.iter_mut().enumerate() {
                *b = ((i * 7 + i / 256) % 256) as u8;
            }
            let on_card = gpu.upload(&frame);
            let on_cpu = gpu.upload_on_cpu(&frame);
            assert_eq!(gpu.read_on_cpu(&on_card).data, frame.data, "up, {w}x{h}");
            assert_eq!(gpu.read(&on_cpu).data, frame.data, "down, {w}x{h}");

            // Down: arbitrary finite half floats, out of range ones included.
            let padded = (w as usize * BYTES_PER_PIXEL).div_ceil(256) * 256;
            let mut raw = vec![0u8; w as usize * h as usize * BYTES_PER_PIXEL];
            let mut state = w * 977 + h;
            for pair in raw.chunks_exact_mut(2) {
                state = state.wrapping_mul(1664525).wrapping_add(1013904223);
                let mut bits = (state >> 16) as u16;
                // Not a number or infinite: no effect makes those, and what
                // either path does with them is its own business.
                if bits & 0x7c00 == 0x7c00 {
                    bits &= !0x0400;
                }
                // Half of them in the range that matters.
                if state & 1 == 0 {
                    bits = half::f16::from_f32(((state >> 8) & 0xffff) as f32 / 65535.0 * 1.2 - 0.1).to_bits();
                }
                pair.copy_from_slice(&bits.to_le_bytes());
            }
            let tex = gpu.texture(w, h);
            gpu.queue.write_texture(
                wgpu::TexelCopyTextureInfo {
                    texture: &tex.texture,
                    mip_level: 0,
                    origin: wgpu::Origin3d::ZERO,
                    aspect: wgpu::TextureAspect::All,
                },
                &raw,
                wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(w * BYTES_PER_PIXEL as u32),
                    rows_per_image: Some(h),
                },
                wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
            );
            let _ = padded;
            assert_eq!(
                gpu.read(&tex).data,
                gpu.read_on_cpu(&tex).data,
                "down, arbitrary halves, {w}x{h}"
            );
        }
    }

    /// `cargo test --release -p am-render timing -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn timing_of_a_full_frame() {
        let mut frame = Frame::new(1080, 1920);
        frame.data = noise(1080 * 1920 * 4, 7);
        let t = std::time::Instant::now();
        let wide = widen_slowly(&frame);
        println!("widen, plain loop: {:?}", t.elapsed());
        let t = std::time::Instant::now();
        let fast = widen(&frame);
        println!("widen, now:        {:?}", t.elapsed());
        assert_eq!(wide, fast);
        let mut a = Frame::new(1080, 1920);
        let t = std::time::Instant::now();
        narrow_slowly(&wide, 1080 * 8, &mut a);
        println!("narrow, plain loop: {:?}", t.elapsed());
        let mut b = Frame::new(1080, 1920);
        let t = std::time::Instant::now();
        narrow(&wide, 1080 * 8, &mut b);
        println!("narrow, now:        {:?}", t.elapsed());
        assert_eq!(a.data, b.data);
    }
}
