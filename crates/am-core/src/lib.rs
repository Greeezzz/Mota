//! `am-core` — an Alight Motion compatible scene model.
//!
//! The crate is deliberately dependency-light and renderer-agnostic: it parses
//! nothing and draws nothing, it only answers "what does this property look like
//! at this instant". Parsing lives in `am-import`, drawing in the future
//! `am-render` crate.
//!
//! ```
//! use am_core::{Easing, Animated, Keyframe};
//!
//! let v = Animated::Keyframed(vec![
//!     Keyframe::new(0.0, 0.0).with_easing(Easing::from_serialized("cubicBezier 0.42 0.0 0.58 1.0")),
//!     Keyframe::new(1.0, 100.0),
//! ]);
//! assert!((v.sample(0.5) - 50.0).abs() < 1.0);
//! ```

pub mod blend;
pub mod easing;
pub mod keyframe;
pub mod path;
pub mod scene;
pub mod textfx;
pub mod transform_effects;

pub use blend::Blend;
pub use easing::Easing;
pub use keyframe::{Animated, Color, Keyframe};
pub use scene::{
    Effect, Fill, Gradient, GradientKind, Layer, LayerKind, MediaRef, PropValue, Scene, TextAlign,
    TextContent, Transform, TransformSample,
};
pub use transform_effects::{apply as apply_transform_effects, is_transform_effect, Env};
