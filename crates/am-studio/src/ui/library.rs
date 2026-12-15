//! The left panel, and the places its files can be dropped.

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

/// Which shelf the left panel is showing.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub(crate) enum Shelf {
    #[default]
    Photos,
    Videos,
    Sounds,
    /// What this project lets a person swap.
    Project,
}

const SHELVES: [(Shelf, &str, &str); 4] = [
    (Shelf::Photos, "media", "Photos"),
    (Shelf::Videos, "video", "Videos"),
    (Shelf::Sounds, "sound", "Sounds"),
    (Shelf::Project, "swap", "Media and text in this project"),
];

const TILE: f32 = 88.0;

/// The left panel: the library by kind, and this project's own slots.
pub(super) fn panel(player: &Player, cx: &mut Context<Player>) -> gpui::Div {
    let mut tabs = div().px_2().py_2().flex_shrink_0().flex().justify_between();
    for (shelf, mark, said) in SHELVES {
        let on = player.shelf == shelf;
        tabs = tabs.child(
            div()
                .id(("shelf", shelf as usize))
                .size(px(42.0))
                .flex()
                .items_center()
                .justify_center()
                .rounded_lg()
                .bg(if on { t::elevated() } else { t::panel() })
                .hover(|st| st.bg(t::elevated()))
                .child(
                    icons::glyph(mark, if on { t::accent() } else { t::faint() }).size(px(20.0)),
                )
                .tooltip(icons::tip(said))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.shelf = shelf;
                    cx.notify();
                })),
        );
    }
    let body = match player.shelf {
        Shelf::Photos => tiles(player, Kind::Photo, cx),
        Shelf::Videos => tiles(player, Kind::Video, cx),
        Shelf::Sounds => tiles(player, Kind::Sound, cx),
        Shelf::Project => swaps(player, cx),
    };
    div()
        .w(px(212.0))
        .flex_shrink_0()
        .flex()
        .flex_col()
        .bg(t::panel())
        .border_r_1()
        .border_color(t::border())
        .child(tabs)
        .child(body)
}

/// The library's files of one kind, and the button that adds to them.
fn tiles(player: &Player, kind: Kind, cx: &mut Context<Player>) -> gpui::Div {
    let mut grid = div()
        .id("library")
        .flex_1()
        .min_h_0()
        .overflow_y_scroll()
        .px_3()
        .pb_2()
        .flex()
        .flex_wrap()
        .content_start()
        .gap_2();
    let library = player.library.iter().enumerate();
    for (i, item) in library.filter(|(_, item)| item.kind == kind) {
        let mut picture = div()
            .w(px(TILE))
            .h(px(TILE - 16.0))
            .flex()
            .items_center()
            .justify_center()
            .overflow_hidden()
            .rounded_lg()
            .bg(t::elevated());
        picture = match player.library_thumbs.get(&item.path) {
            Some(Some(thumb)) => picture.child(
                gpui::img(thumb.clone())
                    .size_full()
                    .object_fit(gpui::ObjectFit::Cover),
            ),
            _ => picture.child(
                icons::glyph(
                    match kind {
                        Kind::Sound => "sound",
                        Kind::Video => "video",
                        Kind::Photo => "media",
                    },
                    t::muted(),
                )
                .size(px(24.0)),
            ),
        };
        let used = item.clone();
        grid = grid.child(
            div()
                .id(("library", i))
                .w(px(TILE))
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
                        .child(shorten(&item.name, 14)),
                )
                .tooltip(icons::tip(if kind == Kind::Sound {
                    "Use as the song"
                } else {
                    "Drag onto a layer, or press to fill the selected ones"
                }))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.use_item(&used);
                    cx.notify();
                }))
                .on_drag(Dragged(item.clone()), |dragged, _, _, cx| {
                    let name = shorten(&dragged.0.name, 24);
                    cx.new(|_| Chip(name))
                }),
        );
    }
    grid = grid.child(
        div()
            .id("library-add")
            .w(px(TILE))
            .h(px(TILE - 16.0))
            .flex()
            .items_center()
            .justify_center()
            .rounded_lg()
            .border_1()
            .border_dashed()
            .border_color(t::faint())
            .hover(|st| st.bg(t::elevated()))
            .child(icons::glyph("plus", t::muted()).size(px(22.0)))
            .tooltip(icons::tip("Add photos, videos or sounds"))
            .on_click(cx.listener(|this, _, _, cx| {
                this.begin_add_to_library();
                cx.notify();
            })),
    );
    div().flex_1().min_h_0().flex().flex_col().child(grid)
}

/// What this project lets a person swap: its media and its words.
fn swaps(player: &Player, cx: &mut Context<Player>) -> gpui::Div {
    use crate::slots::SlotKind;
    let mut list = div()
        .id("media-list")
        .flex_1()
        .min_h_0()
        .overflow_y_scroll();
    let Some(loaded) = &player.loaded else {
        return div().flex_1().min_h_0().flex().flex_col().child(list);
    };

    let media = crate::slots::media_slots(&loaded.scene, &loaded.media);
    list = list.child(super::inspector::section(&format!("IN THIS PROJECT  {}", media.len())));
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
        let drop_on = Target::Slot(uri.clone());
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
        list = list.child(droppable(row, drop_on, cx));
    }

    let texts = crate::slots::text_slots(&loaded.scene);
    list = list.child(super::inspector::section(&format!("TEXT  {}", texts.len())));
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
