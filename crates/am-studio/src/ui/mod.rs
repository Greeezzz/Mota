//! The editor's window: layers, canvas, inspector, timeline.
//!
//! Four panels, one split each; the shell owns the layout and every panel is a
//! free function so it stays readable. All of them read the same `Player`, and
//! the only state they write is the playhead and the selection.

pub mod icons;
pub(crate) mod inspector;
pub(crate) mod library;
mod add_menu;
mod curve_graph;
mod effect_menu;
mod export_menu;
mod import_card;
mod markers_menu;
mod variants_menu;
mod versions_menu;
mod new_project;
mod projects;
mod style_sheet;
pub mod theme;
pub mod timeline;

use am_core::scene::Layer;
use gpui::{div, img, prelude::*, px, Context, ObjectFit, Window};

use crate::Player;
use theme as t;

/// Builds the whole window.
pub fn render(player: &mut Player, window: &mut Window, cx: &mut Context<Player>) -> gpui::Div {
    if player.loaded.is_none() {
        return projects::render(player, window, cx);
    }
    player.tick();
    let typing = [&player.text_focus, &player.size_focus, &player.color_focus]
        .iter()
        .any(|focus| focus.is_focused(window));
    // A drag is one step, recorded when the button comes up.
    if player.drag.is_none() && player.gesture.is_none() {
        player.commit(typing);
    }
    if player.playing && player.loaded.is_some() {
        window.request_animation_frame();
    }

    let picture = player
        .preview
        .frame(player.playhead_ms, player.playing)
        .filter(|_| player.loaded.is_some());
    // GPUI keys its atlas by image id, so a picture that is no longer shown is
    // released or the atlas keeps every frame ever painted.
    if let Some(previous) = player.last_image.take() {
        if picture.as_ref().map(|p| p.id) != Some(previous.id) {
            let _ = window.drop_image(previous);
        }
    }
    player.last_image = picture.clone();
    player.make_thumbnails();
    player.make_library_thumbs();
    // The pointer is followed wherever it goes while it holds the timeline.
    let held = player.gesture.is_some();
    let follow = cx.entity();

    div()
        // The import sheet is an absolute child of the shell, so the shell has
        // to be the containing block.
        .relative()
        .size_full()
        .flex()
        .flex_col()
        .bg(t::bg())
        .text_color(t::text())
        .font_family(t::UI)
        .text_sm()
        .track_focus(&player.root_focus)
        .on_key_down(cx.listener(|this, ev: &gpui::KeyDownEvent, window, cx| {
            let held = ev.keystroke.modifiers;
            // While the export box is up the keys are its own: Esc stops it, and
            // Esc or Enter closes it once it has finished.
            if ev.keystroke.key == "escape" || ev.keystroke.key == "enter" {
                if let Some(progress) = this.export.clone() {
                    if progress.outcome().is_none() {
                        if ev.keystroke.key == "escape" {
                            progress.cancel.store(true, std::sync::atomic::Ordering::Relaxed);
                            this.notice = Some("stopping the export...".into());
                        }
                    } else {
                        this.export = None;
                    }
                    cx.notify();
                    return;
                }
            }
            if this.effect_menu {
                if ev.keystroke.key == "escape" {
                    this.effect_menu = false;
                }
                cx.notify();
                return;
            }
            if this.markers_open {
                if ev.keystroke.key == "escape" {
                    if this.marker_editing.take().is_none() {
                        this.markers_open = false;
                    }
                }
                cx.notify();
                return;
            }
            if this.versions_open {
                if ev.keystroke.key == "escape" {
                    this.versions_open = false;
                }
                cx.notify();
                return;
            }
            if this.variants_open {
                if ev.keystroke.key == "escape" {
                    this.variants_open = false;
                }
                cx.notify();
                return;
            }
            if this.add_menu {
                if ev.keystroke.key == "escape" {
                    this.add_menu = false;
                }
                cx.notify();
                return;
            }
            if this.export_menu {
                if ev.keystroke.key == "escape" {
                    this.export_menu = false;
                }
                cx.notify();
                return;
            }
            // Mid-drag, the only key that means anything is the way out.
            if this.gesture.is_some() {
                if ev.keystroke.key == "escape" {
                    this.cancel_gesture();
                    cx.notify();
                }
                return;
            }
            if this.style_open {
                match ev.keystroke.key.as_str() {
                    "enter" => this.apply_style(),
                    "escape" => this.style_open = false,
                    _ => {}
                }
                cx.notify();
                return;
            }
            // While a field is being typed in, these keys are the field's.
            let typing = this.url_open
                || [&this.text_focus, &this.size_focus, &this.color_focus]
                    .iter()
                    .any(|focus| focus.is_focused(window));
            match ev.keystroke.key.as_str() {
                "c" if held.control && !typing => this.copy_selected(),
                "v" if held.control && held.shift && !typing => this.open_style_sheet(),
                "v" if held.control && !typing => this.paste_layers(),
                "d" if held.control && !typing => this.duplicate_selected(),
                "g" if held.control && !typing => this.group_or_ungroup(),
                "h" if !held.control && !typing => this.toggle_hidden(),
                "s" if !held.control && !held.alt && !typing => this.split_selected(),
                "b" if !held.control && !held.alt && !typing => this.toggle_bookmark(),
                "i" if !held.control && !held.alt && !typing => this.set_range_in(),
                "o" if !held.control && !held.alt && !typing => this.set_range_out(),
                "m" if !held.control && !held.alt && !typing => this.toggle_mute(),
                "[" if !held.control && !held.alt && !typing => this.jump_marker(false),
                "]" if !held.control && !held.alt && !typing => this.jump_marker(true),
                "space" => {
                    this.playing = !this.playing;
                    this.last_tick = None;
                }
                "left" => {
                    this.playing = false;
                    this.step_frames(-1.0);
                }
                "right" => {
                    this.playing = false;
                    this.step_frames(1.0);
                }
                "home" => {
                    this.playing = false;
                    this.playhead_ms = 0.0;
                }
                "end" => {
                    this.playing = false;
                    this.playhead_ms = this.duration_ms();
                }
                "r" => {
                    this.playhead_ms = 0.0;
                    this.playing = true;
                }
                "down" => this.select_relative(1),
                "up" => this.select_relative(-1),
                // Timeline: slide or drop the keyframe picked on a lane. The
                // playhead moves with it, so the canvas answers immediately.
                "[" => {
                    this.nudge_mark(-1.0);
                }
                "]" => {
                    this.nudge_mark(1.0);
                }
                // A picked keyframe first; with none, the layers themselves.
                "delete" | "backspace" if !typing => {
                    if this.mark.is_some() {
                        this.drop_mark();
                    } else {
                        this.delete_selected();
                    }
                }
                "s" if ev.keystroke.modifiers.control => this.begin_save(),
                "z" if ev.keystroke.modifiers.control && ev.keystroke.modifiers.shift => {
                    this.redo()
                }
                "z" if ev.keystroke.modifiers.control => this.undo(),
                "y" if ev.keystroke.modifiers.control => this.redo(),
                "o" if ev.keystroke.modifiers.control => {
                    this.url_open = true;
                    this.url_error = None;
                }
                "escape" => {
                    this.url_open = false;
                }
                _ => {}
            }
            cx.notify();
        }))
        .child(if player.selection().len() > 1 {
            picked_bar(player, cx)
        } else {
            header(player, cx)
        })
        .child(
            div()
                .flex_1()
                .min_h_0()
                .flex()
                .child(library::panel(player, cx))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .child(library::droppable(
                            div()
                                .id("canvas-drop")
                                .flex_1()
                                .min_h_0()
                                .flex()
                                .flex_col()
                                .child(canvas(player, picture, cx)),
                            library::Target::New,
                            cx,
                        ))
                        .child(transport(player, cx)),
                )
                .child(inspector::render(player, cx)),
        )
        .child(timeline::render(player, cx))
        .child(import_sheet(player, window, cx))
        .child(import_card::render(player))
        .child(export_card(player, cx))
        .child(export_menu::render(player, cx))
        .child(add_menu::render(player, cx))
        .child(effect_menu::render(player, cx))
        .child(markers_menu::render(player, cx))
        .child(versions_menu::render(player, cx))
        .child(variants_menu::render(player, cx))
        .child(style_sheet::render(player, cx))
        .children(held.then(|| follow_pointer(follow)))
}

/// Hears the pointer anywhere in the window, over any panel, until the button
/// comes up.
fn follow_pointer(player: gpui::Entity<Player>) -> impl IntoElement {
    gpui::canvas(
        |_, _, _| (),
        move |_, _, window, _| {
            let moved = player.clone();
            window.on_mouse_event(move |ev: &gpui::MouseMoveEvent, phase, _, cx| {
                if phase != gpui::DispatchPhase::Bubble {
                    return;
                }
                moved.update(cx, |this, cx| {
                    // Released somewhere that did not tell us.
                    if ev.pressed_button == Some(gpui::MouseButton::Left) {
                        this.gesture_to(ev.position);
                    } else {
                        this.end_gesture();
                    }
                    cx.notify();
                });
            });
            let done = player.clone();
            window.on_mouse_event(move |_: &gpui::MouseUpEvent, phase, _, cx| {
                if phase == gpui::DispatchPhase::Capture {
                    done.update(cx, |this, cx| {
                        this.end_gesture();
                        cx.notify();
                    });
                }
            });
        },
    )
    .absolute()
    .size_0()
}

// ---------------------------------------------------------------- top bar

/// With several layers picked, the top bar is about them.
fn picked_bar(player: &Player, cx: &mut Context<Player>) -> gpui::Div {
    let count = player.selection().len();
    div()
        .h(px(48.0))
        .flex_shrink_0()
        .px_3()
        .flex()
        .items_center()
        .gap_3()
        .bg(t::pick())
        .text_color(t::on_pick())
        .child(
            div()
                .id("picked-close")
                .size(px(36.0))
                .flex()
                .items_center()
                .justify_center()
                .rounded_md()
                .hover(|st| st.bg(gpui::hsla(0.0, 0.0, 0.5, 0.25)))
                .child(icons::glyph("close", t::on_pick()).size(px(18.0)))
                .tooltip(icons::tip("Select only one"))
                .on_click(cx.listener(|this, _, _, cx| {
                    if let Some(id) = this.selected {
                        this.select(id);
                    }
                    cx.notify();
                })),
        )
        .child(
            div()
                .font_weight(gpui::FontWeight::BOLD)
                .child(format!("{count} layers")),
        )
        .child(div().flex_1())
        .child(
            div()
                .max_w(px(320.0))
                .truncate()
                .text_xs()
                .child(player.notice.clone().unwrap_or_default()),
        )
        .children(inspector::layer_actions(player, t::on_pick(), cx))
}

fn header(player: &Player, cx: &mut Context<Player>) -> gpui::Div {
    let name = player
        .current
        .as_ref()
        .map(|entry| entry.meta.name.clone())
        .unwrap_or_else(|| "no project".to_string());
    let meta = player
        .loaded
        .as_ref()
        .map(|l| {
            format!(
                "{}×{}   ·   {:.0} fps",
                l.scene.width, l.scene.height, l.scene.fps
            )
        })
        .unwrap_or_default();
    let fonts_missing = player
        .loaded
        .as_ref()
        .map(|l| l.missing_fonts.clone())
        .unwrap_or_default();

    let unread = player
        .loaded
        .as_ref()
        .map(|l| crate::support::unhandled(&l.scene))
        .unwrap_or_default();

    let video_blocked = player.loaded.as_ref().is_some_and(|l| {
        l.scene.media.iter().any(|m| {
            m.filename.as_deref().is_some_and(|name| {
                let name = name.to_ascii_lowercase();
                name.ends_with(".mp4") || name.ends_with(".mov") || name.ends_with(".webm") || name.ends_with(".mkv")
            })
        })
    }) && !am_media::ffmpeg_available();

    let mut left = div()
        .flex()
        .items_center()
        .gap_3()
        .min_w_0()
        .child(div().w(px(10.0)).h(px(10.0)).rounded_sm().bg(t::accent()))
        .child(
            div()
                .text_sm()
                .font_weight(gpui::FontWeight::BOLD)
                .child("Mota"),
        )
        .child(div().w(px(1.0)).h(px(16.0)).bg(t::border()))
        .child(
            icon_button("to-projects", "back", "Back to projects").on_click(cx.listener(|this, _, _, cx| {
                this.close_project();
                cx.notify();
            })),
        )
        .child(
            div()
                .text_xs()
                .text_color(t::text())
                .child(shorten(&name, 48)),
        );
    if player.error.is_some() {
        left = left.child(div().text_xs().text_color(t::danger()).child("ERROR"));
    }
    if !fonts_missing.is_empty() {
        let said = match fonts_missing.as_slice() {
            [one] => format!("missing font: {}", shorten(one, 28)),
            many => format!("{} fonts missing", many.len()),
        };
        left = left.child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(warn_mark())
                .child(div().text_xs().text_color(t::danger()).child(said)),
        );
    }

    if !unread.is_empty() {
        let said = match unread.as_slice() {
            [(one, _)] => format!(
                "effect not supported: {}",
                crate::support::short_name(one)
            ),
            many => format!("{} effects not supported", many.len()),
        };
        left = left.child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(warn_mark())
                .child(div().text_xs().text_color(t::danger()).child(said)),
        );
    }

    if video_blocked {
        left = left.child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(warn_mark())
                .child(
                    div()
                        .text_xs()
                        .text_color(t::danger())
                        .child("ffmpeg not found: video layers are blank"),
                ),
        );
    }

    div()
        .h(px(48.0))
        .flex_shrink_0()
        .px_3()
        .flex()
        .items_center()
        .justify_between()
        .bg(t::bar())
        .border_b_1()
        .border_color(t::border())
        .child(left)
        .child(
            div()
                .flex()
                .items_center()
                .gap_3()
                .child(notice_line(player))
                .child(
                    div()
                        .font_family(t::MONO)
                        .text_xs()
                        .text_color(t::muted())
                        .child(meta),
                )
                .child(
                    icon_button("import-open", "import", "Import from a link or file")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.url_open = true;
                            this.url_error = None;
                            cx.notify();
                        })),
                )
                .child(
                    icon_button("save", "save", "Save")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.begin_save();
                            cx.notify();
                        })),
                )
                .child(
                    div()
                        .id("export")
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
                        .child(icons::glyph("export", t::on_accent()))
                        .tooltip(icons::tip("Export"))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.begin_export();
                            cx.notify();
                        })),
                ),
        )
}

// ---------------------------------------------------------------- shared bits

/// A bordered button that is only a picture; hovering names it.
fn icon_button(
    id: &'static str,
    mark: &'static str,
    name: &'static str,
) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .h(px(28.0))
        .w(px(32.0))
        .flex()
        .items_center()
        .justify_center()
        .rounded_sm()
        .border_1()
        .border_color(t::border())
        .hover(|st| st.bg(t::elevated()))
        .child(icons::glyph(mark, t::text()))
        .tooltip(icons::tip(name))
}

/// A plain bordered button.
fn button(id: &'static str, label: &'static str) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .h(px(28.0))
        .px_3()
        .flex()
        .items_center()
        .rounded_sm()
        .border_1()
        .border_color(t::border())
        .text_color(t::text())
        .text_xs()
        .hover(|st| st.bg(t::elevated()))
        .child(label)
}

/// The layer's own name, or something a person can recognise when it has none:
/// a text layer's first line beats its id.
pub fn display_name(layer: &Layer) -> String {
    if !layer.label.is_empty() {
        return layer.label.clone();
    }
    if let am_core::scene::LayerKind::Text(text) = &layer.kind {
        let line = text.content.lines().next().unwrap_or("").trim();
        if !line.is_empty() {
            return line.to_string();
        }
    }
    format!("layer {}", layer.id)
}

/// Cuts the middle out of a long name, so both the start and the extension or
/// counter at the end stay readable.
pub fn shorten(name: &str, max: usize) -> String {
    let count = name.chars().count();
    if count <= max || max < 4 {
        return name.to_string();
    }
    let head = (max - 1).div_ceil(2);
    let tail = max - 1 - head;
    let mut out: String = name.chars().take(head).collect();
    out.push('…');
    out.extend(name.chars().skip(count - tail));
    out
}

/// Whether this layer asks for a font the machine cannot supply.
pub fn font_missing(missing: &[String], layer: &Layer) -> bool {
    if missing.is_empty() {
        return false;
    }
    let am_core::scene::LayerKind::Text(text) = &layer.kind else {
        return false;
    };
    // By name against the list made at load and refresh, not by searching the
    // installed fonts again on every repaint.
    text.font
        .as_deref()
        .is_some_and(|font| missing.contains(&am_text::FontSpec::parse(font).label()))
}

/// The small red "!" that marks anything missing.
pub fn warn_mark() -> gpui::Div {
    div()
        .w(px(14.0))
        .h(px(14.0))
        .flex_shrink_0()
        .flex()
        .items_center()
        .justify_center()
        .rounded_sm()
        .border_1()
        .border_color(t::danger())
        .text_size(px(10.0))
        .font_weight(gpui::FontWeight::BOLD)
        .text_color(t::danger())
        .child("!")
}

// ---------------------------------------------------------------- the layer list

/// Every layer as the lists show it: front-most first, the way Alight Motion
/// stacks them. The file holds them back to front, so siblings are walked in
/// reverse; a group still comes before the layers inside it.
pub fn flatten(layers: &[Layer]) -> Vec<(usize, &Layer)> {
    fn walk<'a>(layers: &'a [Layer], depth: usize, out: &mut Vec<(usize, &'a Layer)>) {
        for layer in layers.iter().rev() {
            out.push((depth, layer));
            walk(&layer.children, depth + 1, out);
        }
    }
    let mut out = Vec::new();
    walk(layers, 0, &mut out);
    out
}

/// Undo or redo, dimmed when there is nowhere to go.
fn history_button(
    id: &'static str,
    name: &'static str,
    live: bool,
    act: fn(&mut Player),
    cx: &mut Context<Player>,
) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .h(px(28.0))
        .w(px(32.0))
        .flex()
        .items_center()
        .justify_center()
        .rounded_sm()
        .hover(|st| st.bg(t::elevated()))
        .child(icons::glyph(id, if live { t::text() } else { t::faint() }))
        .tooltip(icons::tip(name))
        .on_click(cx.listener(move |this, _, _, cx| {
            act(this);
            cx.notify();
        }))
}

// ---------------------------------------------------------------- canvas

fn canvas(
    player: &Player,
    picture: Option<std::sync::Arc<gpui::RenderImage>>,
    cx: &mut Context<Player>,
) -> gpui::Div {
    let painted = player.stage.clone();
    // Dragging moves the selection, the wheel scales it.
    let stage = div()
        .on_children_prepainted(move |boxes: Vec<gpui::Bounds<gpui::Pixels>>, _, _| {
            *painted.borrow_mut() = boxes.first().copied();
        })
        .size_full()
        .relative()
        .overflow_hidden()
        .bg(t::stage())
        .cursor(player.cursor)
        .on_mouse_down(
            gpui::MouseButton::Left,
            cx.listener(|this, ev: &gpui::MouseDownEvent, window, cx| {
                this.root_focus.focus(window);
                this.begin_drag(ev.position, ev.modifiers.shift);
                cx.notify();
            }),
        )
        .on_mouse_move(cx.listener(|this, ev: &gpui::MouseMoveEvent, _, cx| {
            let cursor = this.cursor_at(ev.position);
            if cursor != this.cursor {
                this.cursor = cursor;
                cx.notify();
            }
            if this.drag.is_none() {
                return;
            }
            // Released somewhere that did not tell us.
            if ev.pressed_button != Some(gpui::MouseButton::Left) {
                this.end_drag();
            } else {
                this.drag_to(ev.position);
            }
            cx.notify();
        }))
        .on_mouse_up(
            gpui::MouseButton::Left,
            cx.listener(|this, _, _, cx| {
                this.end_drag();
                cx.notify();
            }),
        )
        .on_mouse_up_out(
            gpui::MouseButton::Left,
            cx.listener(|this, _, _, cx| {
                this.end_drag();
                cx.notify();
            }),
        )
        .on_scroll_wheel(cx.listener(|this, ev: &gpui::ScrollWheelEvent, _, cx| {
            let up = f32::from(ev.delta.pixel_delta(px(20.0)).y);
            if up != 0.0 {
                this.scale_selected(if up > 0.0 { 1.05 } else { 1.0 / 1.05 });
                cx.notify();
            }
        }));
    // Inset absolutely: that gives the picture a definite box to fit inside.
    // In normal flow its own 720 px pushed the box open and got cut off.
    let frame = div()
        .absolute()
        .top(px(20.0))
        .bottom(px(20.0))
        .left(px(20.0))
        .right(px(20.0))
        .flex()
        .items_center()
        .justify_center();
    let stage = stage.child(match picture {
        Some(picture) => frame.child(img(picture).object_fit(ObjectFit::Contain).size_full()),
        None => frame.child(div().text_xs().text_color(t::muted()).child(
            player.error.clone().unwrap_or_else(|| {
                "Drawing the preview…".to_string()
            }),
        )),
    });
    // The selection's box, with the handles that scale and turn it.
    // Lines the move has lined up with, as long as the canvas.
    let guides: Vec<[[f32; 2]; 2]> = match (player.preview_map(), player.loaded.as_ref()) {
        (Some((origin, s)), Some(loaded)) => player
            .guides
            .iter()
            .map(|g| {
                let (w, h) = (loaded.scene.width, loaded.scene.height);
                if g.vertical {
                    let x = origin[0] + g.at * s;
                    [[x, origin[1]], [x, origin[1] + h * s]]
                } else {
                    let y = origin[1] + g.at * s;
                    [[origin[0], y], [origin[0] + w * s, y]]
                }
            })
            .collect(),
        _ => Vec::new(),
    };
    let handles = player.handles();
    if handles.is_none() && guides.is_empty() {
        stage
    } else {
        stage.child(selection_box(handles, guides))
    }
}

/// Draws the box in window pixels; it takes no clicks, the stage does.
fn selection_box(
    handles: Option<crate::arrange::Handles>,
    guides: Vec<[[f32; 2]; 2]>,
) -> gpui::Canvas<()> {
    gpui::canvas(
        |_, _, _| (),
        move |_, _, window, _| {
            let at = |p: [f32; 2]| gpui::point(px(p[0]), px(p[1]));
            let line = |window: &mut gpui::Window, from: [f32; 2], to: [f32; 2], width: f32, color: gpui::Hsla| {
                let mut path = gpui::PathBuilder::stroke(px(width));
                path.move_to(at(from));
                path.line_to(at(to));
                if let Ok(path) = path.build() {
                    window.paint_path(path, color);
                }
            };
            let accent: gpui::Hsla = gpui::rgb(0x3B82F6).into();
            let white: gpui::Hsla = gpui::rgb(0xFFFFFF).into();
            let red: gpui::Hsla = gpui::rgb(0xFF3B30).into();
            for [from, to] in &guides {
                line(window, *from, *to, 1.0, red);
            }
            let Some(handles) = &handles else { return };
            let c = handles.corners;
            for i in 0..4 {
                line(window, c[i], c[(i + 1) % 4], 1.0, accent);
            }
            line(window, handles.stem, handles.turn, 1.0, accent);
            let dot = |window: &mut gpui::Window, p: [f32; 2], r: f32| {
                let bounds = gpui::Bounds::new(
                    gpui::point(px(p[0] - r), px(p[1] - r)),
                    gpui::size(px(r * 2.0), px(r * 2.0)),
                );
                window.paint_quad(gpui::quad(
                    bounds,
                    px(r),
                    white,
                    px(1.0),
                    accent,
                    gpui::BorderStyle::default(),
                ));
            };
            for corner in c {
                dot(window, corner, 4.0);
            }
            dot(window, handles.turn, 4.5);
        },
    )
    .absolute()
    .size_full()
}

/// One square transport button.
fn transport_button(
    id: &'static str,
    mark: &'static str,
    name: &'static str,
) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .h(px(28.0))
        .w(px(32.0))
        .flex()
        .items_center()
        .justify_center()
        .rounded_sm()
        .hover(|st| st.bg(t::elevated()))
        .child(icons::glyph(mark, t::text()))
        .tooltip(icons::tip(name))
}

fn transport(player: &Player, cx: &mut Context<Player>) -> gpui::Div {
    let fps = player.loaded.as_ref().map(|l| l.scene.fps).unwrap_or(30.0);
    let total = player.duration_ms();
    let frame = (player.playhead_ms / 1000.0 * fps as f64).floor() as i64;
    let frames = (total / 1000.0 * fps as f64).floor() as i64;
    let side = || div().w(px(230.0)).flex().items_center().gap_2().font_family(t::MONO);
    let undo = history_button(
        "undo",
        "Undo  (Ctrl+Z)",
        player.history.as_ref().is_some_and(|h| h.can_undo()),
        Player::undo,
        cx,
    );
    let redo = history_button(
        "redo",
        "Redo",
        player.history.as_ref().is_some_and(|h| h.can_redo()),
        Player::redo,
        cx,
    );
    div()
        .h(px(44.0))
        .flex_shrink_0()
        .px_3()
        .flex()
        .items_center()
        .justify_between()
        .bg(t::panel())
        .border_t_1()
        .border_color(t::border())
        .child(
            side()
                .child(undo)
                .child(redo)
                .child(
                    transport_button("markers", "flag", "Markers  (B adds one)").on_click(
                        cx.listener(|this, _, _, cx| {
                            this.markers_open = true;
                            cx.notify();
                        }),
                    ),
                )
                .child(
                    transport_button("versions", "history", "Versions of this project").on_click(
                        cx.listener(|this, _, _, cx| {
                            this.open_versions();
                            cx.notify();
                        }),
                    ),
                ),
        )
        .child(
            div()
                .flex()
                .items_center()
                .gap_1()
                .child(transport_button("to-start", "start", "Go to start").on_click(cx.listener(
                    |this, _, _, cx| {
                        this.playing = false;
                        this.playhead_ms = 0.0;
                        cx.notify();
                    },
                )))
                .child(transport_button("back", "previous", "Back one frame").on_click(cx.listener(
                    |this, _, _, cx| {
                        this.playing = false;
                        this.step_frames(-1.0);
                        cx.notify();
                    },
                )))
                .child(
                    transport_button(
                        "play",
                        if player.playing { "pause" } else { "play" },
                        "Play or pause  (Space)",
                    )
                        .w(px(40.0))
                        .border_1()
                        .border_color(t::border())
                        .bg(t::elevated())
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.playing = !this.playing;
                            this.last_tick = None;
                            cx.notify();
                        })),
                )
                .child(transport_button("forward", "next", "Forward one frame").on_click(cx.listener(
                    |this, _, _, cx| {
                        this.playing = false;
                        this.step_frames(1.0);
                        cx.notify();
                    },
                )))
                .child(transport_button("to-end", "end", "Go to end").on_click(cx.listener(
                    |this, _, _, cx| {
                        this.playing = false;
                        this.playhead_ms = this.duration_ms();
                        cx.notify();
                    },
                ))),
        )
        .child(
            side()
                .justify_end()
                .text_xs()
                .text_color(t::faint())
                .child(
                    div()
                        .id("preview-quality")
                        .h(px(22.0))
                        .px_2()
                        .flex()
                        .items_center()
                        .rounded_sm()
                        .border_1()
                        .border_color(t::border())
                        .text_color(t::muted())
                        .cursor_pointer()
                        .hover(|st| st.bg(t::elevated()).text_color(t::text()))
                        .tooltip(icons::tip(
                            "Preview quality: Light keeps up on a slow machine. Export is not affected.",
                        ))
                        .child(player.preview.quality().label())
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.cycle_preview_quality();
                            cx.notify();
                        })),
                )
                .child(format!("frame {frame} / {frames}")),
        )
}

pub fn timecode(ms: f64, fps: f32) -> String {
    let fps = fps.max(1.0) as f64;
    let total = (ms.max(0.0) / 1000.0 * fps).floor();
    let frames = (total % fps) as i64;
    let secs = (total / fps) as i64;
    format!("{:02}:{:02}:{:02}", secs / 60, secs % 60, frames)
}

/// One line of feedback, in the top bar where it cannot cover the canvas.
fn notice_line(player: &Player) -> gpui::Div {
    div()
        .max_w(px(320.0))
        .truncate()
        .text_xs()
        .text_color(t::muted())
        .child(player.notice.clone().unwrap_or_default())
}

/// The export, front and centre: a dim backdrop, one box with the percentage,
/// a bar, the frame count and the time left, and a way out. The editor behind
/// it is not usable meanwhile, which is the point: nothing in it can change
/// what is being drawn.
fn export_card(player: &Player, cx: &mut Context<Player>) -> gpui::Stateful<gpui::Div> {
    use std::sync::atomic::Ordering;
    let Some(progress) = player.export.clone() else {
        return div().id("export-card-none");
    };
    let done = progress.done.load(Ordering::Relaxed);
    let total = progress.total.load(Ordering::Relaxed);
    let outcome = progress.outcome();
    let fraction = if total == 0 {
        0.0
    } else {
        (done as f32 / total as f32).clamp(0.0, 1.0)
    };
    let percent = (fraction * 100.0).round() as u32;
    let saved = matches!(outcome, Some(crate::export::Outcome::Saved(_)));
    let failed = matches!(outcome, Some(crate::export::Outcome::Failed(_)));
    let (title, big, detail, fill) = match &outcome {
        Some(crate::export::Outcome::Saved(name)) => (
            "Video saved".to_string(),
            "100%".to_string(),
            name.clone(),
            t::pick(),
        ),
        Some(crate::export::Outcome::Failed(why)) => (
            "Export failed".to_string(),
            "!".to_string(),
            why.clone(),
            t::danger(),
        ),
        _ if total == 0 => (
            "Exporting".to_string(),
            "0%".to_string(),
            "choose where to save, then it starts".to_string(),
            t::accent_fill(),
        ),
        _ => {
            let left = progress
                .seconds_left()
                .map(|s| format!("  ·  about {} left", crate::export::short_clock(s)))
                .unwrap_or_default();
            (
                "Exporting".to_string(),
                format!("{percent}%"),
                format!("frame {done} of {total}{left}"),
                t::accent_fill(),
            )
        }
    };
    let finished = outcome.is_some();

    // One button: it stops a running export and closes a finished one. It acts
    // on the press, like the rest of the card.
    let button = {
        let progress = progress.clone();
        div()
            .id("export-stop")
            .h(px(36.0))
            .px_5()
            .flex()
            .items_center()
            .justify_center()
            .rounded_md()
            .text_sm()
            .font_weight(gpui::FontWeight::SEMIBOLD)
            .when(finished, |d| {
                d.bg(t::accent_fill())
                    .text_color(t::on_accent())
                    .hover(|st| st.bg(t::accent()))
            })
            .when(!finished, |d| {
                d.border_1()
                    .border_color(t::border())
                    .text_color(t::text())
                    .hover(|st| st.bg(t::border()))
            })
            .tooltip(icons::tip(if finished { "Done" } else { "Cancel the export" }))
            .child(icons::glyph(
                if finished { "check" } else { "close" },
                if finished { t::on_accent() } else { t::text() },
            ))
            .on_mouse_down(
                gpui::MouseButton::Left,
                cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    if progress.outcome().is_some() {
                        this.export = None;
                    } else {
                        progress.cancel.store(true, Ordering::Relaxed);
                        this.notice = Some("stopping the export...".into());
                    }
                    cx.notify();
                }),
            )
    };

    let parts = progress.parts.lock().map(|p| *p).unwrap_or_default();
    let spent = crate::prof::describe(&parts);
    let encoder = progress.encoder();

    div()
        .id("export-card")
        .absolute()
        .top(px(0.0))
        .left(px(0.0))
        .w_full()
        .h_full()
        .occlude()
        .flex()
        .items_center()
        .justify_center()
        .bg(gpui::Hsla::from(gpui::rgba(0x000000B8)))
        .on_mouse_down(
            gpui::MouseButton::Left,
            cx.listener(|_, _, _, cx| cx.stop_propagation()),
        )
        .child(
            div()
                .id("export-box")
                .w(px(440.0))
                .p_6()
                .flex()
                .flex_col()
                .items_center()
                .gap_4()
                .rounded_lg()
                .bg(t::elevated())
                .border_1()
                .border_color(t::border())
                .shadow_lg()
                .children(player.variant_run.as_ref().map(|run| {
                    div()
                        .max_w_full()
                        .text_xs()
                        .font_family(t::MONO)
                        .text_color(t::accent())
                        .truncate()
                        .child(format!(
                            "VIDEO {} OF {}  ·  {}",
                            run.next + 1,
                            run.total(),
                            run.current
                        ))
                }))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(icons::glyph(if saved { "check" } else { "export" }, fill))
                        .child(
                            div()
                                .text_sm()
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .text_color(t::muted())
                                .child(title),
                        ),
                )
                .child(
                    div()
                        .text_size(px(48.0))
                        .font_weight(gpui::FontWeight::BOLD)
                        .text_color(if failed { t::danger() } else { t::text() })
                        .child(big),
                )
                .child(
                    div()
                        .h(px(8.0))
                        .w_full()
                        .rounded_full()
                        .bg(t::hairline())
                        .overflow_hidden()
                        .child(
                            div()
                                .h_full()
                                .w(gpui::relative(if saved { 1.0 } else { fraction }))
                                .rounded_full()
                                .bg(fill),
                        ),
                )
                .child(
                    div()
                        .max_w_full()
                        .text_sm()
                        .font_family(t::MONO)
                        .text_color(t::muted())
                        .truncate()
                        .child(detail),
                )
                .children((!spent.is_empty() && !finished).then(|| {
                    div()
                        .max_w_full()
                        .text_center()
                        .text_xs()
                        .font_family(t::MONO)
                        .text_color(t::faint())
                        .child(format!("time goes to: {spent}"))
                }))
                .children((!encoder.is_empty() && !failed).then(|| {
                    div()
                        .text_xs()
                        .font_family(t::MONO)
                        .text_color(t::faint())
                        .child(format!("encoding on {encoder}"))
                }))
                .child(button)
                .children((!finished).then(|| {
                    div()
                        .text_xs()
                        .text_color(t::faint())
                        .child("Esc also stops it")
                })),
        )
}

/// The import-from-link sheet: a backdrop, one field, one instruction.
fn import_sheet(
    player: &Player,
    _window: &mut Window,
    cx: &mut Context<Player>,
) -> gpui::Stateful<gpui::Div> {
    if !player.url_open {
        return div().id("import-closed");
    }
    let error = player.url_error.clone();

    div()
        .id("import-sheet")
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
                this.url_open = false;
                cx.notify();
            }),
        )
        .child(
            div()
                .w(px(520.0))
                .flex()
                .flex_col()
                .gap_3()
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
                        .child("IMPORT FROM A LINK"),
                )
                .child(
                    div()
                        .id("url-field")
                        .h(px(34.0))
                        .px_2()
                        .flex()
                        .items_center()
                        .bg(t::bg())
                        .border_1()
                        .border_color(t::border())
                        .font_family(t::MONO)
                        .text_xs()
                        .track_focus(&player.url_focus)
                        .on_mouse_down(
                            gpui::MouseButton::Left,
                            cx.listener(|this, _, window, cx| {
                                this.url_focus.focus(window);
                                cx.notify();
                            }),
                        )
                        .on_key_down(cx.listener(|this, ev: &gpui::KeyDownEvent, _, cx| {
                            let ks = &ev.keystroke;
                            match ks.key.as_str() {
                                "enter" => {
                                    this.begin_url_import();
                                    cx.notify();
                                }
                                "backspace" => {
                                    this.url_text.pop();
                                    cx.notify();
                                }
                                "escape" => {
                                    this.url_open = false;
                                    cx.notify();
                                }
                                "v" if ks.modifiers.control => {
                                    if let Some(text) =
                                        cx.read_from_clipboard().and_then(|i| i.text())
                                    {
                                        this.url_text.push_str(text.trim());
                                        cx.notify();
                                    }
                                }
                                _ => {
                                    if ks.modifiers.control || ks.modifiers.alt {
                                        return;
                                    }
                                    let ch = match ks.key_char.as_deref() {
                                        Some(c) if !c.is_empty() => Some(c.to_string()),
                                        _ if ks.key == "space" => Some(" ".to_string()),
                                        _ if ks.key.len() == 1 => Some(ks.key.clone()),
                                        _ => None,
                                    };
                                    if let Some(ch) = ch {
                                        if !ch.chars().any(char::is_control) {
                                            this.url_text.push_str(&ch);
                                            cx.notify();
                                        }
                                    }
                                }
                            }
                        }))
                        .child(if player.url_text.is_empty() {
                            div()
                                .text_color(t::faint())
                                .child("https://example.com/preset.alight")
                        } else {
                            div().text_color(t::text()).child(player.url_text.clone())
                        }),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(t::faint())
                        .child("a .alight project or a preset .xml - Enter to fetch, Esc to close"),
                )
                .child(
                    div()
                        .id("open-file")
                        .h(px(28.0))
                        .px_3()
                        .flex()
                        .items_center()
                        .justify_center()
                        .border_1()
                        .border_color(t::border())
                        .text_xs()
                        .text_color(t::muted())
                        .child("OPEN A FILE INSTEAD")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.begin_open_file();
                            cx.notify();
                        })),
                )
                .child(if let Some(error) = error {
                    div().text_xs().text_color(t::danger()).child(error)
                } else {
                    div()
                }),
        )
}

#[cfg(test)]
mod tests {
    use super::shorten;

    #[test]
    fn shorten_keeps_both_ends() {
        assert_eq!(shorten("abc", 10), "abc");
        assert_eq!(shorten("Screenshot_20260202.png", 11), "Scree\u{2026}2.png");
        assert_eq!(shorten("ab\u{e9}\u{e9}\u{e9}\u{e9}cd", 5), "ab\u{2026}cd");
    }
}
