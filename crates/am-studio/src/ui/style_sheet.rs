//! The "paste style" sheet: tick what to carry from the copied layer onto the
//! selected ones.

use am_import::edit::Style;
use gpui::{div, prelude::*, px, Context, InteractiveElement, StatefulInteractiveElement};

use super::theme as t;
use crate::Player;

type Read = fn(&Style) -> bool;
type Flip = fn(&mut Style);

/// Label, what Mota cannot show of it yet, and the flag it ticks.
const KINDS: [(&str, &str, Read, Flip); 7] = [
    ("Color & Fill", "", |s| s.color_fill, |s| s.color_fill = !s.color_fill),
    (
        "Border & Shadow",
        "saved, not drawn by Mota yet",
        |s| s.border_shadow,
        |s| s.border_shadow = !s.border_shadow,
    ),
    (
        "Blending & Opacity",
        "",
        |s| s.blending_opacity,
        |s| s.blending_opacity = !s.blending_opacity,
    ),
    (
        "Move & Transform",
        "",
        |s| s.move_transform,
        |s| s.move_transform = !s.move_transform,
    ),
    ("Text (size, font, align)", "", |s| s.text, |s| s.text = !s.text),
    ("Effects", "", |s| s.effects, |s| s.effects = !s.effects),
    (
        "Speed",
        "saved, not played by Mota yet",
        |s| s.speed,
        |s| s.speed = !s.speed,
    ),
];

pub fn render(player: &Player, cx: &mut Context<Player>) -> gpui::Stateful<gpui::Div> {
    let Some(board) = player.board.as_ref().filter(|_| player.style_open) else {
        return div().id("style-closed");
    };
    let offers = board.offers();
    let effects = board.effect_count();

    let mut list = div()
        .w(px(400.0))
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
        .child(div().text_xs().text_color(t::muted()).child("PASTE STYLE"))
        .child(div().pb_2().text_xs().text_color(t::faint()).child(format!(
            "from {} onto {} selected - what is ticked gets replaced",
            board.name,
            player.selection().len()
        )));

    for (i, (label, note, read, flip)) in KINDS.into_iter().enumerate() {
        let has = read(&offers);
        let on = has && read(&player.want);
        let label = if label == "Effects" && has {
            format!("{label} ({effects})")
        } else {
            label.to_string()
        };
        let note = if has { note } else { "the copied layer has none" };
        let mut row = div()
            .id(("style-kind", i))
            .h(px(28.0))
            .px_2()
            .flex()
            .items_center()
            .gap_2()
            .child(
                div()
                    .w(px(12.0))
                    .h(px(12.0))
                    .flex_shrink_0()
                    .border_1()
                    .border_color(if has { t::accent() } else { t::border() })
                    .bg(if on { t::accent() } else { t::bg() }),
            )
            .child(
                div()
                    .flex_1()
                    .text_xs()
                    .text_color(if has { t::text() } else { t::faint() })
                    .child(label),
            )
            .child(div().text_size(px(10.0)).text_color(t::faint()).child(note));
        if has {
            row = row
                .hover(|st| st.bg(t::elevated()))
                .on_click(cx.listener(move |this, _, _, cx| {
                    flip(&mut this.want);
                    cx.notify();
                }));
        }
        list = list.child(row);
    }

    let button = |id: &'static str, mark: &'static str, label: &'static str| {
        div()
            .id(id)
            .flex_1()
            .h(px(28.0))
            .flex()
            .items_center()
            .justify_center()
            .border_1()
            .border_color(t::accent())
            .text_xs()
            .text_color(t::accent())
            .hover(|st| st.bg(t::elevated()))
            .tooltip(super::icons::tip(label))
            .child(super::icons::glyph(mark, t::accent()))
    };
    list = list.child(
        div()
            .flex()
            .gap_2()
            .pt_2()
            .child(button("style-apply", "check", "Paste  (Enter)").on_click(cx.listener(
                |this, _, _, cx| {
                    this.apply_style();
                    cx.notify();
                },
            )))
            .child(button("style-cancel", "close", "Cancel  (Esc)").on_click(cx.listener(
                |this, _, _, cx| {
                    this.style_open = false;
                    cx.notify();
                },
            ))),
    );

    div()
        .id("style-sheet")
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
                this.style_open = false;
                cx.notify();
            }),
        )
        .child(list)
}
