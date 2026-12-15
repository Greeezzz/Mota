//! The sheet for a project that starts empty: a name, a size, a frame rate, a
//! length and a background, then Create.

use gpui::{div, prelude::*, px, Context};

use super::theme as t;
use crate::project::BACKGROUNDS;
use crate::Player;

/// Sizes people reach for, as (label, width, height).
const SIZES: [(&str, u32, u32); 5] = [
    ("9:16", 1080, 1920),
    ("1:1", 1080, 1080),
    ("4:5", 1080, 1350),
    ("16:9", 1920, 1080),
    ("4:3", 1440, 1080),
];
const RATES: [u32; 4] = [24, 30, 60, 120];
const LENGTHS: [u32; 5] = [5, 10, 15, 30, 60];

/// A small pick-one button.
fn chip(id: (&'static str, usize), label: String, on: bool) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .h(px(26.0))
        .px_3()
        .flex()
        .items_center()
        .rounded_sm()
        .border_1()
        .border_color(if on { t::accent() } else { t::border() })
        .bg(if on { t::row_selected() } else { t::panel() })
        .text_color(if on { t::accent() } else { t::muted() })
        .text_xs()
        .hover(|st| st.bg(t::elevated()))
        .child(label)
}

fn heading(text: &'static str) -> gpui::Div {
    div()
        .pt_1()
        .text_xs()
        .font_weight(gpui::FontWeight::SEMIBOLD)
        .text_color(t::faint())
        .child(text)
}

/// One typed line. Every field here takes its keys itself: `pick` says which
/// string of the sheet it edits, and `digits` keeps it to numbers.
fn field(
    id: &'static str,
    focus: &gpui::FocusHandle,
    value: &str,
    hint: &'static str,
    width: f32,
    digits: bool,
    pick: fn(&mut Player) -> &mut String,
    cx: &mut Context<Player>,
) -> gpui::Stateful<gpui::Div> {
    let focused = focus.clone();
    div()
        .id(id)
        .w(px(width))
        .h(px(30.0))
        .px_2()
        .flex()
        .items_center()
        .bg(t::bg())
        .border_1()
        .border_color(t::border())
        .text_xs()
        .track_focus(focus)
        .on_mouse_down(
            gpui::MouseButton::Left,
            cx.listener(move |_, _, window, cx| {
                focused.focus(window);
                cx.notify();
            }),
        )
        .on_key_down(cx.listener(move |this, ev: &gpui::KeyDownEvent, _, cx| {
            let ks = &ev.keystroke;
            match ks.key.as_str() {
                "enter" => this.create_blank_project(),
                "escape" => this.blank.open = false,
                "backspace" => {
                    pick(this).pop();
                }
                _ => {
                    if ks.modifiers.control || ks.modifiers.alt {
                        return;
                    }
                    let typed = match ks.key_char.as_deref() {
                        Some(c) if !c.is_empty() => Some(c.to_string()),
                        _ if ks.key == "space" => Some(" ".to_string()),
                        _ if ks.key.len() == 1 => Some(ks.key.clone()),
                        _ => None,
                    };
                    let Some(ch) = typed else { return };
                    if ch.chars().any(char::is_control) || (digits && !ch.chars().all(|c| c.is_ascii_digit())) {
                        return;
                    }
                    let field = pick(this);
                    if field.chars().count() < if digits { 5 } else { 40 } {
                        field.push_str(&ch);
                    }
                }
            }
            this.blank.error = None;
            cx.stop_propagation();
            cx.notify();
        }))
        .child(if value.is_empty() {
            div().text_color(t::faint()).child(hint)
        } else {
            div().text_color(t::text()).child(value.to_string())
        })
}

pub(super) fn sheet(player: &Player, cx: &mut Context<Player>) -> gpui::Stateful<gpui::Div> {
    if !player.blank.open {
        return div().id("blank-closed");
    }
    let blank = &player.blank;

    let mut sizes = div().flex().flex_wrap().gap_2();
    for (i, (label, w, h)) in SIZES.into_iter().enumerate() {
        let on = blank.width == w.to_string() && blank.height == h.to_string();
        sizes = sizes.child(
            chip(("blank-size", i), format!("{label}  {w}×{h}"), on).on_click(cx.listener(
                move |this, _, _, cx| {
                    this.blank.width = w.to_string();
                    this.blank.height = h.to_string();
                    this.blank.error = None;
                    cx.notify();
                },
            )),
        );
    }
    let mut rates = div().flex().gap_2();
    for (i, fps) in RATES.into_iter().enumerate() {
        rates = rates.child(
            chip(("blank-rate", i), format!("{fps} fps"), blank.fps == fps).on_click(
                cx.listener(move |this, _, _, cx| {
                    this.blank.fps = fps;
                    cx.notify();
                }),
            ),
        );
    }
    let mut lengths = div().flex().items_center().gap_2();
    for (i, secs) in LENGTHS.into_iter().enumerate() {
        lengths = lengths.child(
            chip(("blank-length", i), format!("{secs} s"), blank.seconds == secs.to_string())
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.blank.seconds = secs.to_string();
                    this.blank.error = None;
                    cx.notify();
                })),
        );
    }
    let mut colours = div().flex().gap_2();
    for (i, (name, rgb)) in BACKGROUNDS.into_iter().enumerate() {
        let value = u32::from_str_radix(rgb, 16).unwrap_or(0);
        let on = blank.background == i;
        colours = colours.child(
            div()
                .id(("blank-bg", i))
                .h(px(26.0))
                .pl_1()
                .pr_3()
                .flex()
                .items_center()
                .gap_2()
                .rounded_sm()
                .border_1()
                .border_color(if on { t::accent() } else { t::border() })
                .bg(if on { t::row_selected() } else { t::panel() })
                .text_xs()
                .text_color(if on { t::accent() } else { t::muted() })
                .hover(|st| st.bg(t::elevated()))
                .child(
                    div()
                        .size(px(16.0))
                        .rounded_sm()
                        .border_1()
                        .border_color(t::border())
                        .bg(gpui::Hsla::from(gpui::rgb(value))),
                )
                .child(name)
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.blank.background = i;
                    cx.notify();
                })),
        );
    }

    div()
        .id("blank-sheet")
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
                this.blank.open = false;
                cx.notify();
            }),
        )
        .child(
            div()
                .w(px(520.0))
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
                        .text_xs()
                        .text_color(t::muted())
                        .child("NEW PROJECT"),
                )
                .child(heading("NAME"))
                .child(field(
                    "blank-name",
                    &player.blank_focus[0],
                    &blank.name,
                    "Untitled",
                    488.0,
                    false,
                    |p| &mut p.blank.name,
                    cx,
                ))
                .child(heading("SIZE"))
                .child(sizes)
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(field(
                            "blank-width",
                            &player.blank_focus[1],
                            &blank.width,
                            "width",
                            84.0,
                            true,
                            |p| &mut p.blank.width,
                            cx,
                        ))
                        .child(div().text_xs().text_color(t::faint()).child("×"))
                        .child(field(
                            "blank-height",
                            &player.blank_focus[2],
                            &blank.height,
                            "height",
                            84.0,
                            true,
                            |p| &mut p.blank.height,
                            cx,
                        ))
                        .child(div().text_xs().text_color(t::faint()).child("px")),
                )
                .child(heading("FRAME RATE"))
                .child(rates)
                .child(heading("LENGTH"))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(field(
                            "blank-seconds",
                            &player.blank_focus[3],
                            &blank.seconds,
                            "seconds",
                            72.0,
                            true,
                            |p| &mut p.blank.seconds,
                            cx,
                        ))
                        .child(div().text_xs().text_color(t::faint()).child("s"))
                        .child(lengths),
                )
                .child(heading("BACKGROUND"))
                .child(colours)
                .child(
                    div()
                        .pt_2()
                        .flex()
                        .items_center()
                        .justify_between()
                        .child(
                            div()
                                .text_xs()
                                .text_color(t::danger())
                                .child(blank.error.clone().unwrap_or_default()),
                        )
                        .child(
                            div()
                                .flex()
                                .gap_2()
                                .child(
                                    div()
                                        .id("blank-cancel")
                                        .h(px(28.0))
                                        .px_3()
                                        .flex()
                                        .items_center()
                                        .border_1()
                                        .border_color(t::border())
                                        .text_xs()
                                        .text_color(t::muted())
                                        .hover(|st| st.bg(t::elevated()))
                                        .child("Cancel")
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.blank.open = false;
                                            cx.notify();
                                        })),
                                )
                                .child(
                                    div()
                                        .id("blank-create")
                                        .h(px(28.0))
                                        .px_4()
                                        .flex()
                                        .items_center()
                                        .rounded_sm()
                                        .bg(t::accent_fill())
                                        .text_color(t::on_accent())
                                        .text_xs()
                                        .font_weight(gpui::FontWeight::SEMIBOLD)
                                        .hover(|st| st.bg(t::accent()))
                                        .child("Create")
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.create_blank_project();
                                            cx.notify();
                                        })),
                                ),
                        ),
                ),
        )
}
