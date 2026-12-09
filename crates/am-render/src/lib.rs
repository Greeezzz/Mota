//! The effect renderer: takes a layer's pixels, runs the effect's shader passes
//! on the GPU, and hands back a new image.
//!
//! Built for the desktop player, so it renders headlessly and returns pixels
//! rather than drawing to a window. That also makes it the path an exporter
//! would use.

pub mod blur;
pub mod frame;
pub mod gpu;

pub use blur::gaussian_blur;
pub use frame::Frame;
pub use gpu::{Gpu, Texture};

/// Which effect a layer asks for, resolved from its `com.alightcreative.effects.*` id.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EffectKind {
    GaussianBlur,
    /// Recognised id, but no renderer yet. The layer is drawn unblurred so the
    /// preview stays usable instead of showing nothing.
    Unsupported,
}

pub fn classify(effect_id: &str) -> EffectKind {
    match effect_id {
        "com.alightcreative.effects.gaussianblur" => EffectKind::GaussianBlur,
        _ => EffectKind::Unsupported,
    }
}
