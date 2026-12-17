//! The toolbar's pictures, and the name each shows when the mouse rests on it.
//!
//! The SVGs are compiled in, so the app stays one file.

use std::borrow::Cow;

use gpui::{
    div, prelude::*, px, svg, AnyView, App, AssetSource, Context, Hsla, Render, SharedString, Svg,
    Window,
};

use super::theme as t;

macro_rules! icons {
    ($($name:literal => $body:literal),+ $(,)?) => {
        const ICONS: &[(&str, &str)] = &[$((
            $name,
            concat!(
                r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#000" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round">"##,
                $body,
                "</svg>"
            ),
        )),+];
    };
}

icons! {
    "back" => r#"<path d="M15 5l-7 7 7 7"/>"#,
    "import" => r#"<path d="M12 3v12M7 10l5 5 5-5M4 15v4a2 2 0 002 2h12a2 2 0 002-2v-4"/>"#,
    "export" => r#"<path d="M12 15V3M7 8l5-5 5 5M4 15v4a2 2 0 002 2h12a2 2 0 002-2v-4"/>"#,
    "undo" => r#"<path d="M9 7L4 12l5 5"/><path d="M4 12h10a6 6 0 016 6"/>"#,
    "redo" => r#"<path d="M15 7l5 5-5 5"/><path d="M20 12H10a6 6 0 00-6 6"/>"#,
    "save" => r#"<path d="M5 4h11l4 4v11a1 1 0 01-1 1H5a1 1 0 01-1-1V5a1 1 0 011-1z"/><path d="M8 4v5h7V4M8 20v-6h8v6"/>"#,
    "start" => r#"<path d="M6 5v14"/><path d="M19 6l-9 6 9 6z"/>"#,
    "end" => r#"<path d="M18 5v14"/><path d="M5 6l9 6-9 6z"/>"#,
    "previous" => r#"<path d="M14 6l-6 6 6 6"/>"#,
    "next" => r#"<path d="M10 6l6 6-6 6"/>"#,
    "play" => r##"<path d="M8 5l11 7-11 7z" fill="#000"/>"##,
    "pause" => r#"<path d="M9 5v14M15 5v14" stroke-width="3"/>"#,
    "copy" => r#"<rect x="8" y="8" width="12" height="12" rx="2"/><path d="M16 4H6a2 2 0 00-2 2v10"/>"#,
    "paste" => r#"<rect x="5" y="5" width="14" height="16" rx="2"/><path d="M9 5V3h6v2M9 13h6M12 10v6"/>"#,
    "paste-style" => r#"<path d="M14 4l6 6-8 8-6-6z"/><path d="M6 12l-3 6 6-3M4 21h16"/>"#,
    "split" => r#"<circle cx="6" cy="6" r="3"/><circle cx="6" cy="18" r="3"/><path d="M8.500 7.500L20 18M8.500 16.500L20 6"/>"#,
    "volume" => r#"<path d="M4 9h4l5-4v14l-5-4H4z"/><path d="M16.500 9a4 4 0 010 6M19 6.500a8 8 0 010 11"/>"#,
    "volume-off" => r#"<path d="M4 9h4l5-4v14l-5-4H4z"/><path d="M17 9l5 6M22 9l-5 6"/>"#,
    "eye" => r#"<path d="M2 12s4-7 10-7 10 7 10 7-4 7-10 7S2 12 2 12z"/><circle cx="12" cy="12" r="3"/>"#,
    "eye-off" => r#"<path d="M3 3l18 18M10 5.2A10 10 0 0112 5c6 0 10 7 10 7a17 17 0 01-3 3.700M6.600 6.600A17 17 0 002 12s4 7 10 7a10 10 0 005.400-1.600"/>"#,
    "trash" => r#"<path d="M4 7h16M10 3h4M6 7l1 14h10l1-14M10 11v6M14 11v6"/>"#,
    "minus" => r#"<path d="M5 12h14"/>"#,
    "plus" => r#"<path d="M12 5v14M5 12h14"/>"#,
    "layers" => r#"<path d="M12 3l9 5-9 5-9-5z"/><path d="M3 13l9 5 9-5"/>"#,
    "media" => r#"<rect x="3" y="4" width="18" height="16" rx="2"/><circle cx="9" cy="10" r="2"/><path d="M4 18l6-5 4 3 3-3 4 4"/>"#,
    "preset-save" => r#"<path d="M6 3h12v18l-6-4-6 4z"/><path d="M12 7v6M9 10h6"/>"#,
    "preset-load" => r#"<path d="M3 7a2 2 0 012-2h4l2 3h8a2 2 0 012 2v7a2 2 0 01-2 2H5a2 2 0 01-2-2z"/>"#,
    "all" => r#"<path d="M3 13l4 4 8-9M11 16l2 1 8-9"/>"#,
    "motion" => r#"<path d="M12 3v18M3 12h18M9 6l3-3 3 3M9 18l3 3 3-3M6 9l-3 3 3 3M18 9l3 3-3 3"/>"#,
    "effects" => r#"<path d="M12 3l2 6 6 3-6 3-2 6-2-6-6-3 6-3z"/>"#,
    "swap" => r#"<path d="M4 8h14M15 4l4 4-4 4M20 16H6M9 12l-4 4 4 4"/>"#,
    "refresh" => r#"<path d="M20 12a8 8 0 11-3-6M17 2v5h-5"/>"#,
    "check" => r#"<path d="M5 12l5 5 9-10" stroke-width="3"/>"#,
    "close" => r#"<path d="M6 6l12 12M18 6L6 18"/>"#,
    "duplicate" => r#"<rect x="8" y="8" width="12" height="12" rx="2"/><path d="M16 4H6a2 2 0 00-2 2v10M14 11v6M11 14h6"/>"#,
    "folder" => r#"<path d="M3 7a2 2 0 012-2h4l2 2h8a2 2 0 012 2v8a2 2 0 01-2 2H5a2 2 0 01-2-2z"/>"#,
    "video" => r#"<rect x="3" y="6" width="13" height="12" rx="2"/><path d="M16 10l5-3v10l-5-3z"/>"#,
    "sound" => r#"<path d="M9 18V5l11-2v13"/><circle cx="6" cy="18" r="3"/><circle cx="17" cy="16" r="3"/>"#,
    "text" => r#"<path d="M5 6V4h14v2M12 4v16M9 20h6"/>"#,
    "shape" => r#"<circle cx="9" cy="9" r="6"/><rect x="10" y="10" width="10" height="10" rx="1"/>"#,
    "group" => r#"<rect x="3" y="3" width="18" height="18" rx="2" stroke-dasharray="4 3"/><rect x="8" y="8" width="8" height="8" rx="1"/>"#,
    "null" => r#"<circle cx="12" cy="12" r="7"/><path d="M5 19L19 5"/>"#,
    "brush" => r#"<path d="M20 4c-6 2-10 7-11 10l3 3c3-1 8-5 8-13zM9 15c-3 0-3 4-6 5 3 1 8 1 8-3"/>"#,
    "fill" => r#"<path d="M5 12l7-8 7 8-7 8z"/><path d="M5 12h14"/>"#,
    "blend" => r#"<path d="M12 3s7 7 7 11a7 7 0 01-14 0c0-4 7-11 7-11z"/>"#,
    "turn" => r#"<path d="M20 12a8 8 0 11-3-6M17 2v5h-5"/>"#,
    "opacity" => r##"<circle cx="12" cy="12" r="8"/><path d="M12 4a8 8 0 010 16z" fill="#000"/>"##,
    "key" => r#"<path d="M12 3l8 9-8 9-8-9z"/>"#,
    "key-on" => r#"<path d="M12 3l8 9-8 9-8-9z" fill="currentColor"/>"#,
    "move" => r#"<path d="M12 3v18M3 12h18M12 3l-3 3M12 3l3 3M12 21l-3-3M12 21l3-3M3 12l3-3M3 12l3 3M21 12l-3-3M21 12l-3 3"/>"#,
    "record" => r#"<circle cx="12" cy="12" r="7"/>"#,
    "record-on" => r#"<circle cx="12" cy="12" r="7" fill="currentColor"/>"#,
    "curve" => r#"<path d="M3 19C11 19 13 5 21 5"/>"#,
    "doc" => r#"<path d="M6 3h8l4 4v14H6z"/><path d="M14 3v4h4"/>"#,
    "image" => r#"<rect x="3" y="5" width="18" height="14" rx="2"/><circle cx="9" cy="10" r="1.5"/><path d="M4 18l5-5 4 4 3-3 4 4"/>"#,
    "link" => r#"<path d="M10 14a4 4 0 005.7 0l3-3a4 4 0 00-5.7-5.7l-1 1M14 10a4 4 0 00-5.7 0l-3 3a4 4 0 005.7 5.7l1-1"/>"#,
    "speed" => r#"<path d="M4 18a8 8 0 1116 0"/><path d="M12 18l4-6"/>"#,
    "freeze" => r#"<path d="M12 3v18M4.200 7.500l15.600 9M4.200 16.500l15.600-9M9 4l3 2 3-2M9 20l3-2 3 2"/>"#,
    "mask" => r##"<circle cx="9" cy="12" r="6"/><circle cx="15" cy="12" r="6"/><path d="M12 7.100a6 6 0 010 9.800 6 6 0 010-9.800z" fill="#000"/>"##,
    "flag" => r#"<path d="M6 21V4M6 5h11l-2 4 2 4H6"/>"#,
    "history" => r#"<path d="M4 12a8 8 0 108-8 8 8 0 00-6 2.700M4 4v4h4"/><path d="M12 8v4l3 2"/>"#,
    "scale" => r#"<path d="M4 20L20 4M13 4h7v7M11 20H4v-7"/>"#,
}

/// Serves the icons above to `svg()`.
pub struct Assets;

impl AssetSource for Assets {
    fn load(&self, path: &str) -> gpui::Result<Option<Cow<'static, [u8]>>> {
        Ok(ICONS
            .iter()
            .find(|(name, _)| *name == path)
            .map(|(_, body)| Cow::Borrowed(body.as_bytes())))
    }

    fn list(&self, _path: &str) -> gpui::Result<Vec<SharedString>> {
        Ok(ICONS.iter().map(|(name, _)| (*name).into()).collect())
    }
}

/// An icon in the given colour.
pub fn glyph(name: &'static str, colour: impl Into<Hsla>) -> Svg {
    debug_assert!(
        ICONS.iter().any(|(known, _)| *known == name),
        "no icon called {name}"
    );
    svg()
        .path(name)
        .size(px(16.0))
        .flex_shrink_0()
        .text_color(colour.into())
}

struct Tip(gpui::SharedString);

impl Render for Tip {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        // Held off the pointer, which would otherwise sit on the first letter.
        div().pl(px(8.0)).pt(px(8.0)).child(
            div()
                .px_2()
                .py_1()
                .rounded_sm()
                .border_1()
                .border_color(t::border())
                .bg(t::elevated())
                .text_xs()
                .text_color(t::text())
                .child(self.0.clone()),
        )
    }
}

/// For `.tooltip()`: the name of an icon, on hover.
pub fn tip(text: &'static str) -> impl Fn(&mut Window, &mut App) -> AnyView {
    move |_, cx| cx.new(|_| Tip(text.into())).into()
}

/// The same, for words that are not known until the screen is drawn: a layer's
/// name.
pub fn tip_text(text: String) -> impl Fn(&mut Window, &mut App) -> AnyView {
    let text: gpui::SharedString = text.into();
    move |_, cx| {
        let text = text.clone();
        cx.new(|_| Tip(text)).into()
    }
}
