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
        let tex = self.texture(frame.width, frame.height);
        let mut wide = Vec::with_capacity(frame.data.len() * 2);
        for byte in &frame.data {
            wide.extend_from_slice(
                &half::f16::from_f32(*byte as f32 / 255.0)
                    .to_bits()
                    .to_le_bytes(),
            );
        }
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

        let row_bytes = tex.width as usize * 4;
        for y in 0..tex.height as usize {
            let src_row = y * padded;
            for x in 0..tex.width as usize {
                let o = src_row + x * BYTES_PER_PIXEL;
                for c in 0..4 {
                    let bits = u16::from_le_bytes([mapped[o + c * 2], mapped[o + c * 2 + 1]]);
                    let v = half::f16::from_bits(bits).to_f32();
                    let byte = (v.clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
                    frame.data[y * row_bytes + x * 4 + c] = byte;
                }
            }
        }
        drop(mapped);
        buffer.unmap();
        frame
    }
}
