//! The timeline under the canvas: a ruler, a lane per layer, a playhead.
//!
//! The label column is a separate element from the lanes so a long layer name
//! cannot push the ruler out of alignment.

use std::cell::RefCell;
use std::rc::Rc;

use gpui::{div, prelude::*, px, relative, Bounds, Context, MouseButton, Pixels};

use super::{flatten, theme as t, timecode};
use crate::Player;

/// Width of the name column. The ruler starts where it ends.
const LABELS: f32 = 150.0;
const ROW: f32 = 26.0;

pub fn render(player: &mut Player, cx: &mut Context<Player>) -> gpui::Div {
    let total = player.duration_ms().max(1.0);
    let fps = player.loaded.as_ref().map(|l| l.scene.fps).unwrap_or(30.0);
    let rows = player
        .loaded
        .as_ref()
        .map(|l| flatten(&l.scene.layers))
        .unwrap_or_default();

    let mut names = div()
        .w(px(LABELS))
        .flex_shrink_0()
        .flex()
        .flex_col()
        .border_r_1()
        .border_color(t::border())
        .bg(t::panel())
        .child(div().h(px(34.0)).border_b_1().border_color(t::border()));
    let mut lanes = div().w_full().flex_1().min_w_0().flex().flex_col();
    // Every keyframe in the scene, once, then filtered per lane below: walking
    // the tree per row would be quadratic on a preset with fifty layers.
    let marks = player
        .loaded
        .as_ref()
        .map(|l| crate::marks_in(&l.scene.layers))
        .unwrap_or_default();

    for (depth, layer) in &rows {
        let selected = player.selected == Some(layer.id);
        let id = layer.id;
        names = names.child(
            div()
                .id(gpui::SharedString::from(format!("tl-name-{id}")))
                .h(px(ROW))
                .flex()
                .items_center()
                .gap_2()
                .pr_2()
                .pl(px(10.0 + *depth as f32 * 12.0))
                .bg(if selected {
                    t::row_selected()
                } else {
                    t::panel()
                })
                .border_b_1()
                .border_color(t::hairline())
                .text_xs()
                .text_color(if selected { t::text() } else { t::muted() })
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.selected = Some(id);
                    cx.notify();
                }))
                .child(div().min_w_0().truncate().child(if layer.label.is_empty() {
                    format!("layer {}", layer.id)
                } else {
                    layer.label.clone()
                })),
        );

        let start = (layer.start_time as f64 / total).clamp(0.0, 1.0) as f32;
        let end = (layer.end_time as f64 / total).clamp(0.0, 1.0) as f32;
        let width = (end - start).max(0.006);
        let bar = if selected {
            t::accent()
        } else if layer.hidden {
            t::hairline()
        } else {
            t::c(0x334155)
        };
        let mut lane = div()
            .id(gpui::SharedString::from(format!("tl-lane-{id}")))
            .w_full()
            .h(px(ROW))
            .relative()
            .border_b_1()
            .border_color(t::hairline())
            .bg(t::bg())
            .on_click(cx.listener(move |this, _, _, cx| {
                this.selected = Some(id);
                cx.notify();
            }))
            .child(
                div()
                    .absolute()
                    .top(px(7.0))
                    .left(relative(start))
                    .w(relative(width))
                    .h(px(12.0))
                    .rounded_sm()
                    .bg(bar)
                    .border_l_2()
                    .border_color(if selected {
                        t::on_accent()
                    } else {
                        t::c(0x4A5A70)
                    }),
            );
        // One square per keyframe. Small on purpose: a preset can carry dozens
        // per lane and they have to read as a rhythm, not as a wall.
        for mark in marks.iter().filter(|m| m.layer == id) {
            let frac = (mark.ms / total).clamp(0.0, 1.0) as f32;
            let picked = player.mark.is_some_and(|(l, p, time)| {
                l == mark.layer && p == mark.prop && (time - mark.time).abs() < 1e-4
            });
            let hit = *mark;
            lane = lane.child(
                div()
                    .id(gpui::SharedString::from(format!(
                        "kf-{}-{:?}-{:.3}",
                        mark.layer, mark.prop, mark.time
                    )))
                    .absolute()
                    .top(px(9.0))
                    .left(relative(frac))
                    .ml(px(-3.0))
                    .w(px(7.0))
                    .h(px(7.0))
                    .rounded_sm()
                    .bg(if picked { t::accent() } else { t::muted() })
                    .occlude()
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.pick_mark(hit);
                        cx.notify();
                    })),
            );
        }
        lanes = lanes.child(lane);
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
                .h(px(34.0))
                .relative()
                .border_b_1()
                .border_color(t::border())
                .bg(t::panel())
                .child(ruler(total)),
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
        .h(px(218.0))
        .flex_shrink_0()
        .flex()
        .flex_col()
        .bg(t::bg())
        .border_t_1()
        .border_color(t::border())
        .child(
            div()
                .h(px(34.0))
                .flex_shrink_0()
                .flex()
                .items_center()
                .justify_between()
                .border_b_1()
                .border_color(t::border())
                .bg(t::panel())
                .child(
                    div()
                        .w(px(LABELS))
                        .flex_shrink_0()
                        .h_full()
                        .px_3()
                        .flex()
                        .items_center()
                        .justify_between()
                        .border_r_1()
                        .border_color(t::border())
                        .child(
                            div()
                                .text_xs()
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .text_color(t::muted())
                                .child("Timeline"),
                        )
                        .child(
                            div()
                                .font_family(t::MONO)
                                .text_xs()
                                .text_color(t::faint())
                                .child(format!("{:.1}s", total / 1000.0)),
                        ),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .h_full()
                        .px_3()
                        .flex()
                        .items_center()
                        .justify_end()
                        .gap_3()
                        .font_family(t::MONO)
                        .text_xs()
                        .text_color(t::faint())
                        .child(format!("{:.0} fps", fps))
                        .child(timecode(player.playhead_ms, fps)),
                ),
        )
        .child(
            div()
                .flex_1()
                .min_h_0()
                .flex()
                .overflow_hidden()
                .child(names)
                .child(lanes_area),
        )
}

fn playhead(frac: f64) -> gpui::Div {
    let frac = frac.clamp(0.0, 1.0) as f32;
    div()
        .absolute()
        .top(px(0.0))
        .bottom(px(0.0))
        .left(relative(frac))
        .w(px(1.0))
        .bg(t::accent())
        .child(
            div()
                .absolute()
                .top(px(0.0))
                .left(px(-4.0))
                .w(px(9.0))
                .h(px(7.0))
                .rounded_b_sm()
                .bg(t::accent()),
        )
}

fn ruler(total_ms: f64) -> gpui::Div {
    let seconds = (total_ms / 1000.0).ceil() as i64;
    let step = (seconds / 10).max(1);
    let mut marks = div().relative().size_full();
    let mut s = 1;
    while s <= seconds {
        let frac = (s as f64 * 1000.0 / total_ms).clamp(0.0, 1.0) as f32;
        marks = marks.child(
            div()
                .absolute()
                .top(px(4.0))
                .left(relative(frac))
                .ml(px(-12.0))
                .w(px(24.0))
                .text_xs()
                .text_color(t::faint())
                .child(format!("{s}.0s")),
        );
        s += step;
    }
    marks
}
