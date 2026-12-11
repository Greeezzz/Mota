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
                .child(inspector(player)),
        )
        .child(timeline::render(player, cx))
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
                .child(div().text_xs().text_color(t::muted()).child(fps))
                .child(ghost_button("Import", cx))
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
                        .child("Export"),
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
                .child(
                    div().text_xs().text_color(t::faint()).child(format!(
                        "{}",
                        player
                            .loaded
                            .as_ref()
                            .map(|l| l.scene.all_layers().len())
                            .unwrap_or(0)
                    )),
                ),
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

fn inspector(player: &Player) -> gpui::Div {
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
