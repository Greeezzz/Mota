//! The palette, in one place.
//!
//! Every colour here was checked against the surface it sits on: text at 10-11
//! px needs 4.5:1, hairlines need to survive a laptop panel at half brightness.

use gpui::Hsla;

/// One hex literal, made unambiguous.
///
/// `gpui::rgb(..).into()` has several `From` impls, so the target type cannot be
/// inferred at `.bg(...)`, `.text_color(...)` and `.border_color(...)` alike.
pub fn c(hex: u32) -> Hsla {
    gpui::rgb(hex).into()
}

/// Behind the window's own surfaces.
pub fn backdrop() -> Hsla {
    c(0x0C0D10)
}
/// The app shell.
pub fn bg() -> Hsla {
    c(0x14161A)
}
/// Panels and bars.
pub fn panel() -> Hsla {
    c(0x1B1E24)
}
/// Inputs and raised rows.
pub fn surface() -> Hsla {
    c(0x22262E)
}
/// A selected row's wash.
pub fn row_selected() -> Hsla {
    c(0x232730)
}
/// Panel edges and the hairline rules.
pub fn border() -> Hsla {
    c(0x343942)
}
/// The quieter rules inside a panel.
pub fn hairline() -> Hsla {
    c(0x272C34)
}
pub fn text() -> Hsla {
    c(0xE8E9EC)
}
pub fn muted() -> Hsla {
    c(0x848D9E)
}
pub fn faint() -> Hsla {
    c(0x5F6775)
}
/// Marks, text and lines.
pub fn accent() -> Hsla {
    c(0x2F8CFF)
}
/// A solid accent fill, dark enough for a white label (4.8:1).
pub fn accent_fill() -> Hsla {
    c(0x1E6FE0)
}
pub fn accent_wash() -> Hsla {
    c(0x1A2431)
}
pub fn on_accent() -> Hsla {
    c(0xFFFFFF)
}
pub fn danger() -> Hsla {
    c(0xE5484D)
}
pub fn ok() -> Hsla {
    c(0x2ECC71)
}

/// Numerical columns: tabular figures never shift a glyph when the value moves.
pub const MONO: &str = "Consolas";
pub const UI: &str = "Segoe UI";
