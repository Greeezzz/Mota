//! The timeline under the canvas: a ruler, a row per layer, a playhead.
//!
//! Names and lanes sit in one scroll box, so a row can never drift from its
//! name. The ruler stays put above it. Dragging is `crate::gesture`'s: this
//! only says where each press began.

use am_core::scene::{Fill, Layer, LayerKind};
use gpui::{
    div, prelude::*, px, relative, Bounds, Context, CursorStyle, MouseButton, MouseDownEvent,
    Pixels, SharedString,
};

use super::library::{droppable, Target};
use super::{
    display_name, flatten, font_missing, icons, theme as t, timecode, warn_mark,
};
use crate::gesture::{Gesture, Grip};
use crate::Player;

/// Width of the column left of the lanes. The ruler starts where it ends.
const LABELS: f32 = 112.0;
/// Height of one layer's row.
pub(crate) const ROW: f32 = 34.0;
const BAR: f32 = 28.0;
const RULER: f32 = 28.0;
/// A bar narrower than this has no room for its name: hovering it says it.
const NAMED: f32 = 44.0;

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
                .left(relative((from / total) as f32))
                .w(relative(((to.min(total) - from) / total) as f32))
                .bg(t::accent())
        })
        .collect()
}

/// The picture that says what kind of layer this is, and its bar's colour. A
/// shape filled with media is shown as media, which is what it is to the
/// person looking at it.
pub(super) fn kind_of(layer: &Layer) -> (&'static str, gpui::Hsla) {
    if let Fill::Media { uri, .. } = &layer.fill {
        let video = [".mp4", ".mov", ".webm", ".m4v", ".mkv"]
            .iter()
            .any(|end| uri.to_ascii_lowercase().ends_with(end));
        return (if video { "video" } else { "media" }, t::bar_media());
    }
    match layer.kind {
        LayerKind::Text(_) => ("text", t::bar_text()),
        LayerKind::Group | LayerKind::Nested(_) => ("group", t::bar_group()),
        LayerKind::Brush(_) => ("brush", t::bar_shape()),
        LayerKind::Null => ("null", t::bar_shape()),
        _ => ("shape", t::bar_shape()),
    }
}

/// Where a layer is about to land: a line along the top or bottom of its row.
fn landing_line(above: bool) -> gpui::Div {
    let line = div()
        .absolute()
        .left_0()
        .right_0()
        .h(px(3.0))
        .bg(t::pick());
    if above {
        line.top_0()
    } else {
        line.bottom_0()
    }
}

/// Makes a press on `element` take hold of a layer.
fn holds<E: InteractiveElement>(
    element: E,
    grip: Grip,
    id: u32,
    cx: &mut Context<Player>,
) -> E {
    let take = cx.listener(move |this, ev: &MouseDownEvent, window, cx| {
        cx.stop_propagation();
        this.root_focus.focus(window);
        this.begin_hold(grip, id, ev.position, ev.modifiers.shift);
        cx.notify();
    });
    element.on_mouse_down(MouseButton::Left, take)
}

/// A small button inside a row. It acts on the press, so that the row behind it
/// is not taken hold of as well.
fn row_button(
    id: SharedString,
    said: &'static str,
    cx: &mut Context<Player>,
    act: impl Fn(&mut Player) + 'static,
) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .h(px(BAR))
        .w(px(22.0))
        .flex_shrink_0()
        .flex()
        .items_center()
        .justify_center()
        .tooltip(icons::tip(said))
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |this, _, window, cx| {
                cx.stop_propagation();
                this.root_focus.focus(window);
                act(this);
                cx.notify();
            }),
        )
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
    // The lanes' width as last painted, to tell whether a name fits in a bar.
    let wide = player
        .track
        .ruler
        .borrow()
        .map_or(900.0, |b| f32::from(b.size.width));
    let (landing, caught) = match &player.gesture {
        Some(Gesture::Hold(hold)) => (
            hold.restacking.then_some(hold.over).flatten(),
            hold.caught,
        ),
        Some(Gesture::Scrub(caught)) => (None, *caught),
        _ => (None, None),
    };

    let mut names = div()
        .w(px(LABELS))
        .flex_shrink_0()
        .flex()
        .flex_col()
        .bg(t::panel());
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
        let (icon, tone) = kind_of(layer);
        let picture = match &layer.fill {
            Fill::Media { uri, .. } => player.thumbs.get(uri).cloned(),
            _ => None,
        };
        let ink = if selected { t::on_pick() } else { t::muted() };
        let land = landing.filter(|(over, _)| *over == id).map(|(_, a)| a);

        let mut pill = div()
            .id(SharedString::from(format!("tl-name-{id}")))
            .w_full()
            .h(px(BAR))
            .ml(px(*depth as f32 * 8.0))
            .flex()
            .items_center()
            .pl_1()
            .gap_1()
            .rounded_r_full()
            .cursor(CursorStyle::OpenHand)
            .bg(if selected { t::pick() } else { t::elevated() })
            .child(
                row_button(
                    format!("tl-tick-{id}").into(),
                    "Select several",
                    cx,
                    move |this| this.tick_layer(id),
                )
                .child(
                    div()
                        .size(px(16.0))
                        .rounded_full()
                        .flex()
                        .items_center()
                        .justify_center()
                        .border_1()
                        .border_color(ink)
                        .children(
                            selected
                                .then(|| icons::glyph("check", t::on_pick()).size(px(10.0))),
                        ),
                ),
            )
            .child(
                row_button(
                    format!("tl-eye-{id}").into(),
                    "Show or hide",
                    cx,
                    move |this| this.set_layer_hidden(id),
                )
                .child(icons::glyph(
                    if layer.hidden { "eye-off" } else { "eye" },
                    ink,
                )),
            )
            .child(match picture {
                // What the layer shows, as Alight Motion does, in place of the
                // word-for-a-picture for its kind.
                Some(thumb) => div()
                    .size(px(22.0))
                    .flex_shrink_0()
                    .rounded_sm()
                    .overflow_hidden()
                    .child(gpui::img(thumb).size_full())
                    .into_any_element(),
                None => icons::glyph(icon, ink).into_any_element(),
            });
        if font_missing(missing, layer)
            || layer.effects.iter().any(|e| !crate::support::handled(&e.id))
        {
            pill = pill.child(warn_mark());
        }
        let mut name = div()
            .id(SharedString::from(format!("tl-row-{id}")))
            .h(px(ROW))
            .flex_shrink_0()
            .relative()
            .flex()
            .items_center()
            .overflow_hidden()
            .child(holds(pill, Grip::Row, id, cx));
        if let Some(above) = land {
            name = name.child(landing_line(above));
        }
        names = names.child(droppable(name, Target::Layer(id), cx));

        let start = (layer.start_time as f64 / total).clamp(0.0, 1.0) as f32;
        let end = (layer.end_time as f64 / total).clamp(0.0, 1.0) as f32;
        let width = (end - start).max(0.006);
        let mut fill = tone;
        if layer.hidden {
            fill.a = 0.35;
        }
        let label = display_name(layer);
        let inside = width * wide >= NAMED;

        let mut bar = div()
            .id(SharedString::from(format!("tl-bar-{id}")))
            .absolute()
            .top(px((ROW - BAR) / 2.0))
            .left(relative(start))
            .w(relative(width))
            .h(px(BAR))
            .flex()
            .items_center()
            .overflow_hidden()
            .rounded_md()
            .bg(fill)
            .border_2()
            .border_color(if selected { t::pick() } else { fill })
            .cursor(CursorStyle::OpenHand)
            .tooltip(icons::tip_text(label.clone()));
        // How loud the footage is where this layer shows it.
        if let Fill::Media { uri, .. } = &layer.fill {
            if let Some(peaks) = player.peaks_of(uri) {
                let across = (width * wide).max(1.0);
                let columns = ((across / 3.0) as usize).clamp(4, 240);
                let length = (layer.end_time - layer.start_time).max(1);
                let from = layer.in_time + (0 - layer.start_time).max(0);
                let mut ink = t::text();
                ink.a = if layer.muted { 0.12 } else { 0.4 };
                for c in 0..columns {
                    let a = from + length * c as i64 / columns as i64;
                    let b = from + length * (c as i64 + 1) / columns as i64;
                    let loud = peaks.between(a, b) as f32 / 255.0;
                    if loud <= 0.02 {
                        continue;
                    }
                    bar = bar.child(
                        div()
                            .absolute()
                            .bottom(px(1.0))
                            .left(relative(c as f32 / columns as f32))
                            .w(relative(0.7 / columns as f32))
                            .h(px((BAR - 6.0) * loud.max(0.06)))
                            .rounded_sm()
                            .bg(ink),
                    );
                }
            }
        }
        if inside {
            bar = bar.child(
                div()
                    .px_2()
                    .min_w_0()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .text_xs()
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .text_color(if layer.hidden { t::muted() } else { t::text() })
                    .child(label.clone()),
            );
        }
        if selected {
            // The two ends, to pull the layer longer or shorter. Narrow ones on
            // a short bar, so there is still a middle to move it by.
            let grab = (width * wide / 4.0).clamp(3.0, 8.0);
            for (grip, front) in [(Grip::Start, true), (Grip::End, false)] {
                let handle = div()
                    .id(SharedString::from(format!("tl-end-{id}-{front}")))
                    .absolute()
                    .top_0()
                    .bottom_0()
                    .w(px(grab))
                    .bg(t::pick())
                    .cursor(CursorStyle::ResizeLeftRight);
                let handle = if front {
                    handle.left_0()
                } else {
                    handle.right_0()
                };
                bar = bar.child(holds(handle, grip, id, cx));
            }
        }

        let mut lane = div()
            .id(SharedString::from(format!("tl-lane-{id}")))
            .w_full()
            .h(px(ROW))
            .flex_shrink_0()
            .relative();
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
        lane = lane.child(holds(bar, Grip::Bar, id, cx));
        // One square per keyframe inside the layer's own stretch. A piece of a
        // longer animation keeps the whole of it, out to both sides: those keys
        // are in the file and still shape what plays, they just have no place
        // on this bar.
        let span = (layer.start_time as f64 - 1.0, layer.end_time as f64 + 1.0);
        for mark in marks
            .iter()
            .filter(|m| m.layer == id && m.ms >= span.0 && m.ms <= span.1)
        {
            let frac = (mark.ms / total).clamp(0.0, 1.0) as f32;
            let picked = player.mark.is_some_and(|(l, p, time)| {
                l == mark.layer && p == mark.prop && (time - mark.time).abs() < 1e-4
            });
            let hit = *mark;
            lane = lane.child(
                div()
                    .id(SharedString::from(format!(
                        "kf-{}-{:?}-{:.3}",
                        mark.layer, mark.prop, mark.time
                    )))
                    .absolute()
                    .top(px(ROW - 12.0))
                    .left(relative(frac))
                    .ml(px(-3.0))
                    .size(px(7.0))
                    .rounded_sm()
                    .bg(if picked { t::pick() } else { t::muted() })
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.pick_mark(hit);
                            cx.notify();
                        }),
                    ),
            );
        }
        if let Some(above) = land {
            lane = lane.child(landing_line(above));
        }
        lanes = lanes.child(droppable(lane, Target::Layer(id), cx));
    }

    let ruler_area = player.track.ruler.clone();
    let rows_area = player.track.rows.clone();

    let time = div()
        .w(px(LABELS))
        .flex_shrink_0()
        .h_full()
        .flex()
        .items_center()
        .justify_center()
        .font_family(t::MONO)
        .text_sm()
        .font_weight(gpui::FontWeight::BOLD)
        .text_color(t::accent())
        .child(timecode(player.playhead_ms, fps));
    let beats: Vec<gpui::Div> = player
        .loaded
        .as_ref()
        .map(|l| l.scene.bookmarks.as_slice())
        .unwrap_or_default()
        .iter()
        .filter(|&&beat| beat >= 0.0 && beat <= total)
        .map(|&beat| {
            div()
                .absolute()
                .bottom(px(3.0))
                .left(relative((beat / total) as f32))
                .ml(px(-2.0))
                .size(px(5.0))
                .rounded_full()
                .bg(t::pick())
        })
        .collect();
    let area = div()
        .on_children_prepainted(move |boxes: Vec<Bounds<Pixels>>, _window, _cx| {
            *ruler_area.borrow_mut() = boxes.first().copied();
        })
        .id("tl-ruler")
        .flex_1()
        .min_w_0()
        .h_full()
        .relative()
        .cursor(CursorStyle::PointingHand)
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(|this, ev: &MouseDownEvent, window, cx| {
                this.root_focus.focus(window);
                this.begin_scrub(ev.position);
                cx.notify();
            }),
        )
        .child(ruler(&ticks))
        .children(beats)
        .children(cached_bars(player));
    let ruler_row = div()
        .h(px(RULER))
        .flex_shrink_0()
        .flex()
        .bg(t::panel())
        .border_b_1()
        .border_color(t::border())
        .child(time)
        .child(area);

    // A press where no bar is runs the playhead from there.
    let lanes = lanes.id("tl-lanes").on_mouse_down(
        MouseButton::Left,
        cx.listener(|this, ev: &MouseDownEvent, window, cx| {
            this.root_focus.focus(window);
            this.begin_scrub(ev.position);
            cx.notify();
        }),
    );
    let scroll = div()
        .id("tl-scroll")
        .flex_1()
        .min_h_0()
        .overflow_y_scroll()
        .child(
            div()
                .on_children_prepainted(move |boxes: Vec<Bounds<Pixels>>, _window, _cx| {
                    *rows_area.borrow_mut() = boxes.first().copied();
                })
                .w_full()
                .child(div().w_full().flex().child(names).child(lanes)),
        )
        // Open ground under the last row, for dropping a new layer on.
        .child(droppable(
            div().id("tl-new-layer").w_full().h(px(64.0)),
            Target::New,
            cx,
        ));

    let mut over_all = div()
        .absolute()
        .top(px(0.0))
        .bottom(px(0.0))
        .left(px(LABELS))
        .right(px(0.0))
        .child(playhead(player.playhead_ms / total));
    // What an export leaves out, dimmed: before the in point and after the out.
    if let Some((from, to)) = player.export_window() {
        let shade = |left: f64, right: f64| {
            div()
                .absolute()
                .top(px(0.0))
                .bottom(px(0.0))
                .left(relative((left / total).clamp(0.0, 1.0) as f32))
                .w(relative(((right - left) / total).clamp(0.0, 1.0) as f32))
                .bg(gpui::Hsla::from(gpui::rgba(0x0C0D1099)))
        };
        over_all = over_all.child(shade(0.0, from)).child(shade(to, total));
    }
    if let Some(at) = caught {
        over_all = over_all.child(
            div()
                .absolute()
                .top(px(0.0))
                .bottom(px(0.0))
                .left(relative((at as f64 / total).clamp(0.0, 1.0) as f32))
                .w(px(2.0))
                .bg(t::pick()),
        );
    }

    div()
        .h(px(292.0))
        .flex_shrink_0()
        .flex()
        .flex_col()
        .bg(t::bg())
        .border_t_1()
        .border_color(t::border())
        .child(
            div()
                .flex_1()
                .min_h_0()
                .relative()
                .flex()
                .flex_col()
                .child(ruler_row)
                .child(scroll)
                // Drawn over ruler and lanes; it has no handlers, so presses
                // pass through to them.
                .child(over_all)
                .child(
                    div()
                        .id("tl-add-text")
                        .absolute()
                        .right(px(24.0))
                        .bottom(px(126.0))
                        .size(px(32.0))
                        .rounded_full()
                        .flex()
                        .items_center()
                        .justify_center()
                        .bg(t::elevated())
                        .border_1()
                        .border_color(t::border())
                        .hover(|st| st.bg(t::row_selected()))
                        .shadow_lg()
                        .occlude()
                        .child(icons::glyph("text", t::text()))
                        .tooltip(icons::tip("Add text at the playhead"))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.add_text_layer();
                            cx.notify();
                        })),
                )
                .child(
                    div()
                        .id("tl-add-shape")
                        .absolute()
                        .right(px(24.0))
                        .bottom(px(82.0))
                        .size(px(32.0))
                        .rounded_full()
                        .flex()
                        .items_center()
                        .justify_center()
                        .bg(t::elevated())
                        .border_1()
                        .border_color(t::border())
                        .hover(|st| st.bg(t::row_selected()))
                        .shadow_lg()
                        .occlude()
                        .child(icons::glyph("shape", t::text()))
                        .tooltip(icons::tip("Add a shape or a null object at the playhead"))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.add_menu = true;
                            cx.notify();
                        })),
                )
                .child(
                    div()
                        .id("tl-add")
                        .absolute()
                        .right(px(16.0))
                        .bottom(px(14.0))
                        .size(px(48.0))
                        .rounded_full()
                        .flex()
                        .items_center()
                        .justify_center()
                        .bg(t::accent_fill())
                        .hover(|st| st.bg(t::accent()))
                        .shadow_lg()
                        .occlude()
                        .child(icons::glyph("plus", t::on_accent()).size(px(24.0)))
                        .tooltip(icons::tip("Add a photo or video at the playhead"))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.begin_add_layer();
                            cx.notify();
                        })),
                ),
        )
}

fn playhead(frac: f64) -> gpui::Div {
    let frac = frac.clamp(0.0, 1.0) as f32;
    div()
        .absolute()
        .top(px(0.0))
        .bottom(px(0.0))
        .left(relative(frac))
        .w(px(2.0))
        .ml(px(-1.0))
        .bg(t::accent())
        .child(
            div()
                .absolute()
                .top(px(0.0))
                .left(px(-5.0))
                .w(px(12.0))
                .h(px(12.0))
                .rounded_b_full()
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
                .top(px(5.0))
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
