//! The library in the Media tab, and the places its files can be dropped.

use gpui::{div, prelude::*, px, Context, ExternalPaths, Window};

use super::{icons, shorten, theme as t};
use crate::library::{Dragged, Onto};
use crate::store::Kind;
use crate::Player;

/// What follows the pointer while a file is dragged.
struct Chip(String);

impl Render for Chip {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .px_2()
            .py_1()
            .rounded_sm()
            .bg(t::accent_fill())
            .text_color(t::on_accent())
            .font_family(t::UI)
            .text_xs()
            .child(self.0.clone())
    }
}

/// Where an element stands for when something is dropped on it.
#[derive(Clone)]
pub(super) enum Target {
    Layer(u32),
    /// A media slot: every layer showing that file.
    Slot(String),
    /// Open ground.
    New,
}

impl Target {
    fn onto(&self, player: &Player) -> Onto {
        match self {
            Self::Layer(id) => Onto::Layer(*id),
            Self::Slot(uri) => Onto::Slot(uri.clone()),
            Self::New => Onto::New {
                at_ms: player.playhead_ms as i64,
            },
        }
    }
}

/// Lets files be dropped on `element`, from the library or from outside.
pub(super) fn droppable(
    element: gpui::Stateful<gpui::Div>,
    target: Target,
    cx: &mut Context<Player>,
) -> gpui::Stateful<gpui::Div> {
    let outside = target.clone();
    element
        .drag_over::<Dragged>(|style, _, _, _| style.bg(t::row_selected()))
        .drag_over::<ExternalPaths>(|style, _, _, _| style.bg(t::row_selected()))
        .on_drop(cx.listener(move |this, dragged: &Dragged, _, cx| {
            let onto = target.onto(this);
            this.drop_item(&dragged.0, onto);
            cx.notify();
        }))
        .on_drop(cx.listener(move |this, files: &ExternalPaths, _, cx| {
            let onto = outside.onto(this);
            this.drop_files(files.paths(), Some(onto));
            cx.notify();
        }))
}

/// The library's tiles, under its heading and the button that adds to it.
pub(super) fn section(player: &Player, cx: &mut Context<Player>) -> gpui::Div {
    let head = div()
        .h(px(30.0))
        .px_3()
        .flex()
        .items_center()
        .justify_between()
        .child(
            div()
                .text_xs()
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .text_color(t::muted())
                .child(format!("LIBRARY  {}", player.library.len())),
        )
        .child(
            div()
                .id("library-add")
                .h(px(22.0))
                .px_2()
                .flex()
                .items_center()
                .rounded_sm()
                .border_1()
                .border_color(t::accent())
                .hover(|st| st.bg(t::row_selected()))
                .child(icons::glyph("plus", t::accent()))
                .tooltip(icons::tip("Add photos, videos or sounds"))
                .on_click(cx.listener(|this, _, _, cx| {
                    this.begin_add_to_library();
                    cx.notify();
                })),
        );
    let mut tiles = div().px_2().flex().flex_wrap().gap_1();
    for (i, item) in player.library.iter().enumerate() {
        let mut picture = div()
            .w(px(70.0))
            .h(px(70.0))
            .flex()
            .items_center()
            .justify_center()
            .overflow_hidden()
            .rounded_sm()
            .bg(t::elevated())
            .text_color(t::muted());
        picture = match player.library_thumbs.get(&item.path) {
            Some(Some(thumb)) => picture.child(gpui::img(thumb.clone()).size_full()),
            _ => picture.child(match item.kind {
                Kind::Sound => "♪",
                Kind::Video => "▶",
                Kind::Photo => "?",
            }),
        };
        let what = match item.kind {
            Kind::Photo => "",
            Kind::Video => "▶ ",
            Kind::Sound => "♪ ",
        };
        tiles = tiles.child(
            div()
                .id(("library", i))
                .w(px(72.0))
                .flex()
                .flex_col()
                .cursor_grab()
                .child(picture)
                .child(
                    div()
                        .w_full()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_size(px(10.0))
                        .text_color(t::faint())
                        .child(format!("{what}{}", shorten(&item.name, 10))),
                )
                .on_drag(Dragged(item.clone()), |dragged, _, _, cx| {
                    let name = shorten(&dragged.0.name, 24);
                    cx.new(|_| Chip(name))
                }),
        );
    }
    div()
        .flex()
        .flex_col()
        .pb_2()
        .child(head)
        .child(tiles)
        .child(
            div()
                .px_3()
                .pt_1()
                .text_size(px(10.0))
                .text_color(t::faint())
                .child("Drag onto a layer to swap it, onto the canvas to add one."),
        )
}
