//! The Effect menu: the effects Mota can draw, by kind, for the selected layer.
//!
//! The effects sit in a grid under their kind, and a row of kinds above narrows
//! the grid to one of them, so the long kinds (3D alone has dozens) are not a
//! single column that has to be scrolled through.

use gpui::{div, prelude::*, px, Context, InteractiveElement, StatefulInteractiveElement};

use super::theme as t;
use crate::effect_catalog::{Entry, ALL};
use crate::Player;

/// The effects worth offering: the ones Mota acts on.
fn offered() -> Vec<&'static Entry> {
    let mut list: Vec<&Entry> = ALL.iter().filter(|e| crate::support::handled(e.id)).collect();
    list.sort_by_key(|e| (e.category.to_lowercase(), crate::support::short_name(e.id)));
    list
}

fn chip(
    id: &'static str,
    said: String,
    on: bool,
    group: Option<&'static str>,
    cx: &mut Context<Player>,
) -> gpui::Stateful<gpui::Div> {
    div()
        .id(gpui::SharedString::from(format!("fx-kind-{id}")))
        .h(px(24.0))
        .px_2()
        .flex()
        .items_center()
        .rounded_md()
        .cursor_pointer()
        .text_xs()
        .bg(if on { t::accent() } else { t::elevated() })
        .text_color(if on { t::on_accent() } else { t::muted() })
        .hover(|st| st.bg(if on { t::accent() } else { t::accent_fill() }))
        .child(said)
        .on_click(cx.listener(move |this, _, _, cx| {
            this.effect_group = group;
            cx.notify();
        }))
}

pub fn render(player: &Player, cx: &mut Context<Player>) -> gpui::Stateful<gpui::Div> {
    if !player.effect_menu {
        return div().id("effect-menu-closed");
    }
    let all = offered();
    let mut kinds: Vec<&'static str> = all.iter().map(|e| e.category).collect();
    kinds.dedup_by(|a, b| a.eq_ignore_ascii_case(b));

    let mut chips = div().flex().flex_wrap().gap_1().child(chip(
        "all",
        "All".into(),
        player.effect_group.is_none(),
        None,
        cx,
    ));
    for kind in &kinds {
        chips = chips.child(chip(
            kind,
            kind.to_string(),
            player.effect_group.is_some_and(|g| g.eq_ignore_ascii_case(kind)),
            Some(*kind),
            cx,
        ));
    }

    let mut grid = div()
        .id("effect-menu-list")
        .flex_1()
        .min_h_0()
        .overflow_y_scroll()
        .flex()
        .flex_col()
        .gap_1();
    for kind in &kinds {
        if player.effect_group.is_some_and(|g| !g.eq_ignore_ascii_case(kind)) {
            continue;
        }
        let mut row = div().flex().flex_wrap().gap_1();
        for (n, entry) in all.iter().enumerate().filter(|(_, e)| e.category.eq_ignore_ascii_case(kind)) {
            let entry: &'static Entry = entry;
            row = row.child(
                div()
                    .id(("add-fx", n))
                    .w(px(136.0))
                    .h(px(28.0))
                    .flex_shrink_0()
                    .px_2()
                    .flex()
                    .items_center()
                    .rounded_sm()
                    .cursor_pointer()
                    .overflow_hidden()
                    .whitespace_nowrap()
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
        grid = grid
            .child(
                div()
                    .pt_2()
                    .flex_shrink_0()
                    .text_size(px(10.0))
                    .text_color(t::faint())
                    .child(kind.to_uppercase()),
            )
            .child(row);
    }

    let panel = div()
        .w(px(640.0))
        .max_h(px(560.0))
        .flex()
        .flex_col()
        .gap_2()
        .p_4()
        .bg(t::panel())
        .border_1()
        .border_color(t::border())
        .occlude()
        .on_mouse_down(
            gpui::MouseButton::Left,
            cx.listener(|_, _, _, cx| cx.stop_propagation()),
        )
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .child(div().text_xs().text_color(t::muted()).child("ADD EFFECT"))
                .child(
                    div()
                        .text_size(px(10.0))
                        .text_color(t::faint())
                        .child("Only effects Mota can draw  ·  Esc to close"),
                ),
        )
        .child(chips)
        .child(grid);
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
        .child(panel)
}
