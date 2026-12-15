//! The editor's window: layers, canvas, inspector, timeline.
//!
//! Four panels, one split each; the shell owns the layout and every panel is a
//! free function so it stays readable. All of them read the same `Player`, and
//! the only state they write is the playhead and the selection.

pub mod icons;
mod library;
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
    if player.drag.is_none() {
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
    if player.media_tab {
        player.make_thumbnails();
        player.make_library_thumbs();
    }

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
                "h" if !held.control && !typing => this.toggle_hidden(),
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
        .child(header(player, cx))
        .child(
            div()
                .flex_1()
                .min_h_0()
                .flex()
                .child(left_panel(player, cx))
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
                .child(inspector(player, cx)),
        )
        .child(timeline::render(player, cx))
        .child(import_sheet(player, window, cx))
        .child(style_sheet::render(player, cx))
}

// ---------------------------------------------------------------- top bar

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
                name.ends_with(".mp4") || name.ends_with(".mov") || name.ends_with(".webm")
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
        .h(px(44.0))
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
                .child(history_button(
                    "undo",
                    "Undo  (Ctrl+Z)",
                    player.history.as_ref().is_some_and(|h| h.can_undo()),
                    Player::undo,
                    cx,
                ))
                .child(history_button(
                    "redo",
                    "Redo",
                    player.history.as_ref().is_some_and(|h| h.can_redo()),
                    Player::redo,
                    cx,
                ))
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
                        .tooltip(icons::tip("Export video"))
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

/// Letter and colour for a layer's kind. A shape filled with media is shown as
/// media, which is what it is to the person looking at it.
pub fn kind_badge(layer: &Layer) -> (&'static str, gpui::Hsla) {
    use am_core::scene::{Fill, LayerKind};
    if matches!(layer.fill, Fill::Media { .. }) {
        return ("M", t::badge_image());
    }
    let tone = match layer.kind {
        LayerKind::Text(_) => t::badge_text(),
        LayerKind::Group | LayerKind::Nested(_) => t::badge_group(),
        _ => t::badge_shape(),
    };
    (kind_mark(layer), tone)
}

fn badge(layer: &Layer) -> gpui::Div {
    let (mark, tone) = kind_badge(layer);
    let mut wash = tone;
    wash.a = 0.16;
    div()
        .w(px(18.0))
        .h(px(18.0))
        .flex_shrink_0()
        .flex()
        .items_center()
        .justify_center()
        .rounded_sm()
        .bg(wash)
        .text_size(px(10.0))
        .font_weight(gpui::FontWeight::BOLD)
        .text_color(tone)
        .child(mark)
}

// ---------------------------------------------------------------- left rail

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

fn layers_panel(player: &Player, cx: &mut Context<Player>) -> gpui::Div {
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
    let count = rows.len();

    let mut list = div().id("layers").flex_1().min_h_0().overflow_y_scroll();
    for (depth, layer) in rows {
        let selected = player.is_selected(layer.id);
        let id = layer.id;
        let room = 27usize.saturating_sub(depth * 2).max(8);
        let mut row = div()
            .id(gpui::SharedString::from(format!("layer-{id}")))
            .h(px(30.0))
            .relative()
            .flex()
            .items_center()
            .gap_2()
            .pr_2()
            .pl(px(10.0 + depth as f32 * 14.0))
            .bg(if selected {
                t::row_selected()
            } else {
                t::panel()
            })
            .hover(|st| st.bg(t::elevated()))
            .on_click(cx.listener(move |this, ev: &gpui::ClickEvent, window, cx| {
                this.root_focus.focus(window);
                this.click_layer(id, ev.modifiers().shift);
                cx.notify();
            }))
            .child(badge(layer))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_xs()
                    .text_color(if layer.hidden {
                        t::faint()
                    } else if selected {
                        t::text()
                    } else {
                        t::muted()
                    })
                    .child(shorten(&display_name(layer), room)),
            );
        if selected {
            row = row.child(
                div()
                    .absolute()
                    .left(px(0.0))
                    .top(px(0.0))
                    .bottom(px(0.0))
                    .w(px(2.0))
                    .bg(t::accent()),
            );
        }
        if layer.hidden {
            row = row.child(div().text_size(px(10.0)).text_color(t::faint()).child("hidden"));
        }
        if font_missing(missing, layer)
            || layer.effects.iter().any(|e| !crate::support::handled(&e.id))
        {
            row = row.child(warn_mark());
        }
        list = list.child(library::droppable(row, library::Target::Layer(id), cx));
    }

    div().flex_1().min_h_0().flex().flex_col().child(list)
}

/// The layer list, or the things a preset lets you swap.
fn left_panel(player: &Player, cx: &mut Context<Player>) -> gpui::Div {
    let (layers, slots) = player.loaded.as_ref().map_or((0, 0), |l| {
        (
            flatten(&l.scene.layers).len(),
            crate::slots::media_slots(&l.scene, &l.media).len()
                + crate::slots::text_slots(&l.scene).len(),
        )
    });
    let mut tabs = div()
        .h(px(34.0))
        .flex_shrink_0()
        .flex()
        .border_b_1()
        .border_color(t::border())
        .text_xs();
    for (name, mark, said, count, media) in [
        ("tab-layers", "layers", "Layers", layers, false),
        ("tab-media", "media", "Media and text to swap", slots, true),
    ] {
        let on = player.media_tab == media;
        let mut tab = div()
            .id(name)
            .flex_1()
            .h_full()
            .flex()
            .items_center()
            .justify_center()
            .gap_2()
            .font_weight(gpui::FontWeight::SEMIBOLD)
            .text_color(if on { t::text() } else { t::faint() })
            .hover(|st| st.bg(t::elevated()))
            .child(icons::glyph(mark, if on { t::text() } else { t::faint() }))
            .child(div().text_color(t::faint()).child(format!("{count}")))
            .tooltip(icons::tip(said))
            .on_click(cx.listener(move |this, _, _, cx| {
                this.media_tab = media;
                cx.notify();
            }));
        if on {
            tab = tab.border_b_2().border_color(t::accent());
        }
        tabs = tabs.child(tab);
    }
    let body = if player.media_tab {
        media_panel(player, cx)
    } else {
        layers_panel(player, cx)
    };
    div()
        .w(px(244.0))
        .flex_shrink_0()
        .flex()
        .flex_col()
        .bg(t::panel())
        .border_r_1()
        .border_color(t::border())
        .child(tabs)
        .child(body)
}

fn media_panel(player: &Player, cx: &mut Context<Player>) -> gpui::Div {
    use crate::slots::SlotKind;
    let mut list = div()
        .id("media-list")
        .flex_1()
        .min_h_0()
        .overflow_y_scroll();
    let Some(loaded) = &player.loaded else {
        return div().flex_1().min_h_0().flex().flex_col().child(list);
    };

    list = list.child(library::section(player, cx));
    let media = crate::slots::media_slots(&loaded.scene, &loaded.media);
    list = list.child(section(&format!("IN THIS PROJECT  {}", media.len())));
    for (i, slot) in media.into_iter().enumerate() {
        let what = match slot.kind {
            SlotKind::Photo => "Photo",
            SlotKind::Video => "Video",
            SlotKind::Audio => "Sound",
        };
        let detail = if !slot.filled {
            format!("{what} · empty")
        } else if slot.uses > 1 {
            format!("{what} · {} layers", slot.uses)
        } else {
            what.to_string()
        };
        let mut picture = div()
            .w(px(44.0))
            .h(px(44.0))
            .flex_shrink_0()
            .flex()
            .items_center()
            .justify_center()
            .rounded_sm()
            .bg(t::elevated())
            .text_xs()
            .text_color(t::faint());
        picture = match player.thumbs.get(&slot.uri) {
            Some(thumb) => picture.child(gpui::img(thumb.clone()).size_full()),
            None => picture.child(match slot.kind {
                SlotKind::Audio => "♪",
                _ => "?",
            }),
        };
        let (layer, at, uri, kind) = (slot.layer, slot.at_ms, slot.uri.clone(), slot.kind);
        let drop_on = library::Target::Slot(uri.clone());
        let row = div()
                .id(("slot", i))
                .h(px(56.0))
                .px_2()
                .flex()
                .items_center()
                .gap_2()
                .hover(|st| st.bg(t::elevated()))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.show_slot(layer, at);
                    cx.notify();
                }))
                .child(picture)
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_xs()
                        .child(div().child(shorten(&slot.name, 18)))
                        .child(
                            div()
                                .text_color(if slot.filled {
                                    t::faint()
                                } else {
                                    t::danger()
                                })
                                .child(detail),
                        ),
                )
                .child(
                    div()
                        .id(("replace", i))
                        .h(px(24.0))
                        .px_2()
                        .flex()
                        .items_center()
                        .rounded_sm()
                        .border_1()
                        .border_color(t::accent())
                        .hover(|st| st.bg(t::row_selected()))
                        .child(icons::glyph(
                            if slot.filled { "swap" } else { "plus" },
                            t::accent(),
                        ))
                        .tooltip(icons::tip(if slot.filled { "Replace" } else { "Add" }))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.begin_replace(uri.clone(), kind);
                            cx.notify();
                        })),
                );
        list = list.child(library::droppable(row, drop_on, cx));
    }

    let texts = crate::slots::text_slots(&loaded.scene);
    list = list.child(section(&format!("TEXT  {}", texts.len())));
    for (i, slot) in texts.into_iter().enumerate() {
        let (layer, at) = (slot.layer, slot.at_ms);
        let selected = player.is_selected(layer);
        list = list.child(
            div()
                .id(("text-slot", i))
                .h(px(30.0))
                .px_3()
                .flex()
                .items_center()
                .overflow_hidden()
                .whitespace_nowrap()
                .text_xs()
                .bg(if selected {
                    t::row_selected()
                } else {
                    t::panel()
                })
                .hover(|st| st.bg(t::elevated()))
                .child(shorten(&slot.text, 30))
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.show_slot(Some(layer), at);
                    window.focus(&this.text_focus);
                    cx.notify();
                })),
        );
    }
    div().flex_1().min_h_0().flex().flex_col().child(list)
}

fn kind_mark(layer: &Layer) -> &'static str {
    use am_core::scene::LayerKind;
    match layer.kind {
        LayerKind::Text(_) => "T",
        LayerKind::Brush(_) => "B",
        LayerKind::Group => "G",
        LayerKind::Nested(_) => "N",
        LayerKind::Solid => "F",
        LayerKind::Null => "\u{d8}",
        LayerKind::Shape => "S",
    }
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
        .on_mouse_down(
            gpui::MouseButton::Left,
            cx.listener(|this, ev: &gpui::MouseDownEvent, window, cx| {
                this.root_focus.focus(window);
                this.begin_drag(ev.position);
                cx.notify();
            }),
        )
        .on_mouse_move(cx.listener(|this, ev: &gpui::MouseMoveEvent, _, cx| {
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
    stage.child(match picture {
        Some(picture) => frame.child(img(picture).object_fit(ObjectFit::Contain).size_full()),
        None => frame.child(div().text_xs().text_color(t::muted()).child(
            player.error.clone().unwrap_or_else(|| {
                "Drawing the preview…".to_string()
            }),
        )),
    })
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
    let side = || div().w(px(190.0)).flex().items_center().gap_2().font_family(t::MONO);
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
                .child(
                    div()
                        .text_sm()
                        .font_weight(gpui::FontWeight::BOLD)
                        .text_color(t::accent())
                        .child(timecode(player.playhead_ms, fps)),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(t::faint())
                        .child(format!("/ {}", timecode(total, fps))),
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

// ---------------------------------------------------------------- inspector

fn inspector(player: &Player, cx: &mut Context<Player>) -> gpui::Div {
    let mut body = div().id("inspector").flex_1().min_h_0().overflow_y_scroll();
    let Some(loaded) = &player.loaded else {
        return panel_shell(body);
    };
    let layer = player
        .selected
        .and_then(|id| loaded.scene.all_layers().into_iter().find(|l| l.id == id));
    let Some(layer) = layer else {
        body = body.child(
            div()
                .p_3()
                .text_xs()
                .text_color(t::faint())
                .child("select a layer"),
        );
        return panel_shell(body);
    };

    let t_layer = layer.local_time(player.playhead_ms).unwrap_or(0.0);
    let xf = layer.transform.sample(t_layer);

    body = body
        .child(
            div()
                .h(px(44.0))
                .px_3()
                .flex()
                .items_center()
                .gap_2()
                .border_b_1()
                .border_color(t::border())
                .child(badge(layer))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_sm()
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .child(if player.also.is_empty() {
                            shorten(&display_name(layer), 28)
                        } else {
                            format!("{} layers selected", player.selection().len())
                        }),
                ),
        )
        .child(layer_block(player, cx))
        .child(section("TRANSFORM"))
        .child(pair_row(
            "Position",
            ("X", format!("{:.1}", xf.location[0])),
            ("Y", format!("{:.1}", xf.location[1])),
        ))
        .child(depth_row(xf.z, cx))
        .child(pair_row(
            "Scale",
            ("X", format!("{:.1}%", xf.scale[0] * 100.0)),
            ("Y", format!("{:.1}%", xf.scale[1] * 100.0)),
        ))
        .child(prop_row(
            "Rotation",
            &format!("{:.1}°", xf.rotation),
        ))
        .child(pair_row(
            "Anchor",
            ("X", format!("{:.1}", xf.anchor[0])),
            ("Y", format!("{:.1}", xf.anchor[1])),
        ))
        .child(prop_row("Opacity", &format!("{:.0}%", xf.opacity * 100.0)))
        .child(text_section(player, layer, cx))
        .child(
            if matches!(layer.fill, am_core::scene::Fill::Media { .. }) {
                let id = layer.id;
                div()
                    .id("relink")
                    .mx_3()
                    .mt_2()
                    .h(px(26.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .border_1()
                    .border_color(t::accent())
                    .text_xs()
                    .text_color(t::accent())
                    .child(icons::glyph("swap", t::accent()))
                    .tooltip(icons::tip("Replace media"))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.begin_relink(id);
                        cx.notify();
                    }))
            } else {
                div().id("relink-none")
            },
        )
        .child(style_block(player, cx))
        .child(fonts_block(player, cx))
        .child(section("BLEND & TRIM"))
        .child(prop_row("Blend", &format!("{:?}", layer.blend)))
        .child(prop_row(
            "In",
            &format!("{:.2}s", layer.start_time as f64 / 1000.0),
        ))
        .child(prop_row(
            "Out",
            &format!("{:.2}s", layer.end_time as f64 / 1000.0),
        ));

    body = body.child(section(&format!("EFFECTS  {}", layer.effects.len())));
    if layer.effects.is_empty() {
        body = body.child(
            div()
                .px_3()
                .pb_2()
                .text_xs()
                .text_color(t::faint())
                .child("none on this layer"),
        );
    }
    for effect in layer.effects.iter().take(24) {
        body = body.child(effect_row(effect, t_layer));
    }

    panel_shell(body)
}

fn panel_shell(body: gpui::Stateful<gpui::Div>) -> gpui::Div {
    div()
        .w(px(288.0))
        .flex_shrink_0()
        .flex()
        .flex_col()
        .bg(t::panel())
        .border_l_1()
        .border_color(t::border())
        .child(body)
}

fn section(title: &str) -> gpui::Div {
    div()
        .px_3()
        .pt_4()
        .pb_2()
        .mt_1()
        .border_t_1()
        .border_color(t::hairline())
        .text_size(px(10.0))
        .font_weight(gpui::FontWeight::SEMIBOLD)
        .text_color(t::faint())
        .child(title.to_string())
}

/// A value in its own quiet box, so columns line up down the panel.
fn value_box(axis: &str, value: String) -> gpui::Div {
    div()
        .flex_1()
        .min_w_0()
        .h(px(24.0))
        .px_2()
        .flex()
        .items_center()
        .justify_between()
        .rounded_sm()
        .bg(t::field_colour())
        .text_xs()
        .font_family(t::MONO)
        .child(div().text_color(t::faint()).child(axis.to_string()))
        .child(div().text_color(t::text()).child(value))
}

fn labelled(label: &str) -> gpui::Div {
    div()
        .h(px(30.0))
        .px_3()
        .flex()
        .items_center()
        .gap_2()
        .child(
            div()
                .w(px(64.0))
                .flex_shrink_0()
                .text_xs()
                .text_color(t::muted())
                .child(label.to_string()),
        )
}

fn prop_row(label: &str, value: &str) -> gpui::Div {
    labelled(label).child(value_box("", value.to_string()))
}

fn pair_row(label: &str, a: (&str, String), b: (&str, String)) -> gpui::Div {
    labelled(label)
        .child(value_box(a.0, a.1))
        .child(value_box(b.0, b.1))
}

/// Position Z, with the two buttons that change it: up is further away.
fn depth_row(z: f32, cx: &mut Context<Player>) -> gpui::Div {
    let button = |id: &'static str, mark: &'static str, name: &'static str| {
        div()
            .id(id)
            .w(px(24.0))
            .h(px(24.0))
            .flex_shrink_0()
            .flex()
            .items_center()
            .justify_center()
            .rounded_sm()
            .bg(t::field_colour())
            .hover(|st| st.bg(t::elevated()))
            .child(icons::glyph(mark, t::text()))
            .tooltip(icons::tip(name))
    };
    labelled("Depth")
        .child(value_box("Z", format!("{z:.1}")))
        .child(button("depth-less", "minus", "Bring nearer").on_click(cx.listener(
            |this, _, _, cx| {
                this.push_selected(-DEPTH_STEP);
                cx.notify();
            },
        )))
        .child(button("depth-more", "plus", "Push further back").on_click(cx.listener(
            |this, _, _, cx| {
                this.push_selected(DEPTH_STEP);
                cx.notify();
            },
        )))
}

/// How far one press of a depth button moves a layer, in project pixels.
const DEPTH_STEP: f32 = 100.0;

fn effect_row(effect: &am_core::scene::Effect, t_layer: f32) -> gpui::Div {
    let name = crate::support::short_name(&effect.id);
    let handled = crate::support::handled(&effect.id);
    let mut params = Vec::new();
    for (key, value) in effect.properties.iter().take(3) {
        use am_core::scene::PropValue;
        let text = match value {
            PropValue::Float(_) | PropValue::Int(_) => {
                format!("{} {:.1}", key, value.as_float_at(t_layer))
            }
            PropValue::Bool(on) => format!("{} {}", key, if *on { "on" } else { "off" }),
            PropValue::Text(s) => format!("{} {}", key, s),
            _ => key.clone(),
        };
        params.push(text);
    }
    div()
        .px_3()
        .py_1()
        .border_b_1()
        .border_color(t::hairline())
        .flex()
        .flex_col()
        .gap_1()
        .child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(if handled {
                    div().w(px(8.0)).h(px(8.0)).bg(t::accent())
                } else {
                    warn_mark()
                })
                .child(div().text_xs().text_color(t::text()).child(name))
                .children((!handled).then(|| {
                    div()
                        .text_xs()
                        .text_color(t::danger())
                        .child("not supported")
                })),
        )
        .child(
            div()
                .pl_4()
                .text_xs()
                .font_family(t::MONO)
                .text_color(t::faint())
                .child(params.join("   ")),
        )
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

/// Copy, paste, hide and delete, for whatever is selected.
fn layer_block(player: &Player, cx: &mut Context<Player>) -> gpui::Div {
    let (eye, hide) = if player.selection_hidden() {
        ("eye-off", "Show  (H)")
    } else {
        ("eye", "Hide  (H)")
    };
    let mut block = div()
        .flex()
        .flex_col()
        .child(section("LAYER"))
        .child(
            button_row()
                .child(action("copy-layer", "copy", "Copy layer  (Ctrl+C)").on_click(cx.listener(
                    |this, _, _, cx| {
                        this.copy_selected();
                        cx.notify();
                    },
                )))
                .child(action("paste-layer", "paste", "Paste layer  (Ctrl+V)").on_click(cx.listener(
                    |this, _, _, cx| {
                        this.paste_layers();
                        cx.notify();
                    },
                ))),
        )
        .child(
            button_row().child(
                action("paste-style", "paste-style", "Paste style  (Ctrl+Shift+V)").on_click(cx.listener(
                    |this, _, _, cx| {
                        this.open_style_sheet();
                        cx.notify();
                    },
                )),
            ),
        )
        .child(
            button_row()
                .child(
                    action("hide-layer", eye, hide).on_click(cx.listener(|this, _, _, cx| {
                        this.toggle_hidden();
                        cx.notify();
                    })),
                )
                .child(action("delete-layer", "trash", "Delete  (Del)").on_click(cx.listener(
                    |this, _, _, cx| {
                        this.delete_selected();
                        cx.notify();
                    },
                ))),
        );
    if let Some(board) = &player.board {
        let more = match board.len() {
            1 => String::new(),
            n => format!(" + {}", n - 1),
        };
        block = block.child(
            div()
                .mx_3()
                .mt_1()
                .text_xs()
                .text_color(t::faint())
                .child(format!("copied: {}{more}", board.name)),
        );
    }
    block.child(
        div()
            .mx_3()
            .mt_1()
            .text_xs()
            .text_color(t::faint())
            .child("drag the preview to move, scroll to scale"),
    )
}

fn button_row() -> gpui::Div {
    div().flex().gap_2().mx_3().mt_2()
}

fn action(
    id: &'static str,
    mark: &'static str,
    name: &'static str,
) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .flex_1()
        .h(px(26.0))
        .flex()
        .items_center()
        .justify_center()
        .border_1()
        .border_color(t::accent())
        .hover(|st| st.bg(t::elevated()))
        .child(icons::glyph(mark, t::accent()))
        .tooltip(icons::tip(name))
}

/// A layer's effects and movement as a file, to use again in any project.
fn style_block(player: &Player, cx: &mut Context<Player>) -> gpui::Div {
    let mut block = div().flex().flex_col().child(section("PRESET")).child(
        button_row()
            .child(action("save-style", "preset-save", "Save as preset").on_click(cx.listener(
                |this, _, _, cx| {
                    this.begin_save_preset();
                    cx.notify();
                },
            )))
            .child(action("load-style", "preset-load", "Load preset").on_click(cx.listener(
                |this, _, _, cx| {
                    this.begin_load_clip();
                    cx.notify();
                },
            ))),
    );
    let Some((from, clip)) = &player.clip else {
        return block;
    };
    let effects = clip.effect_count();
    let holds = match (clip.has_motion(), effects) {
        (true, 0) => "movement".to_string(),
        (true, 1) => "movement + 1 effect".to_string(),
        (true, n) => format!("movement + {n} effects"),
        (false, 1) => "1 effect".to_string(),
        (false, n) => format!("{n} effects"),
    };
    block = block.child(
        div()
            .mx_3()
            .mt_2()
            .text_xs()
            .text_color(t::text())
            .child(format!("{from}: {holds}")),
    );
    let mut apply = button_row();
    let (motion, effects) = (clip.has_motion(), effects > 0);
    for (id, mark, name, with_motion, with_effects, offered) in [
        ("paste-all", "all", "Apply movement and effects", true, true, motion && effects),
        ("paste-motion", "motion", "Apply movement", true, false, motion),
        ("paste-effects", "effects", "Apply effects", false, true, effects),
    ] {
        if offered {
            apply = apply.child(action(id, mark, name).on_click(cx.listener(move |this, _, _, cx| {
                this.paste_style(with_motion, with_effects);
                cx.notify();
            })));
        }
    }
    block.child(apply)
}

/// The content of a text layer, editable in place.
///
/// Every keystroke is written straight into the scene, so the canvas changes
/// while typing rather than after a commit — that is the difference between
/// editing a preset and looking at one.
fn text_section(
    player: &Player,
    layer: &Layer,
    cx: &mut Context<Player>,
) -> gpui::Stateful<gpui::Div> {
    let am_core::scene::LayerKind::Text(text) = &layer.kind else {
        return div().id("text-none");
    };
    let id = layer.id;
    let size = text.size.sample(0.0);
    let colour = match &layer.fill {
        am_core::scene::Fill::Color(c) => c.sample(0.0).to_hex(),
        _ => String::new(),
    };
    let font = text.font.clone().unwrap_or_else(|| "preset".into());

    div()
        .id("text-section")
        .flex()
        .flex_col()
        .child(section("TEXT"))
        .child(edit_field(
            "text-content",
            player.text_focus.clone(),
            text.content.clone(),
            "empty - click and type",
            true,
            cx,
            move |player, value| {
                player.set_layer_text(id, value);
            },
        ))
        .child(prop_row("Font", &font))
        .child(edit_field(
            "text-size",
            player.size_focus.clone(),
            format!("{size:.1}"),
            "size",
            false,
            cx,
            move |player, value| {
                if let Ok(size) = value.trim().parse::<f32>() {
                    player.set_text_size(id, size);
                }
            },
        ))
        .child(edit_field(
            "text-colour",
            player.color_focus.clone(),
            colour,
            "#AARRGGBB",
            false,
            cx,
            move |player, value| {
                if let Some(colour) = am_core::keyframe::Color::from_hex(value) {
                    player.set_fill_color(id, colour);
                }
            },
        ))
        .child(prop_row("Align", &format!("{:?}", text.align)))
}

/// The fonts this preset asks for that nobody can supply, and the one button
/// that fixes it.
///
/// Worth taking inspector space: a missing font does not fail, it quietly draws
/// the wrong letterforms, which is worse than an error for typography work.
fn fonts_block(player: &Player, cx: &mut Context<Player>) -> gpui::Stateful<gpui::Div> {
    let missing = player
        .loaded
        .as_ref()
        .map(|l| l.missing_fonts.clone())
        .unwrap_or_default();
    let mut block = div().id("fonts").flex().flex_col();
    if missing.is_empty() {
        return block;
    }
    block = block.child(section("FONT NOT INSTALLED")).child(
        div()
            .px_3()
            .pb_1()
            .text_xs()
            .text_color(t::faint())
            .child("This project uses fonts this computer does not have:"),
    );
    for font in missing {
        block = block.child(
            div()
                .mx_3()
                .py_1()
                .text_sm()
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .text_color(t::danger())
                .child(font),
        );
    }
    block
        .child(
            div()
                .px_3()
                .pt_1()
                .text_xs()
                .text_color(t::faint())
                .child("Install it, then press REFRESH. Or pick the file itself. Until then the text uses a stand-in."),
        )
        .child(
            div()
                .mx_3()
                .mt_2()
                .flex()
                .gap_2()
                .child(
                    action("refresh-fonts", "refresh", "Look for fonts again").on_click(cx.listener(
                        |this, _, _, cx| {
                            this.refresh_fonts();
                            cx.notify();
                        },
                    )),
                )
                .child(action("add-font", "plus", "Add a font file").on_click(cx.listener(
                    |this, _, _, cx| {
                        this.begin_add_font();
                        cx.notify();
                    },
                ))),
        )
}

/// One inspector row you can click into and type.
///
/// Every field behaves the same: a keystroke builds the next string and hands
/// it to `apply`, which writes into the scene. Enter ends a single-line field
/// rather than inserting a break, and a line break is only accepted where the
/// value can hold one.
fn edit_field(
    id: &'static str,
    focus: gpui::FocusHandle,
    value: String,
    hint: &'static str,
    multiline: bool,
    cx: &mut Context<Player>,
    apply: impl Fn(&mut Player, &str) + 'static,
) -> gpui::Stateful<gpui::Div> {
    let empty = value.trim().is_empty();
    let typed_from = value.clone();
    div()
        .id(id)
        .mx_3()
        .my_1()
        .min_h(px(28.0))
        .px_2()
        .py_1()
        .flex()
        .items_center()
        .bg(t::bg())
        .border_1()
        .border_color(t::border())
        .text_color(t::text())
        .track_focus(&focus)
        .on_mouse_down(
            gpui::MouseButton::Left,
            cx.listener(move |_this, _, window, cx| {
                focus.focus(window);
                cx.notify();
            }),
        )
        .on_key_down(cx.listener(move |this, ev: &gpui::KeyDownEvent, _, cx| {
            let mut next = typed_from.clone();
            let ks = &ev.keystroke;
            match ks.key.as_str() {
                "backspace" => {
                    next.pop();
                }
                "escape" => {
                    cx.notify();
                    return;
                }
                "enter" if multiline => next.push('\n'),
                "enter" => return,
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
                    if ch.chars().any(char::is_control) {
                        return;
                    }
                    next.push_str(&ch);
                }
            }
            apply(this, &next);
            // The field owns the keyboard while it has focus: without this a
            // space typed into a text layer would also toggle playback, and a
            // backspace would delete a keyframe behind the field.
            cx.stop_propagation();
            cx.notify();
        }))
        .child(if empty {
            div().text_xs().text_color(t::faint()).child(hint)
        } else {
            div().text_xs().child(value.replace('\n', " "))
        })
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
