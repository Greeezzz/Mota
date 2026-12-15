//! The text effects: the ones that change what a text layer says.
//!
//! These are not pixel effects and never were — the original marks them
//! `[text]` and they run before layout, which is why a counter changes the
//! width of its line and a scramble does not blur anything. Keeping them here,
//! next to the scene, means the renderers only ever see a finished string.

use crate::scene::{Effect, Layer};

/// Which text effect an id names, if any.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TextKind {
    Counter,
    Timecode,
    TimeQuant,
    TextRand,
}

/// The ids, written out once. A prefix match would be wrong here: `textrand`
/// and `texttransform` share one, and so do `counter` and `contour`.
pub fn kind_of(id: &str) -> Option<TextKind> {
    match id {
        "com.alightcreative.effects.counter" => Some(TextKind::Counter),
        "com.alightcreative.effects.timecode" => Some(TextKind::Timecode),
        "com.alightcreative.effects.timequant" => Some(TextKind::TimeQuant),
        "com.alightcreative.effects.textrand" => Some(TextKind::TextRand),
        _ => None,
    }
}

/// A deterministic hash, so the same seed and index give the same glyph on
/// every frame and every machine.
fn hash(a: u32, b: u32) -> u32 {
    let mut h = a.wrapping_mul(0x9E37_79B9) ^ b.wrapping_mul(0x85EB_CA6B);
    h ^= h >> 15;
    h = h.wrapping_mul(0x2545_F491);
    h ^ (h >> 13)
}

fn scramble_charset(which: f32) -> &'static [u8] {
    // 0 letters and digits, 1 capitals, 2 digits only, 3 symbols.
    match which.round() as i32 {
        1 => b"ABCDEFGHIJKLMNOPQRSTUVWXYZ",
        2 => b"0123456789",
        3 => b"#$%&*+=?@/<>",
        _ => b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789",
    }
}

/// `mm:ss:ff` with optional frames, the way a timecode reads.
fn timecode(seconds: f64, frames: bool) -> String {
    let s = seconds.max(0.0);
    let total = s.floor() as u64;
    let (h, m, sec) = (total / 3600, (total % 3600) / 60, total % 60);
    if frames {
        let f = ((s - s.floor()) * 30.0).floor() as u64;
        if h > 0 {
            format!("{h}:{m:02}:{sec:02}:{f:02}")
        } else {
            format!("{m:02}:{sec:02}:{f:02}")
        }
    } else if h > 0 {
        format!("{h}:{m:02}:{sec:02}")
    } else {
        format!("{m:02}:{sec:02}")
    }
}

/// The number a counter shows: the layer's own clock, scaled and offset.
fn counter_value(local: f32, offset: f32, scale: f32) -> String {
    let v = offset + local * scale;
    if scale.fract() == 0.0 && offset.fract() == 0.0 {
        format!("{}", v.round() as i64)
    } else {
        format!("{v:.2}")
    }
}

/// Rewrites `base` for the effects on `layer` at `local` seconds into it.
///
/// `scene` is the absolute time, which is what an absolute timecode reads; the
/// counter and a relative timecode read the layer's own clock.
pub fn content_of(layer: &Layer, base: &str, local: f32, scene: f64) -> String {
    // `timequant` runs first: it is a statement about *when* the text updates,
    // so everything below sees the quantised clock.
    let mut t = local;
    for effect in &layer.effects {
        if kind_of(&effect.id) == Some(TextKind::TimeQuant) {
            let steps = effect
                .float_at("stepsPerSecond", t)
                .unwrap_or(5.0)
                .max(0.01);
            t = (t * steps).floor() / steps;
        }
    }

    let mut out = base.to_string();
    for effect in &layer.effects {
        let Some(kind) = kind_of(&effect.id) else {
            continue;
        };
        out = match kind {
            TextKind::TimeQuant => out,
            TextKind::Counter => counter_value(
                t,
                effect.float_at("offset", t).unwrap_or(0.0),
                effect.float_at("scale", t).unwrap_or(1.0),
            ),
            TextKind::Timecode => {
                let rel = effect.float_at("rel", t).unwrap_or(0.0) > 0.5;
                let frames = effect.float_at("frames", t).unwrap_or(1.0) > 0.5;
                timecode(if rel { t as f64 } else { scene }, frames)
            }
            TextKind::TextRand => {
                let amount = effect.float_at("amount", t).unwrap_or(0.0).clamp(0.0, 1.0);
                let evo = effect.float_at("evo", t).unwrap_or(1.0).max(0.0);
                let seed = effect.float_at("seed", t).unwrap_or(0.0) as u32;
                let charset = scramble_charset(effect.float_at("charset", t).unwrap_or(0.0));
                let keep_space = effect.float_at("preserveSpace", t).unwrap_or(1.0) > 0.5;
                // One scramble per `evo` steps: the step count is what the
                // characters flicker at, not the frame rate.
                let step = if evo > 0.0 {
                    (t * evo).floor() as u32
                } else {
                    0
                };
                out.chars()
                    .enumerate()
                    .map(|(i, c)| {
                        if keep_space && c.is_whitespace() {
                            return c;
                        }
                        let h = hash(seed ^ step, i as u32);
                        let pick = (h % 1000) as f32 / 1000.0;
                        if pick >= amount {
                            return c;
                        }
                        charset[(h / 1000) as usize % charset.len()] as char
                    })
                    .collect()
            }
        };
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::keyframe::Animated;
    use crate::scene::{Layer, LayerKind, PropValue, Transform};

    fn layer_with(id: &str, params: &[(&str, f32)]) -> Layer {
        let mut layer = Layer {
            parent: None,
            id: 1,
            label: String::new(),
            start_time: 0,
            end_time: 10_000,
            in_time: 0,
            speed: 1.0,
            kind: LayerKind::Text(Default::default()),
            shape_ref: None,
            corner_radius: None,
            shape_size: None,
            path: None,
            transform: Transform::default(),
            fill: Default::default(),
            blend: Default::default(),
            effects: Vec::new(),
            children: Vec::new(),
            hidden: false,
            volume: 1.0,
            muted: false,
            clipping_mask: false,
            edges: Vec::new(),
        };
        layer.effects.push(Effect {
            id: id.to_string(),
            locally_applied: true,
            properties: params
                .iter()
                .map(|(name, value)| (name.to_string(), PropValue::Float(Animated::Static(*value))))
                .collect(),
        });
        layer
    }

    #[test]
    fn a_counter_counts_on_the_layers_own_clock() {
        let layer = layer_with("com.alightcreative.effects.counter", &[("scale", 2.0)]);
        assert_eq!(content_of(&layer, "x", 0.0, 0.0), "0");
        assert_eq!(content_of(&layer, "x", 1.5, 0.0), "3");
    }

    #[test]
    fn a_timecode_reads_minutes_and_frames() {
        let layer = layer_with("com.alightcreative.effects.timecode", &[("rel", 1.0)]);
        assert_eq!(content_of(&layer, "x", 65.5, 3.0), "01:05:15");
    }

    #[test]
    fn a_scramble_keeps_spaces_and_is_stable_within_a_step() {
        let layer = layer_with(
            "com.alightcreative.effects.textrand",
            &[("amount", 1.0), ("evo", 1.0), ("seed", 7.0)],
        );
        let a = content_of(&layer, "ab cd", 0.2, 0.0);
        let b = content_of(&layer, "ab cd", 0.4, 0.0);
        let c = content_of(&layer, "ab cd", 1.2, 0.0);
        assert_eq!(a, b, "same step, same scramble");
        assert_ne!(a, c, "the next step rescrambles");
        assert_eq!(a.chars().count(), 5);
        assert_eq!(a.chars().nth(2), Some(' '));
    }

    #[test]
    fn a_time_quant_holds_the_text_between_steps() {
        let mut counter = layer_with("com.alightcreative.effects.counter", &[("scale", 10.0)]);
        let quant = layer_with(
            "com.alightcreative.effects.timequant",
            &[("stepsPerSecond", 2.0)],
        );
        counter.effects.extend(quant.effects);
        assert_eq!(content_of(&counter, "x", 0.2, 0.0), "0");
        assert_eq!(content_of(&counter, "x", 0.7, 0.0), "5");
    }
}
