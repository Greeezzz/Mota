//! The first screen: every project Mota keeps.

use std::sync::Arc;

use gpui::{div, prelude::*, px, Context, ExternalPaths, InteractiveElement, RenderImage, StatefulInteractiveElement, Window};

use super::{button, notice_line, shorten, theme as t};
use crate::store::Entry;
use crate::Player;

const CARD_W: f32 = 172.0;
const PICTURE_H: f32 = 232.0;

fn picture_of(path: &std::path::Path) -> Option<Arc<RenderImage>> {
    let mut picture = image::open(path).ok()?.to_rgba8();
    // GPUI uploads BGRA.
    for px in picture.pixels_mut() {
        px.0.swap(0, 2);
    }
    Some(Arc::new(RenderImage::new(vec![image::Frame::new(picture)])))
}

pub(super) fn render(
    player: &mut Player,
    window: &mut Window,
    cx: &mut Context<Player>,
) -> gpui::Div {
    for entry in &player.projects {
        let path = entry.thumb();
        if !player.card_thumbs.contains_key(&path) && path.exists() {
            let picture = picture_of(&path);
            player.card_thumbs.insert(path, picture);
        }
    }

    let mut grid = div()
        .id("projects")
        .flex_1()
        .min_h_0()
        .overflow_y_scroll()
        .p_6()
        .child(
            div()
                .pb_4()
                .text_xs()
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .text_color(t::muted())
                .child(format!("PROJECTS  {}", player.projects.len())),
        );
    let mut cards = div()
        .flex()
        .flex_wrap()
        .gap_4()
        .child(blank_card(cx))
        .child(new_card(cx));
    let entries = player.projects.clone();
    for (i, entry) in entries.into_iter().enumerate() {
        cards = cards.child(card(player, i, entry, cx));
    }
    grid = grid.child(cards);
    if player.projects.is_empty() {
        grid = grid.child(
            div()
                .pt_4()
                .text_xs()
                .text_color(t::faint())
                .child("Paste an Alight Motion share link, or drop an .alight file on this window."),
        );
    }

    div()
        .relative()
        .size_full()
        .flex()
        .flex_col()
        .bg(t::bg())
        .text_color(t::text())
        .font_family(t::UI)
        .text_sm()
        .track_focus(&player.root_focus)
        .on_key_down(cx.listener(|this, ev: &gpui::KeyDownEvent, _, cx| {
            match ev.keystroke.key.as_str() {
                "o" if ev.keystroke.modifiers.control => {
                    this.url_open = true;
                    this.url_error = None;
                }
                "n" if ev.keystroke.modifiers.control => this.open_blank_sheet(),
                "escape" => {
                    this.url_open = false;
                    this.blank.open = false;
                }
                _ => {}
            }
            cx.notify();
        }))
        .child(header(player, cx))
        .child(
            div()
                .id("project-drop")
                .flex_1()
                .min_h_0()
                .flex()
                .flex_col()
                .drag_over::<ExternalPaths>(|style, _, _, _| style.bg(t::panel()))
                .on_drop(cx.listener(|this, files: &ExternalPaths, _, cx| {
                    // One project opens; the rest wait for another drop.
                    let is_project = |p: &&std::path::PathBuf| {
                        p.extension().and_then(|e| e.to_str()).is_some_and(|e| {
                            matches!(e.to_ascii_lowercase().as_str(), "alight" | "xml")
                        })
                    };
                    let first = files.paths().iter().find(is_project).or(files.paths().first());
                    if let Some(path) = first {
                        this.begin_import(path.clone());
                    }
                    cx.notify();
                }))
                .child(grid),
        )
        .child(super::import_sheet(player, window, cx))
        .child(super::import_card::render(player))
        .child(super::new_project::sheet(player, cx))
}

fn header(player: &Player, cx: &mut Context<Player>) -> gpui::Div {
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
        .child(
            div()
                .flex()
                .items_center()
                .gap_3()
                .child(div().w(px(10.0)).h(px(10.0)).rounded_sm().bg(t::accent()))
                .child(
                    div()
                        .text_sm()
                        .font_weight(gpui::FontWeight::BOLD)
                        .child("Mota"),
                ),
        )
        .child(
            div()
                .flex()
                .items_center()
                .gap_3()
                .child(notice_line(player))
                .child(
                    button("new-project", "New project").on_click(cx.listener(
                        |this, _, window, cx| {
                            this.open_blank_sheet();
                            this.blank_focus[0].focus(window);
                            cx.notify();
                        },
                    )),
                )
                .child(
                    button("open-project-file", "Open file").on_click(cx.listener(
                        |this, _, _, cx| {
                            this.begin_open_file();
                            cx.notify();
                        },
                    )),
                )
                .child(
                    button("import-link", "Import link").on_click(cx.listener(
                        |this, _, window, cx| {
                            this.url_open = true;
                            this.url_error = None;
                            this.url_focus.focus(window);
                            cx.notify();
                        },
                    )),
                ),
        )
}

fn blank_card(cx: &mut Context<Player>) -> gpui::Stateful<gpui::Div> {
    div()
        .id("blank-project")
        .w(px(CARD_W))
        .h(px(PICTURE_H + 48.0))
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap_2()
        .rounded_md()
        .border_1()
        .border_color(t::accent())
        .text_color(t::accent())
        .hover(|st| st.bg(t::panel()))
        .child(super::icons::glyph("plus", t::accent()).size(px(28.0)))
        .tooltip(super::icons::tip("New project"))
        .on_click(cx.listener(|this, _, window, cx| {
            this.open_blank_sheet();
            this.blank_focus[0].focus(window);
            cx.notify();
        }))
}

fn new_card(cx: &mut Context<Player>) -> gpui::Stateful<gpui::Div> {
    div()
        .id("new-project")
        .w(px(CARD_W))
        .h(px(PICTURE_H + 48.0))
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap_2()
        .rounded_md()
        .border_1()
        .border_color(t::border())
        .text_color(t::muted())
        .hover(|st| st.bg(t::panel()).text_color(t::text()))
        .child(super::icons::glyph("import", t::muted()).size(px(28.0)))
        .tooltip(super::icons::tip("Import a preset"))
        .on_click(cx.listener(|this, _, window, cx| {
            this.url_open = true;
            this.url_error = None;
            this.url_focus.focus(window);
            cx.notify();
        }))
}

fn card(
    player: &Player,
    i: usize,
    entry: Entry,
    cx: &mut Context<Player>,
) -> gpui::Stateful<gpui::Div> {
    let asked = player.confirm_remove.as_ref() == Some(&entry.dir);
    let mut picture = div()
        .w_full()
        .h(px(PICTURE_H))
        .flex()
        .items_center()
        .justify_center()
        .overflow_hidden()
        .bg(t::stage());
    picture = match player.card_thumbs.get(&entry.thumb()) {
        Some(Some(image)) => picture.child(
            gpui::img(image.clone())
                .size_full()
                .object_fit(gpui::ObjectFit::Contain),
        ),
        _ => picture.child(div().text_xs().text_color(t::faint()).child("no preview")),
    };
    let detail = format!(
        "{:.1}s · {} layers",
        entry.meta.duration_ms as f64 / 1000.0,
        entry.meta.layers
    );
    let (open, remove) = (entry.clone(), entry.clone());
    div()
        .id(("project", i))
        .w(px(CARD_W))
        .flex()
        .flex_col()
        .rounded_md()
        .overflow_hidden()
        .border_1()
        .border_color(t::border())
        .bg(t::panel())
        .hover(|st| st.border_color(t::accent()))
        .on_click(cx.listener(move |this, _, window, cx| {
            this.root_focus.focus(window);
            this.open_project(open.clone());
            cx.notify();
        }))
        .child(picture)
        .child(
            div()
                .h(px(48.0))
                .px_2()
                .flex()
                .items_center()
                .gap_2()
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_xs()
                        .child(div().child(shorten(&entry.meta.name, 20)))
                        .child(div().text_color(t::faint()).child(detail)),
                )
                .child(
                    div()
                        .id(("remove", i))
                        .h(px(22.0))
                        .px_2()
                        .flex()
                        .items_center()
                        .rounded_sm()
                        .text_size(px(10.0))
                        .text_color(if asked { t::danger() } else { t::faint() })
                        .hover(|st| st.bg(t::elevated()).text_color(t::danger()))
                        .child(if asked { "REMOVE?" } else { "×" })
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            // Two presses, so one slip removes nothing.
                            if this.confirm_remove.as_ref() == Some(&remove.dir) {
                                this.remove_project(&remove);
                            } else {
                                this.confirm_remove = Some(remove.dir.clone());
                            }
                            cx.notify();
                        })),
                ),
        )
}
