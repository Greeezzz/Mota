//! The Export menu: every way the project can be taken out, in one list.

use gpui::{div, prelude::*, px, Context, InteractiveElement, StatefulInteractiveElement};

use super::theme as t;
use crate::export::Format;
use crate::Player;

fn format_mark(format: Format) -> &'static str {
    match format {
        Format::Mp4 | Format::Mov | Format::Mkv | Format::Webm | Format::Gif => "video",
        Format::Png => "image",
        Format::Mp3 => "sound",
        Format::Xml => "doc",
    }
}

pub fn render(player: &Player, cx: &mut Context<Player>) -> gpui::Stateful<gpui::Div> {
    if !player.export_menu {
        return div().id("export-menu-closed");
    }
    let mut list = div()
        .w(px(420.0))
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
        .child(div().pb_1().text_xs().text_color(t::muted()).child("EXPORT AS"));

    for (heading, formats) in Format::MENU {
        list = list.child(
            div()
                .pt_2()
                .text_size(px(10.0))
                .text_color(t::faint())
                .child(heading),
        );
        for &format in formats {
            list = list.child(
                div()
                    .id(("export-format", format as usize))
                    .h(px(36.0))
                    .px_2()
                    .flex()
                    .items_center()
                    .gap_3()
                    .rounded_sm()
                    .cursor_pointer()
                    .hover(|st| st.bg(t::elevated()))
                    .child(super::icons::glyph(format_mark(format), t::muted()))
                    .child(
                        div()
                            .w(px(48.0))
                            .flex_shrink_0()
                            .text_sm()
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(t::text())
                            .child(format.label()),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_xs()
                            .text_color(t::muted())
                            .child(format.detail()),
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.export_as(format);
                        cx.notify();
                    })),
            );
        }
    }
    let ranged = player.export_window().is_some();
    let chip = |id: &'static str, label: &'static str| {
        div()
            .id(id)
            .h(px(26.0))
            .px_3()
            .flex()
            .items_center()
            .rounded_md()
            .border_1()
            .border_color(t::border())
            .text_xs()
            .text_color(t::muted())
            .cursor_pointer()
            .hover(|st| st.bg(t::elevated()).text_color(t::text()))
            .child(label)
    };
    list = list
        .child(
            div()
                .pt_2()
                .text_size(px(10.0))
                .text_color(t::faint())
                .child("RANGE  ·  video formats, from the playhead"),
        )
        .child(
            div()
                .px_2()
                .flex()
                .items_center()
                .gap_2()
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_xs()
                        .font_family(t::MONO)
                        .text_color(if ranged { t::accent() } else { t::muted() })
                        .child(player.range_label()),
                )
                .child(chip("range-in", "In  (I)").on_click(cx.listener(
                    |this, _, _, cx| {
                        this.set_range_in();
                        cx.notify();
                    },
                )))
                .child(chip("range-out", "Out  (O)").on_click(cx.listener(
                    |this, _, _, cx| {
                        this.set_range_out();
                        cx.notify();
                    },
                )))
                .children(ranged.then(|| {
                    chip("range-clear", "Clear").on_click(cx.listener(|this, _, _, cx| {
                        this.clear_range();
                        cx.notify();
                    }))
                })),
        );
    list = list
        .child(
            div()
                .pt_2()
                .text_size(px(10.0))
                .text_color(t::faint())
                .child("BATCH"),
        )
        .child(
            div()
                .id("export-variants")
                .h(px(36.0))
                .px_2()
                .flex()
                .items_center()
                .gap_3()
                .rounded_sm()
                .cursor_pointer()
                .hover(|st| st.bg(t::elevated()))
                .child(super::icons::glyph("video", t::muted()))
                .child(
                    div()
                        .w(px(48.0))
                        .flex_shrink_0()
                        .text_sm()
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .text_color(t::text())
                        .child("Many"),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_xs()
                        .text_color(t::muted())
                        .child("One video per photo: swap, export, repeat"),
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    this.open_variants();
                    cx.notify();
                })),
        );
    list = list.child(
        div()
            .pt_2()
            .text_size(px(10.0))
            .text_color(t::faint())
            .child("Esc to close"),
    );

    div()
        .id("export-menu")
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
                this.export_menu = false;
                cx.notify();
            }),
        )
        .child(list)
}
