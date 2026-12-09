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
pub use color::{apply_color, ColorKind};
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
}

fn flag(on: bool) -> f32 {
    if on {
        1.0
    } else {
        0.0
    }
}

/// Runs a single effect on `input`.
pub fn apply_one(gpu: &Gpu, input: &Texture, effect: &PixelEffect) -> Texture {
    match *effect {
        PixelEffect::GaussianBlur { strength } => gaussian_blur(gpu, input, strength),
        PixelEffect::BrightnessContrast {
            brightness,
            contrast,
        } => apply_color(
            gpu,
            input,
            ColorKind::BrightnessContrast,
            [brightness, contrast, 0.0, 0.0],
        ),
        PixelEffect::Posterize { steps, offset } => {
            apply_color(gpu, input, ColorKind::Posterize, [steps, offset, 0.0, 0.0])
        }
        PixelEffect::Invert { red, green, blue } => apply_color(
            gpu,
            input,
            ColorKind::Invert,
            [flag(red), flag(green), flag(blue), 0.0],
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
            [strength, angle, center_channel as f32, mode as f32],
        ),
    }
}

/// Applies every effect in order, the way the original stacks them on a layer.
/// Takes the input texture by value because each step consumes the previous one.
pub fn apply_chain(gpu: &Gpu, mut texture: Texture, chain: &[PixelEffect]) -> Texture {
    for effect in chain {
        texture = apply_one(gpu, &texture, effect);
    }
    texture
}
