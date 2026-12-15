//! The Add menu: what a new layer can be, in one list.

use gpui::{div, prelude::*, px, Context, InteractiveElement, StatefulInteractiveElement};

use super::{icons, theme as t};
use crate::Player;
use am_import::edit::NewLayer;

fn mark(kind: NewLayer) -> &'static str {
    match kind {
        NewLayer::Null => "null",
        _ => "shape",
    }
}

fn detail(kind: NewLayer) -> &'static str {
    match kind {
        NewLayer::Null => "invisible: move it, and what is under it follows",
        NewLayer::Rectangle => "a plain box",
        NewLayer::Rounded => "a box with soft corners",
        NewLayer::Ellipse => "a circle",
        NewLayer::Triangle => "three corners",
        NewLayer::Star => "five points",
        NewLayer::Hexagon => "six sides",
    }
}

pub fn render(player: &Player, cx: &mut Context<Player>) -> gpui::Stateful<gpui::Div> {
    if !player.add_menu {
        return div().id("add-menu-closed");
    }
    let row = |id: &'static str, n: usize, icon: &'static str, label: &'static str, said: &'static str| {
        div()
            .id((id, n))
            .h(px(36.0))
            .px_2()
            .flex()
            .items_center()
            .gap_3()
            .rounded_sm()
            .cursor_pointer()
            .hover(|st| st.bg(t::elevated()))
            .child(icons::glyph(icon, t::muted()))
            .child(
                div()
                    .w(px(130.0))
                    .flex_shrink_0()
                    .text_sm()
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .text_color(t::text())
                    .child(label),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_xs()
                    .text_color(t::muted())
                    .child(said),
            )
    };
    let mut list = div()
        .w(px(440.0))
        .flex()
        .flex_col()
        .gap_1()
        .p_4()
        .bg(t::panel())
        .border_1()
        .border_color(t::border())
        .occlude()
        .on_mouse_down(
            gpui::MouseButton::Left,
            cx.listener(|_, _, _, cx| cx.stop_propagation()),
        )
        .child(div().pb_1().text_xs().text_color(t::muted()).child("ADD LAYER"))
        .child(
            row("add-text", 0, "text", "Text", "words, at the playhead").on_click(cx.listener(
                |this, _, _, cx| {
                    this.add_menu = false;
                    this.add_text_layer();
                    cx.notify();
                },
            )),
        );
    for (n, kind) in NewLayer::ALL.into_iter().enumerate() {
        list = list.child(
            row("add-kind", n, mark(kind), kind.label(), detail(kind)).on_click(cx.listener(
                move |this, _, _, cx| {
                    this.add_layer_of(kind);
                    cx.notify();
                },
            )),
        );
    }
    list = list.child(
        div()
            .pt_2()
            .text_size(px(10.0))
            .text_color(t::faint())
            .child("The + button below adds a photo or a video.  Esc to close"),
    );
    div()
        .id("add-menu")
        .absolute()
        .top(px(0.0))
        .left(px(0.0))
        .w_full()
        .h_full()
        .occlude()
        .flex()
        .items_center()
        .justify_center()
        .bg(gpui::Hsla::from(gpui::rgba(0x0C0D10CC)))
        .on_mouse_down(
            gpui::MouseButton::Left,
            cx.listener(|this, _, _, cx| {
                this.add_menu = false;
                cx.notify();
            }),
        )
        .child(list)
}
