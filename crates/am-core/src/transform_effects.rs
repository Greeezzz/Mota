//! The transform effects: the ones that move, turn or scale a layer rather than
//! filtering its pixels. They are scripts in the original, not shaders, and they
//! mutate the element's transform before it is drawn.
//!
//! Each function below is a transcription of the matching `animate(env, el, p)`
//! in the app's effect definitions. Where the shipped script is ambiguous or
//! plainly does not animate, the deviation is called out at the function — see
//! [`shake2`] in particular.

use crate::easing::simplex_noise;
use crate::scene::{Effect, PropValue, TransformSample};

/// What the host hands a script as `env`.
pub struct Env {
    /// Position in the layer's own window, 0.0 ..= 1.0.
    pub time: f64,
    /// The layer's window length in seconds.
    pub duration: f64,
    pub frame: f64,
    pub fps: f64,
}

impl Env {
    pub fn new(time: f64, duration: f64, fps: f64) -> Self {
        let fps = if fps > 0.0 { fps } else { 30.0 };
        Self {
            time,
            duration,
            frame: time * duration * fps,
            fps,
        }
    }

    /// Seconds elapsed inside the layer's window.
    fn seconds(&self) -> f64 {
        self.frame / self.fps
    }
}

pub const SHAKE2: &str = "com.alightcreative.effects.shake2";
pub const SWING2: &str = "com.alightcreative.effects.swing2";
pub const OSCILLATE3: &str = "com.alightcreative.effects.oscillate3";
pub const SCALE_ASSIST: &str = "com.alightcreative.effects.scaleassist";

pub fn is_transform_effect(id: &str) -> bool {
    matches!(id, SHAKE2 | SWING2 | OSCILLATE3 | SCALE_ASSIST)
}

/// Applies every transform effect on a layer, in order, to `xf`.
pub fn apply(effects: &[Effect], xf: &mut TransformSample, env: &Env, t: f32) {
    for effect in effects {
        match effect.id.as_str() {
            SHAKE2 => shake2(effect, xf, env, t),
            SWING2 => swing2(effect, xf, env, t),
            OSCILLATE3 => oscillate3(effect, xf, env, t),
            SCALE_ASSIST => scale_assist(effect, xf, t),
            _ => {}
        }
    }
}

fn number(effect: &Effect, name: &str, default: f32, t: f32) -> f32 {
    match effect.prop(name) {
        Some(PropValue::Float(_) | PropValue::Int(_)) => effect
            .prop(name)
            .map(|p| p.as_float_at(t))
            .unwrap_or(default),
        _ => default,
    }
}

/// A bipolar triangle wave, used by the `type = 1` variants instead of sine.
///
/// Aligned so `triangle(0) == 0` and it rises from there, and with a period of
/// 1 in its argument, which is what the scripts assume when they pass half the
/// phase they pass to `sin` (`sin(x*pi)` and `triangle(x/2)` share a period).
fn triangle(x: f64) -> f64 {
    (std::f64::consts::TAU * x).sin().asin() * 2.0 / std::f64::consts::PI
}

/// `shake2` — noise-driven positional wobble.
///
/// The shipped script computes `absTimeSeconds = env.frame / env.fps` and then
/// never uses it, so as written the offset is a constant: the noise input is
/// `evolution + freq`, both of which are fixed numbers.
///
/// Its predecessor `shake` does `evolution = evolution + absTimeSeconds * speed`,
/// and `freq` here is declared with `type="hz"`. So the time term was dropped by
/// accident. We multiply by it, which is the only reading under which the effect
/// animates at all.
fn shake2(effect: &Effect, xf: &mut TransformSample, env: &Env, t: f32) {
    let mag = number(effect, "mag", 50.0, t) as f64;
    let freq = number(effect, "freq", 2.0, t) as f64;
    let evolution_param = number(effect, "evolution", 0.0, t) as f64;
    let seed = number(effect, "seed", 0.0, t) as f64;
    let angle = number(effect, "angle", 45.0, t) as f64;
    let slack = number(effect, "slack", 0.25, t) as f64;

    let evolution = evolution_param + env.seconds() * freq;

    let a = angle * std::f64::consts::PI / 180.0;
    let (s, c) = a.sin_cos();

    let dx = simplex_noise(evolution as f32, seed * 49235.319_798) * mag;
    let dy = simplex_noise((evolution + 7468.329) as f32, seed * 19337.940_385) * mag * slack;

    let rx = dx * c - dy * s;
    let ry = dx * s + dy * c;

    xf.location[0] += rx as f32;
    xf.location[1] += ry as f32;
}

/// `swing2` — rocks the layer between two angles.
///
/// Same missing time term as [`shake2`]: the script writes
/// `sin((freq + phase) * pi)` with `freq` in Hz. `oscillate` (v1) does
/// `sin(t * duration * freq * pi)`, so we animate the same way.
fn swing2(effect: &Effect, xf: &mut TransformSample, env: &Env, t: f32) {
    let freq = number(effect, "freq", 2.0, t) as f64;
    let a1 = number(effect, "a1", -30.0, t) as f64;
    let a2 = number(effect, "a2", 30.0, t) as f64;
    let phase = number(effect, "phase", 0.0, t) as f64;
    let kind = number(effect, "type", 0.0, t);

    let cycles = env.time * env.duration * freq + phase;
    let m = if kind == 0.0 {
        (cycles * std::f64::consts::PI).sin()
    } else {
        triangle(cycles / 2.0)
    };

    xf.rotation += ((a2 - a1) * ((m + 1.0) / 2.0) + a1) as f32;
}

/// `oscillate3` — shakes along an angle, or pushes along z.
fn oscillate3(effect: &Effect, xf: &mut TransformSample, env: &Env, t: f32) {
    let angle = number(effect, "angle", 45.0, t) as f64;
    let freq = number(effect, "freq", 2.0, t) as f64;
    let mag = number(effect, "mag", 25.0, t) as f64;
    let phase = number(effect, "phase", 0.0, t) as f64;
    let direction = number(effect, "direction", 0.0, t);
    let kind = number(effect, "type", 0.0, t);

    let a = (90.0 - angle) * std::f64::consts::PI / 180.0;
    let mut dx = a.sin();
    let mut dy = a.cos();

    let cycles = env.time * env.duration * freq * 2.0 + phase * 2.0;
    let m = if kind == 0.0 {
        (cycles * std::f64::consts::PI).sin()
    } else {
        triangle(cycles / 2.0 + phase)
    };

    if direction == 1.0 {
        // Push towards the viewer: no 2D equivalent yet, so nothing to do.
        return;
    }

    dx *= mag * m;
    dy *= mag * m;
    xf.location[0] += dx as f32;
    xf.location[1] += dy as f32;

    if direction == 2.0 {
        // The script also drives z with a quarter-cycle offset; z is not part of
        // the 2D preview yet, so only the planar part is applied.
    }
}

/// `scaleassist` — a straight multiplier, no time involved. Exact.
fn scale_assist(effect: &Effect, xf: &mut TransformSample, t: f32) {
    let scale = number(effect, "scale", 1.0, t);
    let damp = number(effect, "damp", 1.0, t);
    let axis = number(effect, "axis", 3.0, t);

    match axis as i32 {
        0 => xf.scale[0] *= scale,
        1 => xf.scale[1] *= scale,
        2 => {
            xf.scale[0] *= scale;
            xf.scale[1] *= scale * damp;
        }
        3 => {
            xf.scale[0] *= scale;
            xf.scale[1] *= 1.0 - (scale - 1.0) * damp;
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::keyframe::Animated;

    fn effect(id: &str, props: &[(&str, f32)]) -> Effect {
        Effect {
            id: id.to_string(),
            locally_applied: true,
            properties: props
                .iter()
                .map(|(k, v)| (k.to_string(), PropValue::Float(Animated::Static(*v))))
                .collect(),
        }
    }

    fn identity() -> TransformSample {
        TransformSample {
            location: [0.0, 0.0],
            scale: [1.0, 1.0],
            rotation: 0.0,
            anchor: [0.0, 0.0],
            opacity: 1.0,
            skew: 0.0,
            z: 0.0,
        }
    }

    #[test]
    fn scale_assist_multiplies_both_axes() {
        let mut xf = identity();
        let env = Env::new(0.0, 1.0, 30.0);
        apply(
            &[effect(
                SCALE_ASSIST,
                &[("scale", 2.0), ("axis", 3.0), ("damp", 1.0)],
            )],
            &mut xf,
            &env,
            0.0,
        );
        assert!((xf.scale[0] - 2.0).abs() < 1e-6);
        assert!((xf.scale[1] - 0.0).abs() < 1e-6);
    }

    #[test]
    fn scale_assist_axis_0_is_x_only() {
        let mut xf = identity();
        let env = Env::new(0.0, 1.0, 30.0);
        apply(
            &[effect(SCALE_ASSIST, &[("scale", 3.0), ("axis", 0.0)])],
            &mut xf,
            &env,
            0.0,
        );
        assert!((xf.scale[0] - 3.0).abs() < 1e-6);
        assert!((xf.scale[1] - 1.0).abs() < 1e-6);
    }

    #[test]
    fn shake_moves_over_time() {
        let env_early = Env::new(0.0, 2.0, 30.0);
        let env_late = Env::new(0.6, 2.0, 30.0);
        let fx = [effect(SHAKE2, &[("mag", 80.0), ("freq", 2.0)])];

        let mut a = identity();
        apply(&fx, &mut a, &env_early, 0.0);
        let mut b = identity();
        apply(&fx, &mut b, &env_late, 0.6);

        assert_ne!(
            a.location, b.location,
            "shake must not be a constant offset"
        );

        // Within the amplitude, allowing for the slack on the second axis.
        assert!(a.location[0].abs() <= 80.0 + 1e-3);
        assert!(a.location[1].abs() <= 80.0 * 0.25 + 1e-3);
    }

    #[test]
    fn shake_with_zero_magnitude_does_nothing() {
        let mut xf = identity();
        let env = Env::new(0.5, 2.0, 30.0);
        apply(&[effect(SHAKE2, &[("mag", 0.0)])], &mut xf, &env, 0.5);
        assert_eq!(xf.location, [0.0, 0.0]);
    }

    #[test]
    fn swing_rotates_between_the_two_angles_and_animates() {
        let fx = [effect(
            SWING2,
            &[("freq", 1.0), ("a1", -30.0), ("a2", 30.0), ("phase", 0.0)],
        )];
        let mut a = identity();
        apply(&fx, &mut a, &Env::new(0.25, 2.0, 30.0), 0.25);
        let mut b = identity();
        apply(&fx, &mut b, &Env::new(0.75, 2.0, 30.0), 0.75);

        assert_ne!(a.rotation, b.rotation, "swing must animate");
        // The mapping is (a2-a1)*((m+1)/2) + a1, so it never leaves [a1, a2].
        for xf in [a, b] {
            assert!(
                (-30.0..=30.0).contains(&xf.rotation),
                "rotation {} outside the swing range",
                xf.rotation
            );
        }
    }

    #[test]
    fn oscillate3_magnitude_scales_the_offset() {
        let fx = [effect(
            OSCILLATE3,
            &[("mag", 100.0), ("freq", 1.0), ("angle", 0.0)],
        )];
        let mut xf = identity();
        apply(&fx, &mut xf, &Env::new(0.25, 2.0, 30.0), 0.25);
        let moved = (xf.location[0].powi(2) + xf.location[1].powi(2)).sqrt();
        assert!(moved > 0.0 && moved <= 100.0 + 1e-3, "moved {moved}");
    }

    #[test]
    fn unknown_effects_are_ignored() {
        let mut xf = identity();
        apply(
            &[effect(
                "com.alightcreative.effects.gaussianblur",
                &[("strength", 2.0)],
            )],
            &mut xf,
            &Env::new(0.5, 1.0, 30.0),
            0.5,
        );
        assert_eq!(xf.location, [0.0, 0.0]);
        assert_eq!(xf.scale, [1.0, 1.0]);
        assert_eq!(xf.rotation, 0.0);
    }

    #[test]
    fn triangle_wave_is_aligned_and_bounded() {
        assert!(triangle(0.0).abs() < 1e-9);
        for i in 0..40 {
            let v = triangle(i as f64 / 20.0);
            assert!((-1.0..=1.0).contains(&v), "triangle out of range: {v}");
        }
        // Symmetric about zero over a full period.
        let sum: f64 = (0..1000).map(|i| triangle(i as f64 / 1000.0)).sum();
        assert!(sum.abs() < 1.0, "triangle is not balanced: {sum}");
    }
}
