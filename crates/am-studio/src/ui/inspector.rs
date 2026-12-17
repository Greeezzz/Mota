//! The right panel: what is selected, and one tool at a time to change it.

use am_core::scene::{Fill, Layer, LayerKind};
use gpui::{div, img, prelude::*, px, ClickEvent, Context, ObjectFit, SharedString};

use super::{display_name, icons, shorten, theme as t, timeline, warn_mark};
use crate::store::Kind;
use am_import::edit;
use crate::Player;

/// Which tool the panel is showing.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub(crate) enum Tool {
    Fill,
    #[default]
    Move,
    Blend,
    Effects,
    Text,
}

const TOOLS: [(Tool, &str, &str); 5] = [
    (Tool::Fill, "fill", "Color & fill"),
    (Tool::Move, "motion", "Move & transform"),
    (Tool::Blend, "blend", "Blending & opacity"),
    (Tool::Effects, "effects", "Effects"),
    (Tool::Text, "text", "Text"),
];

/// Colours offered as one press, `#AARRGGBB` as presets write them.
const SWATCHES: [u32; 6] = [0xFFFFFF, 0x14161F, 0xFF5A78, 0xFFD166, 0x2EE6A6, 0x2F8CFF];

/// The things done to whole layers, for one of them here and for several on
/// the bar across the top.
pub(super) fn layer_actions(
    player: &Player,
    colour: gpui::Hsla,
    cx: &mut Context<Player>,
) -> Vec<gpui::Stateful<gpui::Div>> {
    let (eye, hide) = if player.selection_hidden() {
        ("eye-off", "Show  (H)")
    } else {
        ("eye", "Hide  (H)")
    };
    let actions: [(&str, &str, &str, fn(&mut Player)); 8] = [
        ("copy-layer", "copy", "Copy layer  (Ctrl+C)", Player::copy_selected),
        ("paste-layer", "paste", "Paste layer  (Ctrl+V)", Player::paste_layers),
        (
            "paste-style",
            "paste-style",
            "Paste style  (Ctrl+Shift+V)",
            Player::open_style_sheet,
        ),
        (
            "copy-twice",
            "duplicate",
            "Duplicate  (Ctrl+D)",
            Player::duplicate_selected,
        ),
        ("split-layer", "split", "Split at the playhead  (S)", Player::split_selected),
        (
            "group-layer",
            "group",
            "Group the picked layers, or take a group apart  (Ctrl+G)",
            Player::group_or_ungroup,
        ),
        ("hide-layer", eye, hide, Player::toggle_hidden),
        ("delete-layer", "trash", "Delete  (Del)", Player::delete_selected),
    ];
    actions
        .into_iter()
        .map(|(id, mark, said, act)| {
            div()
                .id(id)
                .size(px(36.0))
                .flex()
                .items_center()
                .justify_center()
                .rounded_md()
                .hover(|st| st.bg(gpui::hsla(0.0, 0.0, 0.5, 0.25)))
                .child(icons::glyph(mark, colour).size(px(18.0)))
                .tooltip(icons::tip(said))
                .on_click(cx.listener(move |this, _, _, cx| {
                    act(this);
                    cx.notify();
                }))
        })
        .collect()
}

pub(super) fn render(player: &Player, cx: &mut Context<Player>) -> gpui::Div {
    let shell = div()
        .w(px(312.0))
        .flex_shrink_0()
        .flex()
        .flex_col()
        .bg(t::panel())
        .border_l_1()
        .border_color(t::border());
    let Some(loaded) = &player.loaded else {
        return shell;
    };
    let layer = player
        .selected
        .and_then(|id| loaded.scene.all_layers().into_iter().find(|l| l.id == id));
    let Some(layer) = layer else {
        return shell.child(hint("select a layer"));
    };

    let several = player.selection().len();
    let (icon, tone) = timeline::kind_of(layer);
    let head = div()
        .h(px(40.0))
        .flex_shrink_0()
        .px_3()
        .flex()
        .items_center()
        .gap_2()
        .child(
            div()
                .size(px(24.0))
                .flex_shrink_0()
                .flex()
                .items_center()
                .justify_center()
                .rounded_md()
                .bg(tone)
                .child(icons::glyph(icon, t::text()).size(px(14.0))),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .overflow_hidden()
                .whitespace_nowrap()
                .text_sm()
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .child(if several > 1 {
                    format!("{several} layers selected")
                } else {
                    shorten(&display_name(layer), 30)
                }),
        );
    let mut panel = shell.child(head);
    // With several picked, the bar across the top holds these instead.
    if several < 2 {
        panel = panel.child(
            div()
                .px_2()
                .pb_1()
                .flex()
                .justify_between()
                .children(layer_actions(player, t::muted(), cx)),
        );
    }

    let mut grid = div().px_3().py_2().flex().gap_1();
    for (tool, mark, said) in TOOLS {
        let on = player.tool == tool;
        grid = grid.child(
            div()
                .id(SharedString::from(format!("tool-{mark}")))
                .flex_1()
                .h(px(44.0))
                .flex()
                .items_center()
                .justify_center()
                .rounded_lg()
                .bg(if on { t::accent_fill() } else { t::elevated() })
                .hover(|st| st.bg(t::accent_fill()))
                .child(
                    icons::glyph(mark, if on { t::on_accent() } else { t::text() }).size(px(22.0)),
                )
                .tooltip(icons::tip(said))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.tool = tool;
                    cx.notify();
                })),
        );
    }
    let title = TOOLS
        .iter()
        .find(|(tool, ..)| *tool == player.tool)
        .map_or("", |t| t.2);

    let body = div()
        .id("tool-body")
        .flex_1()
        .min_h_0()
        .overflow_y_scroll()
        .pb_3();
    let body = match player.tool {
        Tool::Fill => fill_tool(body, player, layer, cx),
        Tool::Move => move_tool(body, player, layer, cx),
        Tool::Blend => blend_tool(body, player, layer, cx),
        Tool::Effects => effects_tool(body, player, layer, cx),
        Tool::Text => {
            if matches!(layer.kind, LayerKind::Text(_)) {
                body.child(text_section(player, layer, cx))
            } else {
                body.child(hint("select a text layer"))
            }
            .child(fonts_block(player, cx))
        }
    };

    panel
        .child(grid)
        .child(
            div()
                .px_3()
                .pb_1()
                .text_xs()
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .text_color(t::muted())
                .child(title),
        )
        .child(body)
}

fn hint(said: &'static str) -> gpui::Div {
    div()
        .px_3()
        .py_2()
        .text_xs()
        .text_color(t::faint())
        .child(said)
}

/// A value with a button either side. `by` gets the direction, and whether
/// Shift asks for a fine step.
fn stepper(
    id: &'static str,
    mark: gpui::AnyElement,
    value: String,
    said: &'static str,
    cx: &mut Context<Player>,
    by: fn(&mut Player, f32, bool),
) -> gpui::Stateful<gpui::Div> {
    let mut row = div()
        .id(id)
        .px_3()
        .py_1()
        .flex()
        .items_center()
        .gap_2()
        .tooltip(icons::tip(said))
        .child(div().w(px(22.0)).flex().justify_center().child(mark));
    let button = |side: &'static str, icon: &'static str, way: f32| {
        div()
            .id(SharedString::from(format!("{id}-{side}")))
            .size(px(34.0))
            .flex_shrink_0()
            .flex()
            .items_center()
            .justify_center()
            .rounded_md()
            .bg(t::elevated())
            .hover(|st| st.bg(t::accent_fill()))
            .child(icons::glyph(icon, t::text()))
            .on_click(cx.listener(move |this, ev: &ClickEvent, _, cx| {
                by(this, way, ev.modifiers().shift);
                cx.notify();
            }))
    };
    let less = button("less", "minus", -1.0);
    let more = button("more", "plus", 1.0);
    row = row
        .child(less)
        .child(
            div()
                .flex_1()
                .min_w_0()
                .h(px(34.0))
                .flex()
                .items_center()
                .justify_center()
                .rounded_md()
                .bg(t::field_colour())
                .font_family(t::MONO)
                .text_sm()
                .child(value),
        )
        .child(more);
    row
}

fn letter(name: &'static str, colour: u32) -> gpui::AnyElement {
    div()
        .font_weight(gpui::FontWeight::BOLD)
        .text_color(t::c(colour))
        .child(name)
        .into_any_element()
}

fn picture(name: &'static str) -> gpui::AnyElement {
    icons::glyph(name, t::muted()).into_any_element()
}

fn move_tool(
    body: gpui::Stateful<gpui::Div>,
    player: &Player,
    layer: &Layer,
    cx: &mut Context<Player>,
) -> gpui::Stateful<gpui::Div> {
    let xf = layer
        .transform
        .sample(layer.local_time(player.playhead_ms).unwrap_or(0.0));
    let scale = if (xf.scale[0] - xf.scale[1]).abs() < 5e-3 {
        format!("{:.0}%", xf.scale[0] * 100.0)
    } else {
        format!("{:.0} × {:.0}%", xf.scale[0] * 100.0, xf.scale[1] * 100.0)
    };
    body.child(stepper(
        "move-x",
        letter("X", 0xFF6B81),
        format!("{:.1}", xf.location[0]),
        "Left and right  (Shift: fine)",
        cx,
        |p, way, fine| p.nudge_selected(way * if fine { 1.0 } else { 10.0 }, 0.0),
    ))
    .child(stepper(
        "move-y",
        letter("Y", 0x5EE08A),
        format!("{:.1}", xf.location[1]),
        "Up and down  (Shift: fine)",
        cx,
        |p, way, fine| p.nudge_selected(0.0, way * if fine { 1.0 } else { 10.0 }),
    ))
    .child(stepper(
        "move-z",
        letter("Z", 0x6CA8FF),
        format!("{:.0}", xf.z),
        "Depth: more is further away  (Shift: fine)",
        cx,
        |p, way, fine| p.push_selected(way * if fine { 10.0 } else { 100.0 }),
    ))
    .child(stepper(
        "move-scale",
        picture("scale"),
        scale,
        "Size  (Shift: fine)",
        cx,
        |p, way, fine| {
            let step: f32 = if fine { 1.01 } else { 1.05 };
            p.scale_selected(step.powf(way));
        },
    ))
    .child(stepper(
        "move-turn",
        picture("turn"),
        format!("{:.1}°", xf.rotation),
        "Rotation  (Shift: fine)",
        cx,
        |p, way, fine| p.turn_selected(way * if fine { 1.0 } else { 5.0 }),
    ))
    .child(pair_row(
        "Anchor",
        ("X", format!("{:.1}", xf.anchor[0])),
        ("Y", format!("{:.1}", xf.anchor[1])),
    ))
    .child(key_row(
        player,
        &[
            ("key-pos", edit::Channel::Position, "move", "Position"),
            ("key-size", edit::Channel::Size, "scale", "Size"),
            ("key-turn", edit::Channel::Turn, "turn", "Turn"),
        ],
        true,
        cx,
    ))
    .child(hint("Or use the box on the preview: drag inside to move, the corners to scale, the dot to turn."))
}

/// Diamonds for putting a key at the playhead on each of these channels, and
/// the switches for recording and for the curve into the key.
fn key_row(
    player: &Player,
    channels: &[(&'static str, edit::Channel, &'static str, &'static str)],
    extras: bool,
    cx: &mut Context<Player>,
) -> gpui::Div {
    let mut row = div().px_3().py_1().flex().flex_col().gap_1().child(
        div()
            .text_size(px(10.0))
            .text_color(t::faint())
            .child(icons::glyph("key", t::faint()).size(px(12.0))),
    );
    let mut diamonds = div().flex().gap_1();
    for &(id, channel, picture_name, name) in channels {
        let state = player.key_state_of(channel).unwrap_or(edit::KeyState::Still);
        let (mark, colour, said) = match state {
            edit::KeyState::Keyed => ("key-on", t::accent(), format!("{name}: take the key off")),
            edit::KeyState::Animated => ("key", t::accent(), format!("{name}: add a key here")),
            edit::KeyState::Still => ("key", t::muted(), format!("{name}: add a key here, and start animating it")),
        };
        diamonds = diamonds.child(
            div()
                .id(id)
                .flex_1()
                .h(px(30.0))
                .flex()
                .items_center()
                .justify_center()
                .gap_1()
                .rounded_md()
                .bg(t::elevated())
                .hover(|st| st.bg(t::row_selected()))
                .tooltip(icons::tip_text(said))
                .child(icons::glyph(picture_name, t::muted()))
                .child(icons::glyph(mark, colour))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.toggle_key_on(channel);
                    cx.notify();
                })),
        );
    }
    row = row.child(diamonds);
    if extras {
        let on = player.autokey;
        row = row.child(
            div()
                .flex()
                .gap_1()
                .child(
                    div()
                        .id("autokey")
                        .flex_1()
                        .h(px(26.0))
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded_md()
                        .border_1()
                        .border_color(if on { t::accent() } else { t::hairline() })
                        .bg(if on { t::accent_fill() } else { t::elevated() })
                        .text_xs()
                        .text_color(t::text())
                        .tooltip(icons::tip(
                            "Record (off / on): moving, scaling or turning something that is animated puts a key at the playhead, not a shift of every key",
                        ))
                        .child(icons::glyph(if on { "record-on" } else { "record" }, if on { t::text() } else { t::muted() }))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.autokey = !this.autokey;
                            cx.notify();
                        })),
                )
                .child(
                    div()
                        .id("key-curve")
                        .flex_1()
                        .h(px(26.0))
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded_md()
                        .bg(t::elevated())
                        .hover(|st| st.bg(t::row_selected()))
                        .text_xs()
                        .text_color(t::text())
                        .tooltip(icons::tip(
                            "Change the curve into the key at the playhead: linear, ease in, ease out, ease in and out",
                        ))
                        .child(icons::glyph("curve", t::text()))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.step_easing_selected();
                            cx.notify();
                        })),
                ),
        );
        if let Some(easing) = player.easing_at_playhead() {
            row = row.child(super::curve_graph::render(&easing));
        }
    }
    row
}

fn blend_tool(
    body: gpui::Stateful<gpui::Div>,
    player: &Player,
    layer: &Layer,
    cx: &mut Context<Player>,
) -> gpui::Stateful<gpui::Div> {
    let xf = layer
        .transform
        .sample(layer.local_time(player.playhead_ms).unwrap_or(0.0));
    let video = player
        .loaded
        .as_ref()
        .is_some_and(|l| crate::mix::is_video_layer(&l.scene, layer));
    let body = body.child(stepper(
        "blend-opacity",
        picture("opacity"),
        format!("{:.0}%", xf.opacity * 100.0),
        "Opacity  (Shift: fine)",
        cx,
        |p, way, fine| p.fade_selected(way * if fine { 0.01 } else { 0.1 }),
    ));
    // A video has a sound of its own: how loud, and whether it plays at all.
    let body = if video {
        let (mark, said, level) = if layer.muted {
            ("volume-off", "Sound is off  (click to turn it on)", "off".to_string())
        } else {
            (
                "volume",
                "Volume  (Shift: fine). Click the speaker to mute",
                format!("{:.0}%", layer.volume * 100.0),
            )
        };
        body.child(stepper(
            "video-volume",
            div()
                .id("video-mute")
                .cursor_pointer()
                .child(icons::glyph(mark, t::muted()))
                .tooltip(icons::tip(said))
                .on_click(cx.listener(|this, _, _, cx| {
                    this.toggle_mute();
                    cx.notify();
                }))
                .into_any_element(),
            level,
            said,
            cx,
            |p, way, fine| p.volume_selected(way * if fine { 0.01 } else { 0.1 }),
        ))
    } else {
        body
    };
    // Footage — a video or a precomposition — can run faster or slower, or hold
    // one frame.
    let timed = video || matches!(layer.kind, LayerKind::Nested(_));
    let body = if timed {
        body.child(stepper(
            "video-speed",
            icons::glyph("speed", t::muted()).into_any_element(),
            if layer.speed == 0.0 {
                "frozen".to_string()
            } else {
                format!("{:.2}x", layer.speed)
            },
            "Speed  (Shift: fine)",
            cx,
            |p, way, fine| p.speed_selected(way * if fine { 0.05 } else { 0.25 }),
        ))
    } else {
        body
    };
    let mask_on = layer.clipping_mask;
    let body = body.child(
        button_row()
            .child(
                action_on(
                    "layer-mask",
                    "mask",
                    if mask_on {
                        "Showing only where the layer below shows  (click to stop)"
                    } else {
                        "Show only where the layer below shows"
                    },
                    mask_on,
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    this.toggle_clipping_mask();
                    cx.notify();
                })),
            )
            .children(timed.then(|| {
                action("video-freeze", "freeze", "Hold the frame under the playhead").on_click(
                    cx.listener(|this, _, _, cx| {
                        this.freeze_selected();
                        cx.notify();
                    }),
                )
            })),
    );
    let single = player.selection().len() == 1;
    let body = if single {
        body.child(key_row(player, &[("key-opacity", edit::Channel::Opacity, "opacity", "Opacity")], false, cx))
    } else {
        body
    };
    let body = if single {
        let said = match layer.parent {
            Some(p) => player
                .loaded
                .as_ref()
                .and_then(|l| l.scene.all_layers().into_iter().find(|x| x.id == p))
                .map_or(format!("layer {p}"), |x| shorten(&display_name(x), 14)),
            None => "none".to_string(),
        };
        body.child(stepper(
            "layer-parent",
            picture("link"),
            said,
            "Parent: follows this layer's move, scale and turn. Stays where it is now",
            cx,
            |p, way, _| p.cycle_parent(way),
        ))
    } else {
        body
    };
    body.child(prop_row("Blend", &format!("{:?}", layer.blend)))
    .child(prop_row(
        "In",
        &format!("{:.2}s", layer.start_time as f64 / 1000.0),
    ))
    .child(prop_row(
        "Out",
        &format!("{:.2}s", layer.end_time as f64 / 1000.0),
    ))
}

fn fill_tool(
    mut body: gpui::Stateful<gpui::Div>,
    player: &Player,
    layer: &Layer,
    cx: &mut Context<Player>,
) -> gpui::Stateful<gpui::Div> {
    if !matches!(layer.kind, LayerKind::Text(_)) {
        let mut tiles = div().px_3().flex().flex_wrap().gap_2();
        let library = player.library.iter().enumerate();
        for (i, item) in library.filter(|(_, item)| item.kind != Kind::Sound) {
            let item_used = item.clone();
            let tile = div()
                .id(("fill-with", i))
                .size(px(88.0))
                .flex()
                .items_center()
                .justify_center()
                .overflow_hidden()
                .rounded_lg()
                .bg(t::elevated())
                .border_2()
                .border_color(t::elevated())
                .hover(|st| st.border_color(t::pick()))
                .tooltip(icons::tip("Put into the selected layers"))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.use_item(&item_used);
                    cx.notify();
                }));
            tiles = tiles.child(match player.library_thumbs.get(&item.path) {
                Some(Some(thumb)) => tile.child(
                    img(thumb.clone())
                        .size_full()
                        .object_fit(ObjectFit::Cover),
                ),
                _ => tile.child(icons::glyph(
                    if item.kind == Kind::Video {
                        "video"
                    } else {
                        "media"
                    },
                    t::muted(),
                )),
            });
        }
        // Straight from a file, which also keeps it in the library.
        let relink = matches!(layer.fill, Fill::Media { .. });
        let id = layer.id;
        tiles = tiles.child(
            div()
                .id("fill-add")
                .size(px(88.0))
                .flex()
                .items_center()
                .justify_center()
                .rounded_lg()
                .border_1()
                .border_dashed()
                .border_color(t::faint())
                .hover(|st| st.bg(t::elevated()))
                .child(icons::glyph("plus", t::muted()).size(px(22.0)))
                .tooltip(icons::tip(if relink {
                    "Replace with a file"
                } else {
                    "Add photos or videos"
                }))
                .on_click(cx.listener(move |this, _, _, cx| {
                    if relink {
                        this.begin_relink(id);
                    } else {
                        this.begin_add_to_library();
                    }
                    cx.notify();
                })),
        );
        body = body.child(tiles);
    }

    if matches!(layer.kind, LayerKind::Text(_)) && player.selection().len() == 1 {
        body = body.child(
            button_row().child(
                action(
                    "text-to-shapes",
                    "shape",
                    "Turn the letters into shapes: they no longer need the font, and each one can be moved. The words can no longer be edited",
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    this.text_to_shapes();
                    cx.notify();
                })),
            ),
        );
    }

    let colour = match &layer.fill {
        Fill::Color(c) => Some(c.sample(0.0).to_hex()),
        _ => None,
    };
    let Some(colour) = colour else {
        return body;
    };
    let mut swatches = div().px_3().pt_3().pb_1().flex().justify_between();
    for hex in SWATCHES {
        swatches = swatches.child(
            div()
                .id(("swatch", hex as usize))
                .size(px(36.0))
                .rounded_full()
                .bg(t::c(hex))
                .border_2()
                .border_color(t::border())
                .hover(|st| st.border_color(t::text()))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.color_selected(&format!("#FF{hex:06X}"));
                    cx.notify();
                })),
        );
    }
    body.child(swatches).child(edit_field(
        "fill-colour",
        player.color_focus.clone(),
        colour,
        "#AARRGGBB",
        false,
        cx,
        |player, value| player.color_selected(value),
    ))
}

fn effects_tool(
    mut body: gpui::Stateful<gpui::Div>,
    player: &Player,
    layer: &Layer,
    cx: &mut Context<Player>,
) -> gpui::Stateful<gpui::Div> {
    let t_layer = layer.local_time(player.playhead_ms).unwrap_or(0.0);
    let one = player.selection().len() == 1;
    // The button leads the list: with a few effects on a layer the bottom of
    // the panel is out of sight, and a button down there cannot be found.
    if one {
        body = body.child(
            div()
                .id("add-effect")
                .mx_3()
                .mt_2()
                .mb_1()
                .h(px(30.0))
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
                .child(icons::glyph("plus", t::accent()))
                .child("Add effect")
                .tooltip(icons::tip("Add an effect to this layer"))
                .on_click(cx.listener(|this, _, _, cx| {
                    this.effect_menu = true;
                    cx.notify();
                })),
        );
    }
    if layer.effects.is_empty() {
        body = body.child(hint("none on this layer"));
    }
    for (n, effect) in layer.effects.iter().enumerate().take(24) {
        body = body.child(effect_card(n, effect, t_layer, one, cx));
    }
    body.child(style_block(player, cx))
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

/// One effect on the layer: its name and a button to take it off, then a
/// step either way for each setting a number or a switch can set. With
/// several layers picked the settings stay hidden, and a line of the first
/// few values says what is there instead.
fn effect_card(
    index: usize,
    effect: &am_core::scene::Effect,
    t_layer: f32,
    editable: bool,
    cx: &mut Context<Player>,
) -> gpui::Div {
    use crate::effect_catalog::{find, Kind};
    let name = crate::support::short_name(&effect.id);
    let handled = crate::support::handled(&effect.id);

    let mut header = div()
        .h(px(24.0))
        .flex()
        .items_center()
        .gap_2()
        .child(if handled {
            div()
                .w(px(8.0))
                .h(px(8.0))
                .flex_shrink_0()
                .bg(t::accent())
        } else {
            warn_mark()
        })
        .child(
            div()
                .min_w_0()
                .overflow_hidden()
                .whitespace_nowrap()
                .text_xs()
                .text_color(t::text())
                .child(name),
        )
        .children((!handled).then(|| {
            div()
                .flex_shrink_0()
                .text_size(px(10.0))
                .text_color(t::danger())
                .child("not drawn")
        }))
        .child(div().flex_1());
    if editable {
        header = header.child(
            div()
                .id(SharedString::from(format!("effect-off-{index}")))
                .size(px(22.0))
                .flex_shrink_0()
                .flex()
                .items_center()
                .justify_center()
                .rounded_md()
                .cursor_pointer()
                .hover(|st| st.bg(t::elevated()))
                .child(icons::glyph("close", t::muted()))
                .tooltip(icons::tip("Take this effect off"))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.remove_effect_at(index);
                    cx.notify();
                })),
        );
    }
    let mut card = div()
        .px_3()
        .py_1()
        .border_b_1()
        .border_color(t::hairline())
        .flex()
        .flex_col()
        .gap_1()
        .child(header);

    let Some(entry) = find(&effect.id).filter(|_| editable) else {
        // The quiet summary, for a pick of several layers.
        let mut params = Vec::new();
        for (key, value) in effect.properties.iter().take(3) {
            use am_core::scene::PropValue;
            params.push(match value {
                PropValue::Float(_) | PropValue::Int(_) => {
                    format!("{} {:.1}", key, value.as_float_at(t_layer))
                }
                PropValue::Bool(on) => format!("{} {}", key, if *on { "on" } else { "off" }),
                PropValue::Text(s) => format!("{} {}", key, s),
                _ => key.clone(),
            });
        }
        return card.child(
            div()
                .pl_4()
                .text_xs()
                .font_family(t::MONO)
                .text_color(t::faint())
                .child(params.join("   ")),
        );
    };
    for setting in entry.settings.iter().take(6) {
        let name = setting.id;
        let value = effect.float_at(name, 0.0).unwrap_or(setting.start);
        let text = match setting.kind {
            Kind::Bool => (if value != 0.0 { "on" } else { "off" }).to_string(),
            Kind::Int => format!("{}", value.round() as i64),
            Kind::Float => format!("{value:.2}"),
        };
        let button = |side: &'static str, icon: &'static str, way: f32| {
            div()
                .id(SharedString::from(format!("fx-{index}-{name}-{side}")))
                .size(px(26.0))
                .flex_shrink_0()
                .flex()
                .items_center()
                .justify_center()
                .rounded_md()
                .cursor_pointer()
                .bg(t::elevated())
                .hover(|st| st.bg(t::accent_fill()))
                .child(icons::glyph(icon, t::text()))
                .on_click(cx.listener(move |this, ev: &ClickEvent, _, cx| {
                    this.nudge_effect(index, name, way, ev.modifiers().shift);
                    cx.notify();
                }))
        };
        card = card.child(
            div()
                .h(px(28.0))
                .pl_4()
                .flex()
                .items_center()
                .gap_2()
                .child(
                    div()
                        .w(px(76.0))
                        .flex_shrink_0()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_xs()
                        .text_color(t::muted())
                        .child(name),
                )
                .child(button("less", "minus", -1.0))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .h(px(26.0))
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded_md()
                        .bg(t::field_colour())
                        .font_family(t::MONO)
                        .text_xs()
                        .child(text),
                )
                .child(button("more", "plus", 1.0)),
        );
    }
    card.pb_1()
}

pub(super) fn section(title: &str) -> gpui::Div {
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

fn button_row() -> gpui::Div {
    div().flex().gap_2().mx_3().mt_2()
}

fn action(
    id: impl Into<gpui::ElementId>,
    mark: &'static str,
    name: &'static str,
) -> gpui::Stateful<gpui::Div> {
    action_on(id, mark, name, false)
}

/// An `action` that can be switched on: filled, with its mark in the on-accent
/// colour so it stays visible.
fn action_on(
    id: impl Into<gpui::ElementId>,
    mark: &'static str,
    name: &'static str,
    on: bool,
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
        .bg(if on { t::accent_fill() } else { gpui::Hsla::transparent_black() })
        .child(icons::glyph(mark, if on { t::on_accent() } else { t::accent() }))
        .tooltip(icons::tip(name))
}

/// One inspector row you can click into and type.
///
/// Every field behaves the same: a keystroke builds the next string and hands
/// it to `apply`, which writes into the scene. Enter ends a single-line field
/// rather than inserting a break, and a line break is only accepted where the
/// value can hold one.
pub(super) fn edit_field(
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
