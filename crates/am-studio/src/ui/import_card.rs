//! The card that says an import is under way: a link being fetched, then the
//! file being read in. It moves, so a wait does not look like a hang, and each
//! step ticks off when it is done.

use std::time::Duration;

use gpui::{div, prelude::*, px, InteractiveElement};

use super::icons;
use super::theme as t;
use crate::project::{ImportStep, Importing};
use crate::Player;

/// "812 KB", "12.3 MB".
fn size(bytes: u64) -> String {
    let b = bytes as f64;
    if b < 1024.0 {
        format!("{bytes} B")
    } else if b < 1024.0 * 1024.0 {
        format!("{:.0} KB", b / 1024.0)
    } else {
        format!("{:.1} MB", b / (1024.0 * 1024.0))
    }
}

fn secs(d: Duration) -> String {
    format!("{:.1}s", d.as_secs_f32())
}

/// A bar with a chip sliding along it, for work whose length nobody knows.
fn sliding(ms: u128) -> gpui::Div {
    let phase = (ms % 1300) as f32 / 1300.0;
    div()
        .relative()
        .h(px(4.0))
        .w_full()
        .overflow_hidden()
        .rounded_full()
        .bg(t::hairline())
        .child(
            div()
                .absolute()
                .top(px(0.0))
                .h_full()
                .w(gpui::relative(0.3))
                .left(gpui::relative(phase * 1.3 - 0.3))
                .rounded_full()
                .bg(t::accent_fill()),
        )
}

/// One step: its mark, its name, and what to say about it.
fn step_row(name: &'static str, state: Step, detail: String, ms: u128) -> gpui::Div {
    let mark = match state {
        Step::Done => icons::glyph("check", t::accent()).into_any_element(),
        Step::Active => {
            // A dot that breathes.
            let pulse = 0.55 + 0.45 * ((ms as f32 / 260.0).sin() * 0.5 + 0.5);
            div()
                .size(px(8.0))
                .rounded_full()
                .bg(t::accent().opacity(pulse))
                .into_any_element()
        }
        Step::Waiting => div()
            .size(px(8.0))
            .rounded_full()
            .border_1()
            .border_color(t::faint())
            .into_any_element(),
    };
    let colour = match state {
        Step::Waiting => t::faint(),
        _ => t::text(),
    };
    div()
        .flex()
        .items_center()
        .gap_3()
        .child(div().w(px(16.0)).flex().justify_center().child(mark))
        .child(div().w(px(70.0)).text_xs().text_color(colour).child(name))
        .child(
            div()
                .flex_1()
                .text_xs()
                .font_family(t::MONO)
                .text_color(if state == Step::Active { t::muted() } else { t::faint() })
                .child(detail),
        )
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Step {
    Waiting,
    Active,
    Done,
}

pub fn render(player: &Player) -> gpui::Stateful<gpui::Div> {
    let Some(import) = &player.importing else {
        return div().id("importing-none");
    };
    card(import)
}

fn card(import: &Importing) -> gpui::Stateful<gpui::Div> {
    let ms = import.started.elapsed().as_millis();
    let from_link = import.file.is_some() || import.downloaded.is_some();

    let mut rows = div().flex().flex_col().gap_2();
    if from_link {
        let (state, detail) = match (import.step, import.downloaded) {
            (ImportStep::Download, _) => {
                let got = import
                    .file
                    .as_ref()
                    .and_then(|f| std::fs::metadata(f).ok())
                    .map_or(0, |m| m.len());
                let text = if got == 0 {
                    format!("connecting  {}", secs(import.step_started.elapsed()))
                } else {
                    format!("{}  {}", size(got), secs(import.step_started.elapsed()))
                };
                (Step::Active, text)
            }
            (_, Some((bytes, took))) => (Step::Done, format!("{} in {}", size(bytes), secs(took))),
            _ => (Step::Done, "done".into()),
        };
        rows = rows.child(step_row("Download", state, detail, ms));
    }
    let (state, detail) = match import.step {
        ImportStep::Download => (Step::Waiting, "waiting".to_string()),
        ImportStep::Open => (
            Step::Active,
            format!("reading the project  {}", secs(import.step_started.elapsed())),
        ),
    };
    rows = rows.child(step_row("Open", state, detail, ms));

    let title = match import.step {
        ImportStep::Download => "DOWNLOADING",
        ImportStep::Open => "OPENING",
    };
    div()
        .id("import-card")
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
        .child(
            div()
                .w(px(420.0))
                .flex()
                .flex_col()
                .gap_3()
                .p_4()
                .bg(t::panel())
                .border_1()
                .border_color(t::border())
                .child(div().text_xs().text_color(t::muted()).child(title))
                .child(
                    div()
                        .text_xs()
                        .font_family(t::MONO)
                        .text_color(t::text())
                        .overflow_hidden()
                        .child(import.label.clone()),
                )
                .child(sliding(ms))
                .child(rows),
        )
}
