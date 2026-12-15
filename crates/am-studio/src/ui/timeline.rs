//! The timeline under the canvas: a ruler, a lane per layer, a playhead.
//!
//! Names and lanes sit in one scroll box, so a row can never drift from its
//! name. The ruler stays put above it.

use std::cell::RefCell;
use std::rc::Rc;

use gpui::{div, prelude::*, px, relative, Bounds, Context, MouseButton, Pixels};

use super::library::{droppable, Target};
use super::{
    display_name, flatten, font_missing, kind_badge, shorten, theme as t, timecode, warn_mark,
};
use crate::Player;

/// Width of the name column. The ruler starts where it ends.
const LABELS: f32 = 180.0;
const ROW: f32 = 24.0;
const RULER: f32 = 24.0;

type Box2 = Rc<RefCell<Option<Bounds<Pixels>>>>;

/// A thin line under the ruler over the stretches the preview has ready.
fn cached_bars(player: &Player) -> Vec<gpui::Div> {
    let total = player.duration_ms();
    if total <= 0.0 {
        return Vec::new();
    }
    player
        .preview
        .cached()
        .into_iter()
        .map(|(from, to)| {
            div()
                .absolute()
                .bottom_0()
                .h(px(2.0))
                .left(gpui::relative((from / total) as f32))
                .w(gpui::relative(((to.min(total) - from) / total) as f32))
                .bg(t::accent())
        })
        .collect()
}

pub fn render(player: &mut Player, cx: &mut Context<Player>) -> gpui::Div {
    let total = player.duration_ms().max(1.0);
    let fps = player.loaded.as_ref().map(|l| l.scene.fps).unwrap_or(30.0);
    let rows = player
        .loaded
        .as_ref()
        .map(|l| flatten(&l.scene.layers))
        .unwrap_or_default();
    let missing = player
        .loaded
        .as_ref()
        .map(|l| l.missing_fonts.as_slice())
        .unwrap_or_default();
    let ticks = ticks(total);

    let mut names = div()
        .w(px(LABELS))
        .flex_shrink_0()
        .flex()
        .flex_col()
        .border_r_1()
        .border_color(t::border());
    let mut lanes = div().flex_1().min_w_0().flex().flex_col();
    // Every keyframe in the scene, once, then filtered per lane below: walking
    // the tree per row would be quadratic on a preset with fifty layers.
    let marks = player
        .loaded
        .as_ref()
        .map(|l| crate::marks_in(&l.scene.layers))
        .unwrap_or_default();

    for (depth, layer) in &rows {
        let selected = player.is_selected(layer.id);
        let id = layer.id;
        let room = 24usize.saturating_sub(depth * 2).max(8);
        let mut name = div()
            .id(gpui::SharedString::from(format!("tl-name-{id}")))
            .h(px(ROW))
            .flex_shrink_0()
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
            .on_click(cx.listener(move |this, ev: &gpui::ClickEvent, window, cx| {
                this.root_focus.focus(window);
                this.click_layer(id, ev.modifiers().shift);
                cx.notify();
            }))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .child(shorten(&display_name(layer), room)),
            );
        if font_missing(missing, layer) {
            name = name.child(warn_mark());
        }
        names = names.child(droppable(name, Target::Layer(id), cx));

        let start = (layer.start_time as f64 / total).clamp(0.0, 1.0) as f32;
        let end = (layer.end_time as f64 / total).clamp(0.0, 1.0) as f32;
        let width = (end - start).max(0.006);
        let (_, tone) = kind_badge(layer);
        let mut fill = if selected { t::accent() } else { tone };
        if !selected {
            fill.a = if layer.hidden { 0.12 } else { 0.32 };
        }
        let mut lane = div()
            .id(gpui::SharedString::from(format!("tl-lane-{id}")))
            .w_full()
            .h(px(ROW))
            .flex_shrink_0()
            .relative()
            .border_b_1()
            .border_color(t::hairline())
            .bg(if selected {
                t::row_selected()
            } else {
                t::bg()
            })
            .on_click(cx.listener(move |this, ev: &gpui::ClickEvent, window, cx| {
                this.root_focus.focus(window);
                this.click_layer(id, ev.modifiers().shift);
                cx.notify();
            }));
        for (frac, _) in &ticks {
            lane = lane.child(
                div()
                    .absolute()
                    .top(px(0.0))
                    .bottom(px(0.0))
                    .left(relative(*frac))
                    .w(px(1.0))
                    .bg(t::hairline()),
            );
        }
        lane = lane.child(
            div()
                .absolute()
                .top(px(5.0))
                .left(relative(start))
                .w(relative(width))
                .h(px(14.0))
                .rounded_sm()
                .bg(fill)
                .border_l_2()
                .border_color(if selected { t::on_accent() } else { tone }),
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
                    .top(px(8.0))
                    .left(relative(frac))
                    .ml(px(-3.0))
                    .w(px(7.0))
                    .h(px(7.0))
                    .rounded_sm()
                    .bg(if picked { t::on_accent() } else { t::muted() })
                    .occlude()
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.pick_mark(hit);
                        cx.notify();
                    })),
            );
        }
        lanes = lanes.child(droppable(lane, Target::Layer(id), cx));
    }

    // Scrub: the ruler records its own bounds, because a click's position is
    // window-relative and the mapping to time needs the box it landed in. The
    // lanes share its left edge and width.
    let bounds: Box2 = Rc::new(RefCell::new(None));
    let record = bounds.clone();

    let ruler_row = div()
        .h(px(RULER))
        .flex_shrink_0()
        .flex()
        .border_b_1()
        .border_color(t::border())
        .bg(t::panel())
        .child(
            div()
                .w(px(LABELS))
                .flex_shrink_0()
                .h_full()
                .border_r_1()
                .border_color(t::border()),
        );
    let area = div()
        .on_children_prepainted(move |boxes: Vec<Bounds<Pixels>>, _window, _cx| {
            if let Some(first) = boxes.first() {
                *record.borrow_mut() = Some(*first);
            }
        })
        .id("tl-ruler")
        .flex_1()
        .min_w_0()
        .h_full()
        .relative()
        .child(ruler(&ticks))
        .children(cached_bars(player));
    let ruler_row = ruler_row.child(scrub(area, bounds.clone(), cx));

    let scroll = div()
        .id("tl-scroll")
        .flex_1()
        .min_h_0()
        .overflow_y_scroll()
        .child(
            div()
                .w_full()
                .flex()
                .child(names)
                .child(scrub(lanes.id("tl-lanes"), bounds.clone(), cx)),
        );

    div()
        .h(px(236.0))
        .flex_shrink_0()
        .flex()
        .flex_col()
        .bg(t::bg())
        .border_t_1()
        .border_color(t::border())
        .child(
            div()
                .h(px(32.0))
                .flex_shrink_0()
                .px_3()
                .flex()
                .items_center()
                .justify_between()
                .border_b_1()
                .border_color(t::border())
                .bg(t::panel())
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_3()
                        .text_xs()
                        .child(
                            div()
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .text_color(t::muted())
                                .child("TIMELINE"),
                        )
                        .child(
                            div()
                                .text_color(t::faint())
                                .child(format!("{} layers", rows.len())),
                        ),
                )
                .child(
                    div()
                        .font_family(t::MONO)
                        .text_xs()
                        .text_color(t::accent())
                        .child(timecode(player.playhead_ms, fps)),
                ),
        )
        .child(
            div()
                .flex_1()
                .min_h_0()
                .relative()
                .flex()
                .flex_col()
                .child(ruler_row)
                .child(scroll)
                .child(droppable(
                    div()
                        .id("tl-new-layer")
                        .h(px(22.0))
                        .flex_shrink_0()
                        .flex()
                        .items_center()
                        .justify_center()
                        .border_t_1()
                        .border_color(t::border())
                        .text_size(px(10.0))
                        .text_color(t::faint())
                        .child("drop a photo or video here to add a layer at the playhead"),
                    Target::New,
                    cx,
                ))
                // Drawn over ruler and lanes; it has no handlers, so clicks
                // pass through to them.
                .child(
                    div()
                        .absolute()
                        .top(px(0.0))
                        .bottom(px(0.0))
                        .left(px(LABELS))
                        .right(px(0.0))
                        .child(playhead(player.playhead_ms / total)),
                ),
        )
}

/// Makes `element` seek on a click. It takes the element instead of returning a
/// listener, which would keep `cx` borrowed.
fn scrub<E: InteractiveElement>(element: E, bounds: Box2, cx: &mut Context<Player>) -> E {
    let seek = cx.listener(move |this, ev: &gpui::MouseDownEvent, _window, cx| {
        let Some(area) = *bounds.borrow() else {
            return;
        };
        let width = f32::from(area.size.width);
        if width <= 0.0 {
            return;
        }
        let x = f32::from(ev.position.x - area.origin.x);
        let frac = (x / width).clamp(0.0, 1.0) as f64;
        this.playing = false;
        this.playhead_ms = frac * this.duration_ms().max(1.0);
        cx.notify();
    });
    element.on_mouse_down(MouseButton::Left, seek)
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
                .h(px(8.0))
                .rounded_b_sm()
                .bg(t::accent()),
        )
}

/// Where the ruler is marked: (fraction of the scene, second). The step is the
/// smallest round one that keeps the labels from crowding.
fn ticks(total_ms: f64) -> Vec<(f32, i64)> {
    let seconds = (total_ms / 1000.0).floor() as i64;
    let step = [1, 2, 5, 10, 15, 30, 60]
        .into_iter()
        .find(|s| seconds / s <= 14)
        .unwrap_or(120);
    (1..)
        .map(|i| i * step)
        .take_while(|s| *s <= seconds)
        .map(|s| ((s as f64 * 1000.0 / total_ms) as f32, s))
        .collect()
}

fn ruler(ticks: &[(f32, i64)]) -> gpui::Div {
    let mut marks = div().relative().size_full();
    for (frac, second) in ticks {
        // A label centred on the very end would be cut in half.
        if *frac > 0.97 {
            continue;
        }
        marks = marks.child(
            div()
                .absolute()
                .top(px(4.0))
                .left(relative(*frac))
                .ml(px(-20.0))
                .w(px(40.0))
                .flex()
                .justify_center()
                .whitespace_nowrap()
                .font_family(t::MONO)
                .text_xs()
                .text_color(t::faint())
                .child(format!("{second}s")),
        );
    }
    marks
}
