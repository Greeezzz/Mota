//! The palette, in one place.
//!
//! Names follow the mockup's tokens so a change there maps to a change here.
//! Text at 10-11 px needs 4.5:1, which is why `faint` is lighter than it looks
//! on a bright panel.

use gpui::Hsla;

/// One hex literal, made unambiguous.
///
/// `gpui::rgb(..).into()` has several `From` impls, so the target type cannot be
/// inferred at `.bg(...)`, `.text_color(...)` and `.border_color(...)` alike.
pub fn c(hex: u32) -> Hsla {
    gpui::rgb(hex).into()
}

/// Behind the artboard, darker than every panel.
pub fn stage() -> Hsla {
    c(0x0E1018)
}
/// The app shell, between panels.
pub fn bg() -> Hsla {
    c(0x14161F)
}
/// Panels.
pub fn panel() -> Hsla {
    c(0x1B1D29)
}
/// Bars that sit above panels: the top bar and the transport.
pub fn bar() -> Hsla {
    c(0x1B1D29)
}
/// Raised things inside a panel: badges, cards.
pub fn elevated() -> Hsla {
    c(0x2A2E42)
}
/// Fields you can type in.
pub fn field_colour() -> Hsla {
    c(0x11131B)
}
/// A selected row's wash.
pub fn row_selected() -> Hsla {
    let mut wash = c(0x2F8CFF);
    wash.a = 0.14;
    wash
}
/// Divider between a panel and its header.
pub fn border() -> Hsla {
    c(0x343850)
}
/// The quieter rules inside a panel.
pub fn hairline() -> Hsla {
    c(0x262A3A)
}
pub fn text() -> Hsla {
    c(0xE9EBF5)
}
/// Body text on a panel.
pub fn muted() -> Hsla {
    c(0xA9AFC9)
}
/// Labels that are not the point, at 10-11 px.
pub fn faint() -> Hsla {
    c(0x878DA8)
}
/// Marks, text and lines.
pub fn accent() -> Hsla {
    c(0x2F8CFF)
}
/// A solid accent fill, dark enough for a white label.
pub fn accent_fill() -> Hsla {
    c(0x1E6FE0)
}
pub fn on_accent() -> Hsla {
    c(0xFFFFFF)
}
pub fn danger() -> Hsla {
    c(0xE5484D)
}
/// The bit of green: what is picked, and where a drag will catch or land.
pub fn pick() -> Hsla {
    c(0x2EE6A6)
}
/// Text and pictures on a `pick` fill.
pub fn on_pick() -> Hsla {
    c(0x06291E)
}
/// A layer's bar on the timeline, one colour per kind.
pub fn bar_media() -> Hsla {
    c(0x2D6486)
}
pub fn bar_text() -> Hsla {
    c(0x4F5FC4)
}
pub fn bar_group() -> Hsla {
    c(0x3A5396)
}
pub fn bar_shape() -> Hsla {
    c(0x454C6B)
}
/// Numerical columns: tabular figures never shift a glyph when the value moves.
pub const MONO: &str = "Consolas";
pub const UI: &str = "Segoe UI";
