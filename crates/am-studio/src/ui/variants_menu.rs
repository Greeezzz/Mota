//! The Variants panel: one preset, many photos, one video each.

use gpui::{div, prelude::*, px, Context, InteractiveElement, StatefulInteractiveElement};

use super::icons;
use super::theme as t;
use crate::variants::{Report, FORMATS};
use crate::Player;

fn heading(text: &'static str) -> gpui::Div {
    div()
        .pt_1()
        .text_size(px(10.0))
        .text_color(t::faint())
        .child(text)
}

/// A small outlined button.
fn button(id: impl Into<gpui::ElementId>, mark: &'static str, label: &'static str) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .h(px(28.0))
        .px_3()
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
        .child(icons::glyph(mark, t::accent()))
        .child(label)
}

fn shown_path(path: &std::path::Path) -> String {
    super::shorten(&path.to_string_lossy(), 52)
}

fn report_view(report: &Report, cx: &mut Context<Player>) -> gpui::Div {
    let headline = if report.stopped {
        format!("Stopped after {} of {} videos", report.made, report.total)
    } else {
        format!("Made {} videos", report.made)
    };
    let mut view = div()
        .flex()
        .flex_col()
        .gap_2()
        .child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(icons::glyph(
                    if report.stopped { "close" } else { "check" },
                    t::accent(),
                ))
                .child(
                    div()
                        .text_sm()
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .child(headline),
                ),
        )
        .child(
            div()
                .text_xs()
                .font_family(t::MONO)
                .text_color(t::muted())
                .child(shown_path(&report.folder)),
        );
    for (name, why) in &report.failed {
        view = view.child(
            div()
                .text_xs()
                .text_color(t::danger())
                .child(format!("{}: {}", super::shorten(name, 24), super::shorten(why, 60))),
        );
    }
    view.child(
        div()
            .flex()
            .gap_2()
            .pt_1()
            .child(
                button("variants-open-folder", "folder", "Open the folder").on_click(
                    cx.listener(|this, _, _, cx| {
                        this.open_variant_folder();
                        cx.notify();
                    }),
                ),
            )
            .child(
                button("variants-again", "plus", "Make more").on_click(cx.listener(
                    |this, _, _, cx| {
                        this.variant_report = None;
                        this.variant_plan.files.clear();
                        cx.notify();
                    },
                )),
            ),
    )
}

fn setup_view(player: &Player, cx: &mut Context<Player>) -> gpui::Div {
    let slots = player.variant_slots();
    let plan = &player.variant_plan;

    let mut slot_list = div().flex().flex_col().gap_1();
    for (i, slot) in slots.iter().enumerate() {
        let on = plan.slot.as_deref() == Some(slot.uri.as_str());
        let uri = slot.uri.clone();
        let mut picture = div()
            .size(px(32.0))
            .flex_shrink_0()
            .flex()
            .items_center()
            .justify_center()
            .rounded_sm()
            .overflow_hidden()
            .bg(t::elevated());
        picture = match player.thumbs.get(&slot.uri) {
            Some(thumb) => picture.child(gpui::img(thumb.clone()).size_full()),
            None => picture.child(icons::glyph("media", t::faint())),
        };
        let kind = match slot.kind {
            crate::slots::SlotKind::Video => "Video",
            _ => "Photo",
        };
        let uses = if slot.uses > 1 {
            format!("{kind} · {} layers", slot.uses)
        } else {
            kind.to_string()
        };
        slot_list = slot_list.child(
            div()
                .id(("variant-slot", i))
                .h(px(40.0))
                .px_2()
                .flex()
                .items_center()
                .gap_2()
                .rounded_md()
                .border_1()
                .border_color(if on { t::accent() } else { gpui::Hsla::transparent_black() })
                .when(on, |d| d.bg(t::row_selected()))
                .cursor_pointer()
                .hover(|st| st.bg(t::elevated()))
                .child(picture)
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_xs()
                        .child(div().child(super::shorten(&slot.name, 30)))
                        .child(div().text_color(t::faint()).child(uses)),
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.pick_variant_slot(&uri);
                    cx.notify();
                })),
        );
    }

    let mut files = div()
        .id("variant-files")
        .max_h(px(150.0))
        .overflow_y_scroll()
        .flex()
        .flex_col();
    if plan.files.is_empty() {
        files = files.child(
            div()
                .py_2()
                .text_xs()
                .text_color(t::faint())
                .child("No files yet. Add the photos, one video comes out of each."),
        );
    }
    for (i, file) in plan.files.iter().enumerate() {
        let name = file
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        files = files.child(
            div()
                .h(px(24.0))
                .px_2()
                .flex()
                .items_center()
                .gap_2()
                .rounded_sm()
                .hover(|st| st.bg(t::elevated()))
                .child(
                    div()
                        .w(px(22.0))
                        .text_size(px(10.0))
                        .text_color(t::faint())
                        .child(format!("{}", i + 1)),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_xs()
                        .child(super::shorten(&name, 40)),
                )
                .child(
                    div()
                        .id(("variant-file-del", i))
                        .size(px(20.0))
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded_sm()
                        .cursor_pointer()
                        .hover(|st| st.bg(t::border()))
                        .child(icons::glyph("close", t::muted()))
                        .tooltip(icons::tip("Take out"))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if i < this.variant_plan.files.len() {
                                this.variant_plan.files.remove(i);
                            }
                            cx.notify();
                        })),
                ),
        );
    }

    let mut formats = div().flex().gap_1();
    for format in FORMATS {
        let on = plan.format == format;
        formats = formats.child(
            div()
                .id(("variant-format", format as usize))
                .h(px(26.0))
                .px_3()
                .flex()
                .items_center()
                .rounded_md()
                .border_1()
                .border_color(if on { t::accent() } else { t::border() })
                .text_xs()
                .text_color(if on { t::accent() } else { t::muted() })
                .when(on, |d| d.bg(t::row_selected()))
                .cursor_pointer()
                .hover(|st| st.bg(t::elevated()))
                .child(format.label())
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.variant_plan.format = format;
                    cx.notify();
                })),
        );
    }

    let count = plan.files.len();
    let folder = player.variant_folder();
    let ready = count > 0 && plan.slot.is_some();
    let start = div()
        .id("variants-start")
        .h(px(36.0))
        .flex()
        .items_center()
        .justify_center()
        .gap_2()
        .rounded_md()
        .text_sm()
        .font_weight(gpui::FontWeight::SEMIBOLD)
        .when(ready, |d| {
            d.bg(t::accent_fill())
                .text_color(t::on_accent())
                .cursor_pointer()
                .hover(|st| st.bg(t::accent()))
                .on_click(cx.listener(|this, _, _, cx| {
                    this.start_variants();
                    cx.notify();
                }))
        })
        .when(!ready, |d| d.bg(t::elevated()).text_color(t::faint()))
        .child(icons::glyph("export", if ready { t::on_accent() } else { t::faint() }))
        .child(match count {
            0 => "Add photos to start".to_string(),
            1 => "Make 1 video".to_string(),
            n => format!("Make {n} videos"),
        });

    div()
        .flex()
        .flex_col()
        .gap_2()
        .child(heading("SWAP THIS"))
        .child(slot_list)
        .child(heading("WITH THESE"))
        .child(files)
        .child(
            div()
                .flex()
                .gap_2()
                .child(button("variants-add", "plus", "Add photos").on_click(cx.listener(
                    |this, _, _, cx| {
                        this.pick_variant_files();
                        cx.notify();
                    },
                )))
                .children((count > 0).then(|| {
                    button("variants-clear", "close", "Clear").on_click(cx.listener(
                        |this, _, _, cx| {
                            this.variant_plan.files.clear();
                            cx.notify();
                        },
                    ))
                })),
        )
        .child(heading("SAVE IN"))
        .child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_xs()
                        .font_family(t::MONO)
                        .text_color(t::muted())
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .child(match &folder {
                            Some(f) => shown_path(f),
                            None => "next to the photos, in a folder called variants".to_string(),
                        }),
                )
                .child(button("variants-folder", "folder", "Change").on_click(cx.listener(
                    |this, _, _, cx| {
                        this.pick_variant_folder();
                        cx.notify();
                    },
                ))),
        )
        .child(heading("AS"))
        .child(formats)
        .child(div().pt_2().child(start))
}

pub fn render(player: &Player, cx: &mut Context<Player>) -> gpui::Stateful<gpui::Div> {
    if !player.variants_open {
        return div().id("variants-closed");
    }
    let body = match &player.variant_report {
        Some(report) => report_view(report, cx),
        None => setup_view(player, cx),
    };
    let panel = div()
        .id("variants-panel")
        .w(px(520.0))
        .max_h(px(680.0))
        .overflow_y_scroll()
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
                .child(div().text_xs().text_color(t::muted()).child("VARIANTS"))
                .child(
                    div()
                        .text_size(px(10.0))
                        .text_color(t::faint())
                        .child("One video per photo  ·  Esc to close"),
                ),
        )
        .child(body);
    div()
        .id("variants-menu")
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
                this.variants_open = false;
                cx.notify();
            }),
        )
        .child(panel)
}
