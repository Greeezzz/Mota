//! The effect renderer: takes a layer's pixels, runs the effect's shader passes
//! on the GPU, and hands back a new image.
//!
//! Built for the desktop player, so it renders headlessly and returns pixels
//! rather than drawing to a window. That also makes it the path an exporter
//! would use.

pub mod blur;
pub mod color;
pub mod frame;
pub mod gpu;

pub use blur::gaussian_blur;
pub use color::{apply_color, ColorKind, ColorParams, LayerBox};
pub use frame::Frame;
pub use gpu::{Gpu, Texture};

/// Which effect a layer asks for, resolved from its `com.alightcreative.effects.*` id.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EffectKind {
    GaussianBlur,
    BrightnessContrast,
    Posterize,
    Invert,
    RgbSep,
    Vignette,
    Pixelate,
    /// Recognised id, but no renderer yet. The layer is drawn unaltered so the
    /// preview stays usable instead of showing nothing.
    Unsupported,
}

pub fn classify(effect_id: &str) -> EffectKind {
    match effect_id {
        "com.alightcreative.effects.gaussianblur" => EffectKind::GaussianBlur,
        "com.alightcreative.effects.brightness-contrast-2" => EffectKind::BrightnessContrast,
        "com.alightcreative.effects.posterize" => EffectKind::Posterize,
        "com.alightcreative.effects.invert" => EffectKind::Invert,
        "com.alightcreative.effects.rgbsep" => EffectKind::RgbSep,
        "com.alightcreative.effects.vignette" => EffectKind::Vignette,
        "com.alightcreative.effects.pixelate" => EffectKind::Pixelate,
        _ => EffectKind::Unsupported,
    }
}

/// One resolved effect, with its parameters read out at a point in time. The
/// scene crate owns the XML; this is what a renderer actually needs.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum PixelEffect {
    GaussianBlur {
        strength: f32,
    },
    BrightnessContrast {
        brightness: f32,
        contrast: f32,
    },
    Posterize {
        steps: f32,
        offset: f32,
    },
    Invert {
        red: bool,
        green: bool,
        blue: bool,
    },
    RgbSep {
        strength: f32,
        angle: f32,
        center_channel: u32,
        mode: u32,
    },
    Vignette {
        scale: f32,
        roundness: f32,
        feather: f32,
        strength: f32,
        tint: f32,
        overlay: [f32; 3],
        punchout: bool,
    },
    Pixelate {
        size: f32,
        stretch: f32,
        vignette: f32,
        angle: f32,
        offset: [f32; 2],
        threshold: f32,
        saturation: f32,
        screen_space: bool,
    },
}

fn flag(on: bool) -> f32 {
    if on {
        1.0
    } else {
        0.0
    }
}

/// Runs a single effect on `input`. `layer` is where the layer sits on the
/// canvas, which the effects that measure from the layer's centre need.
pub fn apply_one(gpu: &Gpu, input: &Texture, effect: &PixelEffect, layer: LayerBox) -> Texture {
    match *effect {
        PixelEffect::GaussianBlur { strength } => gaussian_blur(gpu, input, strength),
        PixelEffect::BrightnessContrast {
            brightness,
            contrast,
        } => apply_color(
            gpu,
            input,
            ColorKind::BrightnessContrast,
            ColorParams::new([brightness, contrast, 0.0, 0.0]),
        ),
        PixelEffect::Posterize { steps, offset } => apply_color(
            gpu,
            input,
            ColorKind::Posterize,
            ColorParams::new([steps, offset, 0.0, 0.0]),
        ),
        PixelEffect::Invert { red, green, blue } => apply_color(
            gpu,
            input,
            ColorKind::Invert,
            ColorParams::new([flag(red), flag(green), flag(blue), 0.0]),
        ),
        PixelEffect::RgbSep {
            strength,
            angle,
            center_channel,
            mode,
        } => apply_color(
            gpu,
            input,
            ColorKind::RgbSep,
            ColorParams::new([strength, angle, center_channel as f32, mode as f32]),
        ),
        PixelEffect::Vignette {
            scale,
            roundness,
            feather,
            strength,
            tint,
            overlay,
            punchout,
        } => apply_color(
            gpu,
            input,
            ColorKind::Vignette,
            ColorParams::new([scale, roundness, feather, strength])
                .with_b([tint, 0.0, 0.0, 0.0])
                .with_color([overlay[0], overlay[1], overlay[2], flag(punchout)])
                .with_layer(layer),
        ),
        PixelEffect::Pixelate {
            size,
            stretch,
            vignette,
            angle,
            offset,
            threshold,
            saturation,
            screen_space,
        } => apply_color(
            gpu,
            input,
            ColorKind::Pixelate,
            ColorParams::new([size, stretch, vignette, angle])
                .with_b([offset[0], offset[1], threshold, saturation])
                .with_color([0.0, 0.0, 0.0, flag(screen_space)])
                .with_layer(layer),
        ),
    }
}

/// Applies every effect in order, the way the original stacks them on a layer.
/// Takes the input texture by value because each step consumes the previous one.
pub fn apply_chain(
    gpu: &Gpu,
    mut texture: Texture,
    chain: &[PixelEffect],
    layer: LayerBox,
) -> Texture {
    for effect in chain {
        texture = apply_one(gpu, &texture, effect, layer);
    }
    texture
}
