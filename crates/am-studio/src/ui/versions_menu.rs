//! The Versions panel: restore points of the open project.

use gpui::{div, prelude::*, px, Context, InteractiveElement, StatefulInteractiveElement};

use super::icons;
use super::theme as t;
use crate::Player;

fn small(id: impl Into<gpui::ElementId>, mark: &'static str, name: &'static str) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .size(px(26.0))
        .flex_shrink_0()
        .flex()
        .items_center()
        .justify_center()
        .rounded_md()
        .cursor_pointer()
        .hover(|st| st.bg(t::elevated()))
        .child(icons::glyph(mark, t::muted()))
        .tooltip(icons::tip(name))
}

pub fn render(player: &Player, cx: &mut Context<Player>) -> gpui::Stateful<gpui::Div> {
    if !player.versions_open {
        return div().id("versions-closed");
    }
    let mut list = div()
        .id("versions-list")
        .flex_1()
        .min_h_0()
        .overflow_y_scroll()
        .flex()
        .flex_col()
        .gap_1();
    if player.version_list.is_empty() {
        list = list.child(
            div()
                .py_3()
                .text_xs()
                .text_color(t::faint())
                .child("No versions yet. Keep one before a big change."),
        );
    }
    for (n, version) in player.version_list.iter().take(crate::versions::LISTED).enumerate() {
        let name = if version.name.is_empty() { "Version".to_string() } else { version.name.clone() };
        list = list.child(
            div()
                .h(px(32.0))
                .px_2()
                .flex()
                .items_center()
                .gap_2()
                .rounded_md()
                .hover(|st| st.bg(t::elevated()))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_sm()
                        .child(name),
                )
                .child(
                    div()
                        .flex_shrink_0()
                        .text_xs()
                        .text_color(t::faint())
                        .child(crate::versions::ago(version.at)),
                )
                .child(
                    small(("version-restore", n), "history", "Go back to this version").on_click(
                        cx.listener(move |this, _, _, cx| {
                            this.restore_version(n);
                            cx.notify();
                        }),
                    ),
                )
                .child(small(("version-del", n), "close", "Remove from the list").on_click(
                    cx.listener(move |this, _, _, cx| {
                        this.remove_version(n);
                        cx.notify();
                    }),
                )),
        );
    }
    let keep = div()
        .id("version-keep")
        .h(px(30.0))
        .flex()
        .items_center()
        .justify_center()
        .gap_2()
        .rounded_md()
        .border_1()
        .border_color(t::accent())
        .text_xs()
        .text_color(t::accent())
        .cursor_pointer()
        .hover(|st| st.bg(t::elevated()))
        .child(icons::glyph("plus", t::accent()))
        .child("Keep a version of the project as it is now")
        .on_click(cx.listener(|this, _, _, cx| {
            let name = format!("Version {}", this.version_list.len() + 1);
            if this.keep_version(&name) {
                this.notice = Some(format!("kept {name}"));
            }
            cx.notify();
        }));
    let panel = div()
        .w(px(460.0))
        .max_h(px(520.0))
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
                .child(div().text_xs().text_color(t::muted()).child("VERSIONS"))
                .child(
                    div()
                        .text_size(px(10.0))
                        .text_color(t::faint())
                        .child("Going back can be undone  ·  Esc to close"),
                ),
        )
        .child(keep)
        .child(list);
    div()
        .id("versions-menu")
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
                this.versions_open = false;
                cx.notify();
            }),
        )
        .child(panel)
}
