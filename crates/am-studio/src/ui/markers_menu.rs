//! The Markers panel: every bookmark of the project, with a name for each.
//!
//! A marker is a point in time worth finding again — a beat, a cut. Clicking the
//! time takes the playhead there; the name is typed in place.

use gpui::{div, prelude::*, px, Context, InteractiveElement, StatefulInteractiveElement};

use super::icons;
use super::theme as t;
use crate::Player;

pub fn render(player: &Player, cx: &mut Context<Player>) -> gpui::Stateful<gpui::Div> {
    if !player.markers_open {
        return div().id("markers-closed");
    }
    let fps = player.loaded.as_ref().map_or(30.0, |l| l.scene.fps);
    let marks = player.markers();

    let mut list = div()
        .id("markers-list")
        .flex_1()
        .min_h_0()
        .overflow_y_scroll()
        .flex()
        .flex_col()
        .gap_1();
    if marks.is_empty() {
        list = list.child(
            div()
                .py_3()
                .text_xs()
                .text_color(t::faint())
                .child("No markers yet. Put the playhead somewhere and add one."),
        );
    }
    for (n, (at, name)) in marks.iter().cloned().enumerate() {
        let editing = player.marker_editing == Some(at);
        let time = div()
            .id(("marker-go", n))
            .w(px(84.0))
            .h(px(28.0))
            .flex_shrink_0()
            .flex()
            .items_center()
            .justify_center()
            .rounded_md()
            .cursor_pointer()
            .bg(t::elevated())
            .hover(|st| st.bg(t::accent_fill()))
            .font_family(t::MONO)
            .text_xs()
            .child(super::timecode(at as f64, fps))
            .tooltip(icons::tip("Go to this marker"))
            .on_click(cx.listener(move |this, _, _, cx| {
                this.playing = false;
                this.playhead_ms = at as f64;
                cx.notify();
            }));
        let label = if editing {
            super::inspector::edit_field(
                "marker-name",
                player.marker_focus.clone(),
                name.clone(),
                "name",
                false,
                cx,
                move |p, v| p.name_marker(at, v),
            )
            .flex_1()
            .mx_0()
            .my_0()
        } else {
            div()
                .id(("marker-name-show", n))
                .flex_1()
                .min_w_0()
                .h(px(28.0))
                .px_2()
                .flex()
                .items_center()
                .rounded_md()
                .cursor_pointer()
                .hover(|st| st.bg(t::elevated()))
                .overflow_hidden()
                .whitespace_nowrap()
                .text_sm()
                .text_color(if name.is_empty() { t::faint() } else { t::text() })
                .child(if name.is_empty() { "name it".to_string() } else { name.clone() })
                .tooltip(icons::tip("Click to name it"))
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.marker_editing = Some(at);
                    this.marker_focus.focus(window);
                    cx.notify();
                }))
        };
        list = list.child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(time)
                .child(label)
                .child(
                    div()
                        .id(("marker-del", n))
                        .size(px(24.0))
                        .flex_shrink_0()
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded_md()
                        .cursor_pointer()
                        .hover(|st| st.bg(t::elevated()))
                        .child(icons::glyph("close", t::muted()))
                        .tooltip(icons::tip("Remove this marker"))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.delete_marker(at);
                            cx.notify();
                        })),
                ),
        );
    }

    let add = div()
        .id("marker-add")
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
        .child("Add a marker at the playhead")
        .on_click(cx.listener(|this, _, _, cx| {
            let before = this.markers().len();
            this.toggle_bookmark();
            // A second press on the same spot takes the marker away again; here
            // it should only ever put one down.
            if this.markers().len() < before {
                this.toggle_bookmark();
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
                .child(div().text_xs().text_color(t::muted()).child("MARKERS"))
                .child(
                    div()
                        .text_size(px(10.0))
                        .text_color(t::faint())
                        .child("B adds one  ·  [ and ] jump  ·  Esc to close"),
                ),
        )
        .child(add)
        .child(list);
    div()
        .id("markers-menu")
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
                this.markers_open = false;
                this.marker_editing = None;
                cx.notify();
            }),
        )
        .child(panel)
}
