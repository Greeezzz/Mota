//! The bottom panel: a ruler, a lane per layer, and a playhead you can scrub.

use std::cell::RefCell;
use std::rc::Rc;

use gpui::{div, prelude::*, px, relative, Bounds, Context, MouseButton, Pixels};

use super::{flatten, theme as t, timecode};
use crate::Player;

pub fn render(player: &mut Player, cx: &mut Context<Player>) -> gpui::Div {
    let total = player.duration_ms().max(1.0);
    let fps = player.loaded.as_ref().map(|l| l.scene.fps).unwrap_or(30.0);
    let rows = player
        .loaded
        .as_ref()
        .map(|l| flatten(&l.scene.layers))
        .unwrap_or_default();

    let mut names = div()
        .w(px(180.0))
        .flex_shrink_0()
        .flex()
        .flex_col()
        .border_r_1()
        .border_color(t::border())
        .child(div().h(px(24.0)).border_b_1().border_color(t::border()));
    let mut lanes = div().flex_1().min_w_0().flex().flex_col();

    for (depth, layer) in &rows {
        let selected = player.selected == Some(layer.id);
        names = names.child(
            div()
                .h(px(24.0))
                .flex()
                .items_center()
                .px_2()
                .pl(px(8.0 + *depth as f32 * 10.0))
                .bg(if selected {
                    t::row_selected()
                } else {
                    t::panel()
                })
                .border_b_1()
                .border_color(t::hairline())
                .text_xs()
                .truncate()
                .text_color(if selected { t::accent() } else { t::muted() })
                .child(layer.label.clone()),
        );

        let start = (layer.start_time as f64 / total).clamp(0.0, 1.0) as f32;
        let end = (layer.end_time as f64 / total).clamp(0.0, 1.0) as f32;
        let width = (end - start).max(0.004);
        // A clip has to read as a clip at a glance: the panel background is one
        // step darker than the lane, so a filled bar needs real fill, not #22262E.
        let bar_colour = if selected {
            t::accent_fill()
        } else if layer.hidden {
            t::hairline()
        } else {
            t::c(0x2C3745)
        };
        lanes = lanes.child(
            div()
                .h(px(24.0))
                .relative()
                .border_b_1()
                .border_color(t::hairline())
                .bg(t::bg())
                .child(
                    div()
                        .absolute()
                        .top(px(7.0))
                        .left(relative(start))
                        .w(relative(width))
                        .h(px(12.0))
                        .bg(bar_colour)
                        .border_l_2()
                        .border_color(if selected {
                            t::accent()
                        } else {
                            t::c(0x3E4A5A)
                        }),
                ),
        );
    }

    // Scrub: the lane area records its own bounds, because a click's position is
    // window-relative and the mapping to time needs the box it landed in.
    let bounds: Rc<RefCell<Option<Bounds<Pixels>>>> = Rc::new(RefCell::new(None));
    let record = bounds.clone();
    let seek_bounds = bounds.clone();

    let lanes_area = div()
        .on_children_prepainted(move |boxes: Vec<Bounds<Pixels>>, _window, _cx| {
            if let Some(first) = boxes.first() {
                *record.borrow_mut() = Some(*first);
            }
        })
        .id("tl-lanes")
        .flex_1()
        .min_w_0()
        .relative()
        .child(
            div()
                .h(px(24.0))
                .relative()
                .border_b_1()
                .border_color(t::border())
                .child(
                    div()
                        .size_full()
                        .flex()
                        .items_end()
                        .font_family(t::MONO)
                        .text_xs()
                        .text_color(t::faint())
                        .child(ruler(total, fps)),
                ),
        )
        .child(lanes)
        .child(playhead(player.playhead_ms / total))
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |this, ev: &gpui::MouseDownEvent, _window, cx| {
                let Some(boxes) = *seek_bounds.borrow() else {
                    return;
                };
                let width = f32::from(boxes.size.width);
                if width <= 0.0 {
                    return;
                }
                let x = f32::from(ev.position.x - boxes.origin.x);
                let frac = (x / width).clamp(0.0, 1.0) as f64;
                this.playing = false;
                this.playhead_ms = frac * this.duration_ms().max(1.0);
                cx.notify();
            }),
        );

    div()
        .h(px(220.0))
        .flex_shrink_0()
        .flex()
        .flex_col()
        .bg(t::panel())
        .border_t_1()
        .border_color(t::border())
        .child(
            div()
                .h(px(26.0))
                .px_3()
                .flex()
                .items_center()
                .justify_between()
                .border_b_1()
                .border_color(t::border())
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_3()
                        .text_xs()
                        .text_color(t::muted())
                        .child("TIMELINE")
                        .child(
                            div()
                                .text_color(t::faint())
                                .child(format!("{} LAYERS", rows.len())),
                        )
                        .child(
                            div()
                                .font_family(t::MONO)
                                .text_color(t::accent())
                                .child(timecode(player.playhead_ms, fps)),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .text_xs()
                        .text_color(t::faint())
                        .child("SNAP")
                        .child("LOOP")
                        .child("FIT"),
                ),
        )
        .child(
            div()
                .flex_1()
                .min_h_0()
                .flex()
                .child(div().w(px(180.0)).flex_shrink_0().child(names))
                .child(lanes_area),
        )
}

fn playhead(frac: f64) -> gpui::Div {
    div()
        .absolute()
        .top(px(0.0))
        .bottom(px(0.0))
        .left(relative(frac as f32))
        .w(px(1.0))
        .bg(t::accent())
        .child(div().w(px(7.0)).h(px(6.0)).bg(t::accent()))
}

fn ruler(total_ms: f64, fps: f32) -> gpui::Div {
    let seconds = (total_ms / 1000.0).ceil() as i64;
    let step = (seconds / 10).max(1);
    let mut marks = div().relative().size_full();
    let mut s = 0;
    while s <= seconds {
        let frac = (s as f64 * 1000.0 / total_ms).clamp(0.0, 1.0) as f32;
        marks = marks.child(
            div()
                .absolute()
                .top(px(8.0))
                .left(relative(frac))
                .text_xs()
                .child(format!("{:02}", s)),
        );
        s += step;
    }
    // The unreadable detail is the point: the ticks are what make a keyframe's
    // position legible.
    let _ = fps;
    marks
}
