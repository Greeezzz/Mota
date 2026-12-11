//! The path reader, shared with the importer.
//!
//! It used to live here and only here, which meant the importer had no way to
//! read a brush stroke's geometry. It sits in `am-core` now; this is the same
//! module under the name the renderer already uses.

pub use am_core::path::{parse, PolyPath};
