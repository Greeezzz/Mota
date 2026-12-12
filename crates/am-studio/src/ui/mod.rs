//! The editor's window: layers, canvas, inspector, timeline.
//!
//! Four panels, one split each; the shell owns the layout and every panel is a
//! free function so it stays readable. All of them read the same `Player`, and
//! the only state they write is the playhead and the selection.

pub mod theme;
pub mod timeline;

use am_core::scene::Layer;
use gpui::{div, img, prelude::*, px, Context, ObjectFit, Window};

use crate::Player;
use theme as t;

/// Builds the whole window.
pub fn render(player: &mut Player, window: &mut Window, cx: &mut Context<Player>) -> gpui::Div {
    player.tick();
    if player.playing && player.loaded.is_some() {
        window.request_animation_frame();
    }

    // Release last frame's atlas entry before allocating this one: GPUI keys its
    // atlas by image id and every `RenderImage` is a fresh id.
    if let Some(previous) = player.last_image.take() {
        let _ = window.drop_image(previous);
    }
    let picture = player.loaded.as_ref().map(|l| {
        crate::to_render_image(&crate::raster::render_with(
            &l.scene,
            player.playhead_ms,
            player.gpu.as_ref(),
            Some(&l.media),
        ))
    });
    player.last_image = picture.clone();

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
            match ev.keystroke.key.as_str() {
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
                "delete" | "backspace" => {
                    this.drop_mark();
                }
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
            let _ = window;
        }))
        .child(header(player, cx))
        .child(
            div()
                .flex_1()
                .min_h_0()
                .flex()
                .child(layers_panel(player, cx))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .child(div().flex_1().min_h_0().child(canvas(player, picture)))
                        .child(transport(player, cx)),
                )
                .child(inspector(player, cx)),
        )
        .child(timeline::render(player, cx))
        .child(import_sheet(player, window, cx))
}

// ---------------------------------------------------------------- top bar

fn header(player: &Player, cx: &mut Context<Player>) -> gpui::Div {
    let name = player
        .loaded
        .as_ref()
        .and_then(|l| l.source.file_name())
        .map(|f| f.to_string_lossy().to_string())
        .unwrap_or_else(|| "no project".to_string());
    let fps = player
        .loaded
        .as_ref()
        .map(|l| format!("{:.0} fps", l.scene.fps))
        .unwrap_or_default();

    div()
        .h(px(44.0))
        .flex_shrink_0()
        .px_3()
        .flex()
        .items_center()
        .justify_between()
        .bg(t::panel())
        .border_b_1()
        .border_color(t::border())
        .child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(div().w(px(14.0)).h(px(14.0)).bg(t::accent()))
                .child(
                    div()
                        .text_sm()
                        .font_weight(gpui::FontWeight::BOLD)
                        .child("Mota"),
                )
                .child(div().w(px(1.0)).h(px(14.0)).bg(t::hairline()))
                .child(div().text_xs().text_color(t::muted()).child(name))
                .child(
                    div()
                        .text_xs()
                        .text_color(t::ok())
                        .child(if player.error.is_some() {
                            "ERROR"
                        } else {
                            "SAVED"
                        }),
                ),
        )
        .child(
            div()
                .flex()
                .items_center()
                .gap_3()
                .child(notice_line(player))
                .child(div().text_xs().text_color(t::muted()).child(fps))
                .child(
                    div()
                        .id("import-open")
                        .h(px(26.0))
                        .px_3()
                        .flex()
                        .items_center()
                        .border_1()
                        .border_color(t::border())
                        .text_color(t::muted())
                        .text_xs()
                        .child("Import")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.url_open = true;
                            this.url_error = None;
                            cx.notify();
                        })),
                )
                .child(
                    div()
                        .id("export")
                        .h(px(26.0))
                        .px_3()
                        .flex()
                        .items_center()
                        .bg(t::accent_fill())
                        .text_color(t::on_accent())
                        .text_xs()
                        .child("Export")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.begin_export();
                            cx.notify();
                        })),
                ),
        )
}

fn ghost_button(label: &'static str, _cx: &mut Context<Player>) -> gpui::Div {
    div()
        .h(px(26.0))
        .px_3()
        .flex()
        .items_center()
        .border_1()
        .border_color(t::border())
        .text_color(t::muted())
        .text_xs()
        .child(label)
}

// ---------------------------------------------------------------- left rail

/// Every layer, depth first, with the depth it draws at — one pass, so the
/// panel and the renderer agree on what the order means.
pub fn flatten(layers: &[Layer]) -> Vec<(usize, &Layer)> {
    fn walk<'a>(layers: &'a [Layer], depth: usize, out: &mut Vec<(usize, &'a Layer)>) {
        for layer in layers {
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

    let mut list = div().id("layers").flex_1().min_h_0().overflow_y_scroll();
    for (depth, layer) in rows {
        let selected = player.selected == Some(layer.id);
        let hidden = layer.hidden;
        let id = layer.id;
        let mut row = div()
            .id(gpui::SharedString::from(format!("layer-{id}")))
            .h(px(30.0))
            .flex()
            .items_center()
            .gap_2()
            .pr_2()
            .pl(px(8.0 + depth as f32 * 14.0))
            .bg(if selected {
                t::row_selected()
            } else {
                t::panel()
            })
            .text_color(if selected {
                t::accent()
            } else if hidden {
                t::faint()
            } else {
                t::muted()
            })
            .on_click(cx.listener(move |this, _, _, cx| {
                this.selected = Some(id);
                cx.notify();
            }))
            .child(
                div()
                    .w(px(2.0))
                    .h(px(30.0))
                    .ml(px(-8.0))
                    .flex_shrink_0()
                    .bg(if selected { t::accent() } else { t::panel() }),
            )
            .child(div().text_xs().child(kind_mark(layer)))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_color(if selected {
                        t::text()
                    } else if hidden {
                        t::faint()
                    } else {
                        t::text()
                    })
                    .child(if layer.label.is_empty() {
                        format!("layer {}", layer.id)
                    } else {
                        layer.label.clone()
                    }),
            )
            .child(
                div()
                    .w(px(10.0))
                    .h(px(6.0))
                    .border_1()
                    .border_color(if hidden { t::faint() } else { t::muted() }),
            );
        if layer.children.is_empty() {
            row = row.child(div().w(px(10.0)));
        }
        list = list.child(row);
    }

    div()
        .w(px(244.0))
        .flex_shrink_0()
        .flex()
        .flex_col()
        .bg(t::panel())
        .border_r_1()
        .border_color(t::border())
        .child(
            div()
                .h(px(28.0))
                .px_3()
                .flex()
                .items_center()
                .justify_between()
                .border_b_1()
                .border_color(t::hairline())
                .child(div().text_xs().text_color(t::muted()).child("LAYERS"))
                .child(div().text_xs().text_color(t::faint()).child(format!(
                        "{}",
                        player
                            .loaded
                            .as_ref()
                            .map(|l| l.scene.all_layers().len())
                            .unwrap_or(0)
                    ))),
        )
        .child(list)
}

fn kind_mark(layer: &Layer) -> &'static str {
    use am_core::scene::LayerKind;
    match layer.kind {
        LayerKind::Text(_) => "T",
        LayerKind::Brush(_) => "B",
        LayerKind::Group => "G",
        LayerKind::Nested(_) => "N",
        LayerKind::Solid => "F",
        LayerKind::Shape => "S",
    }
}

// ---------------------------------------------------------------- canvas

fn canvas(player: &Player, picture: Option<std::sync::Arc<gpui::RenderImage>>) -> gpui::Div {
    let mut stage = div()
        .size_full()
        .p_6()
        .flex()
        .items_center()
        .justify_center()
        .bg(t::backdrop());
    match picture {
        Some(picture) => {
            stage = stage.child(
                div()
                    .size_full()
                    .border_1()
                    .border_color(t::hairline())
                    .child(img(picture).object_fit(ObjectFit::Contain).size_full()),
            );
        }
        None => {
            stage = stage.child(div().text_xs().text_color(t::muted()).child(
                player.error.clone().unwrap_or_else(|| {
                    "pass a preset .xml or a project .alight on the command line".to_string()
                }),
            ));
        }
    }
    stage
}

fn transport(player: &Player, cx: &mut Context<Player>) -> gpui::Div {
    let fps = player.loaded.as_ref().map(|l| l.scene.fps).unwrap_or(30.0);
    let total = player.duration_ms();
    div()
        .h(px(40.0))
        .flex_shrink_0()
        .px_3()
        .flex()
        .items_center()
        .justify_between()
        .bg(t::panel())
        .border_t_1()
        .border_color(t::border())
        .child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .font_family(t::MONO)
                .child(
                    div()
                        .text_sm()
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
                .id("play")
                .h(px(24.0))
                .w(px(56.0))
                .flex()
                .items_center()
                .justify_center()
                .border_1()
                .border_color(t::border())
                .text_xs()
                .text_color(if player.playing {
                    t::accent()
                } else {
                    t::muted()
                })
                .child(if player.playing { "PAUSE" } else { "PLAY" })
                .on_click(cx.listener(|this, _, _, cx| {
                    this.playing = !this.playing;
                    this.last_tick = None;
                    cx.notify();
                })),
        )
        .child(
            div()
                .flex()
                .items_center()
                .gap_3()
                .text_xs()
                .text_color(t::faint())
                .font_family(t::MONO)
                .child(format!("{fps:.0} fps"))
                .child(
                    player
                        .loaded
                        .as_ref()
                        .map(|l| format!("{}x{}", l.scene.width, l.scene.height))
                        .unwrap_or_default(),
                )
                .child("FIT"),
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
                .px_3()
                .py_2()
                .flex()
                .items_center()
                .gap_2()
                .border_b_1()
                .border_color(t::hairline())
                .child(
                    div()
                        .text_xs()
                        .text_color(t::accent())
                        .font_weight(gpui::FontWeight::BOLD)
                        .child(kind_mark(layer)),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_sm()
                        .child(layer.label.clone()),
                ),
        )
        .child(section("TRANSFORM"))
        .child(prop_row(
            "Position",
            &format!("{:.1} / {:.1}", xf.location[0], xf.location[1]),
        ))
        .child(prop_row(
            "Scale",
            &format!("{:.1}% / {:.1}%", xf.scale[0] * 100.0, xf.scale[1] * 100.0),
        ))
        .child(prop_row(
            "Rotation",
            &format!("{:.1}°", xf.rotation.to_degrees()),
        ))
        .child(prop_row(
            "Anchor",
            &format!("{:.1} / {:.1}", xf.anchor[0], xf.anchor[1]),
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
                    .child("REPLACE PICTURE")
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.begin_relink(id);
                        cx.notify();
                    }))
            } else {
                div().id("relink-none")
            },
        )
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
        .pt_3()
        .pb_1()
        .border_b_1()
        .border_color(t::hairline())
        .text_xs()
        .text_color(t::faint())
        .child(title.to_string())
}

fn prop_row(label: &str, value: &str) -> gpui::Div {
    div()
        .h(px(24.0))
        .px_3()
        .flex()
        .items_center()
        .justify_between()
        .border_b_1()
        .border_color(t::bg())
        .child(
            div()
                .text_xs()
                .text_color(t::muted())
                .child(label.to_string()),
        )
        .child(
            div()
                .text_xs()
                .font_family(t::MONO)
                .text_color(t::text())
                .child(value.to_string()),
        )
}

fn effect_row(effect: &am_core::scene::Effect, t_layer: f32) -> gpui::Div {
    let name = effect
        .id
        .rsplit('.')
        .next()
        .unwrap_or(&effect.id)
        .replace('-', " ");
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
                .child(div().w(px(8.0)).h(px(8.0)).bg(t::accent()))
                .child(div().text_xs().text_color(t::text()).child(name)),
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
            .child("Text draws in a fallback face. Pick the file once and it stays."),
    );
    for font in missing {
        block = block.child(
            div()
                .mx_3()
                .py_1()
                .text_xs()
                .text_color(t::muted())
                .child(font),
        );
    }
    block.child(
        div()
            .id("add-font")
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
            .child("ADD FONT FILE")
            .on_click(cx.listener(|this, _, _, cx| {
                this.begin_add_font();
                cx.notify();
            })),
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
