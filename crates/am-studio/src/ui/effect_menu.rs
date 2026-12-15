//! The Effect menu: the effects Mota can draw, by kind, for the selected layer.

use gpui::{div, prelude::*, px, Context, InteractiveElement, StatefulInteractiveElement};

use super::theme as t;
use crate::effect_catalog::{Entry, ALL};
use crate::Player;

/// The effects worth offering: the ones Mota acts on.
fn offered() -> Vec<&'static Entry> {
    let mut list: Vec<&Entry> = ALL.iter().filter(|e| crate::support::handled(e.id)).collect();
    list.sort_by_key(|e| (e.category, crate::support::short_name(e.id)));
    list
}

pub fn render(player: &Player, cx: &mut Context<Player>) -> gpui::Stateful<gpui::Div> {
    if !player.effect_menu {
        return div().id("effect-menu-closed");
    }
    let mut list = div()
        .id("effect-menu-list")
        .w(px(420.0))
        .max_h(px(560.0))
        .overflow_y_scroll()
        .flex()
        .flex_col()
        .gap_px()
        .p_4()
        .bg(t::panel())
        .border_1()
        .border_color(t::border())
        .occlude()
        .on_mouse_down(
            gpui::MouseButton::Left,
            cx.listener(|_, _, _, cx| cx.stop_propagation()),
        )
        .child(div().pb_1().text_xs().text_color(t::muted()).child("ADD EFFECT"));
    let mut heading = "";
    for (n, entry) in offered().into_iter().enumerate() {
        if entry.category != heading {
            heading = entry.category;
            list = list.child(
                div()
                    .pt_2()
                    .text_size(px(10.0))
                    .text_color(t::faint())
                    .child(heading.to_uppercase()),
            );
        }
        list = list.child(
            div()
                .id(("add-fx", n))
                .h(px(28.0))
                .px_2()
                .flex()
                .items_center()
                .rounded_sm()
                .cursor_pointer()
                .hover(|st| st.bg(t::elevated()))
                .text_sm()
                .text_color(t::text())
                .child(crate::support::short_name(entry.id))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.add_effect_to_selected(entry);
                    cx.notify();
                })),
        );
    }
    list = list.child(
        div()
            .pt_2()
            .text_size(px(10.0))
            .text_color(t::faint())
            .child("Only effects Mota can draw are here.  Esc to close"),
    );
    div()
        .id("effect-menu")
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
                this.effect_menu = false;
                cx.notify();
            }),
        )
        .child(list)
}
