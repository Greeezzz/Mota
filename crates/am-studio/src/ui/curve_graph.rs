//! A small picture of the curve into the key at the playhead: time across,
//! progress up. A curve that overshoots (bounce, elastic) shows the overshoot.

use am_core::Easing;
use gpui::{div, px, Hsla, IntoElement, ParentElement, Styled};

use super::theme as t;

/// How many steps the line is cut into.
const STEPS: usize = 64;

/// The curve at even steps of time, as (time, progress) in 0..=1 for time.
pub fn samples(easing: &Easing) -> Vec<(f32, f32)> {
    (0..=STEPS)
        .map(|i| {
            let time = i as f32 / STEPS as f32;
            let progress = easing.interpolate(time);
            (time, if progress.is_finite() { progress } else { 0.0 })
        })
        .collect()
}

/// The vertical span to draw: at least 0..=1, wider when the curve leaves it.
pub fn span(points: &[(f32, f32)]) -> (f32, f32) {
    let low = points.iter().map(|p| p.1).fold(0.0_f32, f32::min);
    let high = points.iter().map(|p| p.1).fold(1.0_f32, f32::max);
    (low.max(-2.0), high.min(3.0))
}

/// What the curve is called, for the line under the graph.
pub fn name(easing: &Easing) -> &'static str {
    match easing {
        Easing::Linear => "linear",
        Easing::CubicBezier { .. } => "bezier",
        Easing::Step { .. } => "steps",
        Easing::Bounce { .. } => "bounce",
        Easing::Elastic { .. } => "elastic",
        Easing::ElasticStep { .. } => "elastic steps",
        Easing::Cyclic { .. } => "cyclic",
        Easing::Random { .. } => "random",
        Easing::Reversed(_) => "reversed",
    }
}

pub fn render(easing: &Easing) -> gpui::Div {
    let points = samples(easing);
    let (low, high) = span(&points);
    let curve = gpui::canvas(
        |_, _, _| (),
        move |bounds, _, window, _| {
            let pad = 6.0_f32;
            let left = f32::from(bounds.origin.x) + pad;
            let top = f32::from(bounds.origin.y) + pad;
            let width = (f32::from(bounds.size.width) - pad * 2.0).max(1.0);
            let height = (f32::from(bounds.size.height) - pad * 2.0).max(1.0);
            let range = (high - low).max(1.0e-3);
            let at = |time: f32, progress: f32| {
                gpui::point(
                    px(left + time * width),
                    px(top + (1.0 - (progress - low) / range) * height),
                )
            };
            let stroke = |window: &mut gpui::Window,
                          from: gpui::Point<gpui::Pixels>,
                          to: gpui::Point<gpui::Pixels>,
                          color: Hsla| {
                let mut path = gpui::PathBuilder::stroke(px(1.0));
                path.move_to(from);
                path.line_to(to);
                if let Ok(path) = path.build() {
                    window.paint_path(path, color);
                }
            };
            // Where progress is 0 and 1, and the straight line between the keys.
            let faint: Hsla = gpui::rgba(0xFFFFFF22).into();
            stroke(window, at(0.0, 0.0), at(1.0, 0.0), faint);
            stroke(window, at(0.0, 1.0), at(1.0, 1.0), faint);
            stroke(window, at(0.0, 0.0), at(1.0, 1.0), faint);
            let accent: Hsla = gpui::rgb(0x3B82F6).into();
            let mut line = gpui::PathBuilder::stroke(px(2.0));
            for (i, (time, progress)) in points.iter().enumerate() {
                if i == 0 {
                    line.move_to(at(*time, *progress));
                } else {
                    line.line_to(at(*time, *progress));
                }
            }
            if let Ok(path) = line.build() {
                window.paint_path(path, accent);
            }
        },
    )
    .absolute()
    .size_full();
    div()
        .flex()
        .flex_col()
        .gap_1()
        .child(
            div()
                .relative()
                .h(px(72.0))
                .rounded_md()
                .bg(t::elevated())
                .border_1()
                .border_color(t::hairline())
                .child(curve),
        )
        .child(
            div()
                .text_size(px(10.0))
                .text_color(t::faint())
                .child(format!("curve into this key: {}", name(easing))),
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_linear_curve_is_the_diagonal() {
        let points = samples(&Easing::Linear);
        assert_eq!(points.len(), STEPS + 1);
        assert_eq!(points[0], (0.0, 0.0));
        assert!((points[STEPS].1 - 1.0).abs() < 1e-6);
        assert!(points.iter().all(|(t, p)| (t - p).abs() < 1e-6));
        assert_eq!(span(&points), (0.0, 1.0));
    }

    #[test]
    fn an_overshooting_curve_widens_the_span() {
        let back = Easing::CubicBezier {
            p1x: 0.3,
            p1y: 1.8,
            p2x: 0.7,
            p2y: 1.0,
        };
        let (low, high) = span(&samples(&back));
        assert!(low <= 0.0 && high > 1.05, "a back-out curve passes 1: {low} {high}");
        assert_eq!(name(&back), "bezier");
        // A bounce stays inside 0..1 here, and still gets a name and a plain span.
        let bounce = Easing::Bounce {
            first_step_length: 0.5,
            bounciness: 0.6,
        };
        let (low, high) = span(&samples(&bounce));
        assert!(low <= 0.0 && high >= 1.0);
        assert_eq!(name(&bounce), "bounce");
    }

    #[test]
    fn a_nan_in_a_curve_does_not_reach_the_drawing() {
        let odd = Easing::Step {
            step_length: 0.0,
            smoothing: 0.0,
        };
        assert!(samples(&odd).iter().all(|(_, p)| p.is_finite()));
    }
}
