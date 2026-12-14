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
    c(0x0D0F12)
}
/// The app shell, between panels.
pub fn bg() -> Hsla {
    c(0x14161A)
}
/// Panels.
pub fn panel() -> Hsla {
    c(0x1B1E24)
}
/// Bars that sit above panels: the top bar and the transport.
pub fn bar() -> Hsla {
    c(0x1D2128)
}
/// Raised things inside a panel: badges, cards.
pub fn elevated() -> Hsla {
    c(0x22262E)
}
/// Fields you can type in.
pub fn field_colour() -> Hsla {
    c(0x111318)
}
/// A selected row's wash.
pub fn row_selected() -> Hsla {
    let mut wash = c(0x2F8CFF);
    wash.a = 0.14;
    wash
}
/// Divider between a panel and its header.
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
/// Body text on a panel.
pub fn muted() -> Hsla {
    c(0xA6AFBE)
}
/// Labels that are not the point, at 10-11 px.
pub fn faint() -> Hsla {
    c(0x848D9E)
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
/// Type badges, one colour per kind so a list scans by shape.
pub fn badge_text() -> Hsla {
    c(0x2F8CFF)
}
pub fn badge_group() -> Hsla {
    c(0x7C9CE0)
}
pub fn badge_shape() -> Hsla {
    c(0x8A93A1)
}
pub fn badge_image() -> Hsla {
    c(0x5FB3A1)
}

/// Numerical columns: tabular figures never shift a glyph when the value moves.
pub const MONO: &str = "Consolas";
pub const UI: &str = "Segoe UI";
