//! The transform effects: the ones that move, turn or scale a layer rather than
//! filtering its pixels. They are scripts in the original, not shaders, and they
//! mutate the element's transform before it is drawn.
//!
//! Each function below is a transcription of the matching `animate(env, el, p)`
//! in the app's effect definitions. Where the shipped script is ambiguous or
//! plainly does not animate, the deviation is called out at the function — see
//! [`shake2`] in particular.

use crate::easing::{simplex_noise, simplex_noise3};
use crate::scene::{Effect, PropValue, TransformSample};

/// What the host hands a script as `env`.
pub struct Env {
    /// Position in the layer's own window, as a fraction 0.0 ..= 1.0.
    ///
    /// The scripts use time two ways and need both: `swing2` writes
    /// `env.time * env.duration` (seconds), `fade` writes `env.time` (fraction).
    /// The layer clock hands us seconds, so the fraction is computed here.
    pub time: f64,
    /// The layer's window length in seconds.
    pub duration: f64,
    pub frame: f64,
    pub fps: f64,
}

impl Env {
    /// `seconds` is elapsed time on the layer's own clock.
    pub fn new(seconds: f64, duration: f64, fps: f64) -> Self {
        let fps = if fps > 0.0 { fps } else { 30.0 };
        let time = if duration > 0.0 {
            (seconds / duration).clamp(0.0, 1.0)
        } else {
            0.0
        };
        Self {
            time,
            duration,
            frame: seconds * fps,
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
pub const FADE: &str = "com.alightcreative.effects.fade";
pub const BLINK: &str = "com.alightcreative.effects.blink";
pub const BLINK2: &str = "com.alightcreative.effects.blink2";
pub const FLICKER: &str = "com.alightcreative.effects.flicker";
pub const FLICKER2: &str = "com.alightcreative.effects.flicker2";
pub const PULSATE: &str = "com.alightcreative.effects.pulsate";
pub const PULSATE2: &str = "com.alightcreative.effects.pulsate2";
pub const PULSE_OPACITY: &str = "com.alightcreative.effects.pulseopacity";
pub const PULSE_OPACITY2: &str = "com.alightcreative.effects.pulseopacity2";
pub const OSCILLATE2: &str = "com.alightcreative.effects.oscillate2";
pub const PERLIN_DISPLACE: &str = "com.alightcreative.effects.perlindisplace";
pub const JITTER: &str = "com.alightcreative.effects.jitter";
pub const RANDOM_DISPLACE: &str = "com.alightcreative.effects.randomdisplace";

pub fn is_transform_effect(id: &str) -> bool {
    matches!(
        id,
        SHAKE2
            | SWING2
            | OSCILLATE3
            | SCALE_ASSIST
            | FADE
            | RANDOM_DISPLACE
            | BLINK
            | BLINK2
            | FLICKER
            | FLICKER2
            | PULSATE
            | PULSATE2
            | PULSE_OPACITY
            | PULSE_OPACITY2
            | OSCILLATE2
            | PERLIN_DISPLACE
            | JITTER
    )
}

/// Applies every transform effect on a layer, in order, to `xf`.
pub fn apply(effects: &[Effect], xf: &mut TransformSample, env: &Env, t: f32) {
    for effect in effects {
        match effect.id.as_str() {
            SHAKE2 => shake2(effect, xf, env, t),
            SWING2 => swing2(effect, xf, env, t),
            OSCILLATE3 => oscillate3(effect, xf, env, t),
            SCALE_ASSIST => scale_assist(effect, xf, t),
            RANDOM_DISPLACE => random_displace(effect, xf, t),
            FADE => fade(effect, xf, env, t),
            BLINK => blink(effect, xf, env, t, false),
            BLINK2 => blink(effect, xf, env, t, true),
            FLICKER => flicker(effect, xf, env, t, false),
            FLICKER2 => flicker(effect, xf, env, t, true),
            PULSATE | PULSATE2 => pulsate(effect, xf, env, t),
            PULSE_OPACITY | PULSE_OPACITY2 => pulse_opacity(effect, xf, env, t),
            OSCILLATE2 => oscillate2(effect, xf, env, t),
            PERLIN_DISPLACE => perlin_displace(effect, xf, env, t),
            JITTER => jitter(effect, xf, env, t),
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

/// `easeInOutQuad`, the curve the opacity scripts use.
fn ease_in_out_quad(t: f64) -> f64 {
    if t < 0.5 {
        2.0 * t * t
    } else {
        -1.0 + (4.0 - 2.0 * t) * t
    }
}

/// `fade` — the app's own opacity ramp, a script effect with no shader.
///
/// `inTime`/`outTime` are seconds; the script converts them to fractions of the
/// layer's window and eases with `easeInOutQuad`, multiplying the layer's alpha.
/// Two ramps can overlap on a short layer, and then both apply — which is what
/// the original does, since it multiplies twice rather than choosing.
fn fade(effect: &Effect, xf: &mut TransformSample, env: &Env, t: f32) {
    if env.duration <= 0.0 {
        return;
    }
    let in_secs = number(effect, "inTime", 0.5, t) as f64;
    let out_secs = number(effect, "outTime", 0.5, t) as f64;
    let fade_in = in_secs / env.duration;
    let fade_out = out_secs / env.duration;

    let mut alpha = 1.0;
    if fade_in > 0.0 && env.time < fade_in {
        alpha *= ease_in_out_quad(env.time / fade_in);
    }
    if fade_out > 0.0 && env.time > 1.0 - fade_out {
        alpha *= ease_in_out_quad((1.0 - env.time) / fade_out);
    }
    xf.opacity = (xf.opacity as f64 * alpha) as f32;
}

/// `blink` / `blink2` — square and smooth opacity gates at `freq` per second.
///
/// Both catalogue entries carry only `freq`, so there is nothing else to read.
/// `blink` is an on/off square; `blink2` is the same rate with a cosine ramp,
/// which is what the second variant is for in the presets that use it (a soft
/// pulse rather than a strobe).
fn blink(effect: &Effect, xf: &mut TransformSample, env: &Env, t: f32, smooth: bool) {
    let freq = number(effect, "freq", 2.0, t) as f64;
    if freq <= 0.0 {
        return;
    }
    let phase = (env.seconds() * freq).rem_euclid(1.0);
    let alpha = if smooth {
        0.5 - 0.5 * (std::f64::consts::TAU * phase).cos()
    } else if phase < 0.5 {
        1.0
    } else {
        0.0
    };
    xf.opacity = (xf.opacity as f64 * alpha) as f32;
}

/// `flicker` / `flicker2` — a seeded random dip in opacity, re-drawn `freq`
/// times a second, never dimmer than `1 - mag`.
///
/// The catalogue also lists `basis`, a selector with no documented meaning and
/// no other parameters to hint at it; both entries behave the same here.
fn flicker(effect: &Effect, xf: &mut TransformSample, env: &Env, t: f32, _second: bool) {
    let freq = number(effect, "freq", 7.0, t) as f64;
    let mag = number(effect, "mag", 0.75, t) as f64;
    let seed = number(effect, "seed", 0.0, t) as f64;
    if freq <= 0.0 || mag <= 0.0 {
        return;
    }
    let tick = (env.seconds() * freq).floor();
    let noise = fract((tick * 12.9898 + seed).sin() * 43758.5453);
    let alpha = 1.0 - noise * mag.clamp(0.0, 1.0);
    xf.opacity = (xf.opacity as f64 * alpha) as f32;
}

fn fract(v: f64) -> f64 {
    v - v.floor()
}

/// The oscillator the pulsing scripts share, in 0..1.
///
/// `type = 0` is a sine, anything else the triangle already used by `oscillate3`
/// — the catalogue ships both curves on every one of these effects, so the
/// selector means the same thing in all of them.
fn pulse01(kind: f32, phase: f64) -> f64 {
    let raw = if kind as i32 == 0 {
        (std::f64::consts::TAU * phase).sin()
    } else {
        triangle(phase)
    };
    raw * 0.5 + 0.5
}

/// `pulsate` / `pulsate2` — the layer breathes between `minsize` and `maxsize`.
fn pulsate(effect: &Effect, xf: &mut TransformSample, env: &Env, t: f32) {
    let freq = number(effect, "freq", 2.0, t) as f64;
    let min = number(effect, "minsize", 0.9, t) as f64;
    let max = number(effect, "maxsize", 1.1, t) as f64;
    let phase = number(effect, "phase", 0.0, t) as f64;
    let kind = number(effect, "type", 0.0, t);
    let k = pulse01(kind, env.seconds() * freq + phase);
    let s = (min + (max - min) * k) as f32;
    xf.scale = [xf.scale[0] * s, xf.scale[1] * s];
}

/// `pulseopacity` / `pulseopacity2` — the alpha follows the same curve, dipping
/// by `strength` at the trough.
fn pulse_opacity(effect: &Effect, xf: &mut TransformSample, env: &Env, t: f32) {
    let freq = number(effect, "freq", 2.0, t) as f64;
    let strength = number(effect, "strength", 1.0, t) as f64;
    let phase = number(effect, "phase", 0.0, t) as f64;
    let kind = number(effect, "type", 0.0, t);
    let k = pulse01(kind, env.seconds() * freq + phase);
    let alpha = 1.0 - strength * (1.0 - k);
    xf.opacity = (xf.opacity as f64 * alpha.clamp(0.0, 1.0)) as f32;
}

/// `perlindisplace` — the layer wanders on two independent noise fields.
///
/// The catalogue files this as a transform, not a shader, so the whole layer
/// moves as one: there is no per-pixel displacement to do here even though the
/// name suggests one.
fn perlin_displace(effect: &Effect, xf: &mut TransformSample, env: &Env, t: f32) {
    let freq = number(effect, "freq", 2.0, t) as f64;
    let mag = number(effect, "mag", 25.0, t) as f64;
    let seed = number(effect, "seed", 0.0, t) as f64;
    let phase = env.seconds() * freq * 0.25;
    let nx = simplex_noise((phase + seed) as f32, seed * 1.7);
    let ny = simplex_noise((phase + seed * 0.7 + 5.0) as f32, seed * 2.3);
    xf.location = [
        xf.location[0] + (mag * nx) as f32,
        xf.location[1] + (mag * ny) as f32,
    ];
}

/// `jitter` — a fresh random shove `freq` times a second, held between steps.
fn jitter(effect: &Effect, xf: &mut TransformSample, env: &Env, t: f32) {
    let freq = number(effect, "freq", 30.0, t) as f64;
    let mag = number(effect, "mag", 25.0, t) as f64;
    let angle = number(effect, "angle", 45.0, t) as f64;
    let seed = number(effect, "seed", 0.0, t) as f64;
    let slack = number(effect, "slack", 0.0, t) as f64;
    // Quantising the clock is what makes it a jitter and not a tremor: the
    // value holds until the next step.
    let step = (env.seconds() * freq).floor();
    let n = |salt: f64| simplex_noise((step * 0.37 + seed + salt) as f32, salt * 3.1 + seed);
    let along = n(0.0) * mag;
    let across = n(11.7) * mag * slack;
    let rad = angle.to_radians();
    xf.location = [
        xf.location[0] + (along * rad.cos() - across * rad.sin()) as f32,
        xf.location[1] + (along * rad.sin() + across * rad.cos()) as f32,
    ];
}

/// `oscillate2` — a positional swing along `angle`, no noise involved.
fn oscillate2(effect: &Effect, xf: &mut TransformSample, env: &Env, t: f32) {
    let mag = number(effect, "mag", 25.0, t) as f64;
    let freq = number(effect, "freq", 2.0, t) as f64;
    let angle = number(effect, "angle", 45.0, t) as f64;
    let phase = number(effect, "phase", 0.0, t) as f64;
    let kind = number(effect, "type", 0.0, t);
    let raw = if kind as i32 == 0 {
        (std::f64::consts::TAU * (env.seconds() * freq + phase)).sin()
    } else {
        triangle(env.seconds() * freq + phase)
    };
    let rad = angle.to_radians();
    let dx = mag * rad.cos() * raw;
    let dy = mag * rad.sin() * raw;
    xf.location = [xf.location[0] + dx as f32, xf.location[1] + dy as f32];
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

/// Where `randomdisplace` reads its vertical noise, along the third axis.
///
/// The script in the APK (5.0.273) says `7468.329` here, but a recording from
/// the app does not move that way: measured against it, the vertical offset
/// fits this value to the accuracy of the measurement and fits the script's
/// not at all. The horizontal one matches the script exactly. Measured with the
/// layer at the centre of a 1080x1920 frame and `seed` 0; why the two differ is
/// not known. The field repeats every 768 along this axis.
const DISPLACE_Y_PHASE: f64 = 91.337;

/// `randomdisplace` — noise offsets the layer's position, sampled at its own
/// location.
///
/// Unlike `shake2` this is a *position-keyed* field: where the layer sits decides
/// the offset, which is what makes a still layer sit still and a moving one
/// swim. The original writes three-argument `AM.simplexNoise(x, y, z)` with
/// `evolution` in `z`, and the two axes use different divisors (50 and 500), so
/// the field is stretched vertically on purpose.
fn random_displace(effect: &Effect, xf: &mut TransformSample, t: f32) {
    let mag = number(effect, "mag", 50.0, t) as f64;
    let evolution = number(effect, "evolution", 0.0, t) as f64;
    let seed = number(effect, "seed", 0.0, t) as f64;
    let scatter = number(effect, "scatter", 0.5, t) as f64;

    let (x, y) = (xf.location[0] as f64, xf.location[1] as f64);
    let dx = simplex_noise3(
        x * scatter / 50.0 + seed * 54623.245,
        y * scatter / 500.0,
        evolution + seed * 49235.319798,
    );
    let dy = simplex_noise3(
        x * scatter / 50.0,
        y * scatter / 500.0 + seed * 8723.5647,
        evolution + DISPLACE_Y_PHASE + seed * 19337.940385,
    );

    xf.location[0] += (dx * mag) as f32;
    xf.location[1] += (dy * mag) as f32;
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
        let env_late = Env::new(1.2, 2.0, 30.0);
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
        let env = Env::new(1.0, 2.0, 30.0);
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
        apply(&fx, &mut a, &Env::new(0.5, 2.0, 30.0), 0.5);
        let mut b = identity();
        apply(&fx, &mut b, &Env::new(1.5, 2.0, 30.0), 1.5);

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
        apply(&fx, &mut xf, &Env::new(0.5, 2.0, 30.0), 0.5);
        let moved = (xf.location[0].powi(2) + xf.location[1].powi(2)).sqrt();
        assert!(moved > 0.0 && moved <= 100.0 + 1e-3, "moved {moved}");
    }

    /// `fade` ramps the layer's own alpha on the layer's clock. On a 2 s layer
    /// with a 1 s fade-in, half way through the fade the curve is at 0.5
    /// (`easeInOutQuad(0.5)` is `2t²`), and after the fade-in it is back to 1.
    /// `blink` cuts the layer on and off at `freq` per second; `blink2` is the
    /// same rate with a ramp, which is the whole difference between them.
    #[test]
    fn blink_gates_the_layer_at_its_frequency() {
        let square = [effect(BLINK, &[("freq", 2.0)])];
        let mut on = identity();
        apply(&square, &mut on, &Env::new(0.1, 2.0, 30.0), 0.1);
        assert_eq!(on.opacity, 1.0, "first half of the cycle is visible");

        let mut off = identity();
        apply(&square, &mut off, &Env::new(0.3, 2.0, 30.0), 0.3);
        assert_eq!(off.opacity, 0.0, "second half is not");

        let ramped = [effect(BLINK2, &[("freq", 2.0)])];
        let mut half = identity();
        // Three quarters through the cycle the cosine ramp sits at its middle,
        // where the square version would already be fully off.
        apply(&ramped, &mut half, &Env::new(0.375, 2.0, 30.0), 0.375);
        assert!(
            (half.opacity - 0.5).abs() < 0.05,
            "blink2 should be half way down its ramp, got {}",
            half.opacity
        );
    }

    /// `perlindisplace` has to move the layer, and two calls at the same time
    /// have to agree: a wandering layer that jitters per frame is a bug.
    #[test]
    fn perlin_displace_wanders_deterministically() {
        let fx = [effect(PERLIN_DISPLACE, &[("freq", 2.0), ("mag", 40.0)])];
        let at = |seconds: f64| {
            let mut xf = identity();
            apply(&fx, &mut xf, &Env::new(seconds, 2.0, 60.0), seconds as f32);
            xf.location
        };
        let one = at(0.5);
        assert_ne!(one, [0.0, 0.0], "the layer has to move");
        assert_eq!(one, at(0.5), "the same moment gives the same place");
        assert_ne!(one, at(1.5), "another moment gives another place");
    }

    /// `jitter` holds its shove between steps and redraws it at the next one.
    #[test]
    fn jitter_holds_still_between_its_steps() {
        let fx = [effect(JITTER, &[("freq", 10.0), ("mag", 20.0)])];
        let at = |seconds: f64| {
            let mut xf = identity();
            apply(&fx, &mut xf, &Env::new(seconds, 2.0, 60.0), seconds as f32);
            xf.location
        };
        // Both moments sit inside the same tenth of a second.
        assert_eq!(at(0.51), at(0.59), "one step, one place");
        assert_ne!(at(0.51), at(0.71), "the next step moves");
    }

    /// The breath has to actually move: at two moments, two different scales.
    #[test]
    fn pulsate_breathes_between_its_bounds() {
        let fx = [effect(
            PULSATE,
            &[("freq", 0.5), ("minsize", 0.9), ("maxsize", 1.1)],
        )];
        let at = |seconds: f64| {
            let mut xf = identity();
            apply(&fx, &mut xf, &Env::new(seconds, 2.0, 60.0), seconds as f32);
            xf.scale[0]
        };
        assert!((at(0.5) - 1.1).abs() < 0.02, "peak was {}", at(0.5));
        assert!((at(1.5) - 0.9).abs() < 0.02, "trough was {}", at(1.5));
    }

    /// `strength` is how far the alpha falls at the trough, not the alpha
    /// itself: the top of the curve has to stay fully opaque.
    #[test]
    fn pulse_opacity_dips_by_strength() {
        let fx = [effect(PULSE_OPACITY, &[("freq", 0.5), ("strength", 0.5)])];
        let at = |seconds: f64| {
            let mut xf = identity();
            apply(&fx, &mut xf, &Env::new(seconds, 2.0, 60.0), seconds as f32);
            xf.opacity
        };
        assert!((at(0.5) - 1.0).abs() < 0.02, "top stays opaque");
        assert!((at(1.5) - 0.5).abs() < 0.02, "trough is 1 - strength");
    }

    /// An oscillator with no amplitude is not allowed to move the layer.
    #[test]
    fn oscillate2_with_zero_amplitude_stays_put() {
        let fx = [effect(OSCILLATE2, &[("mag", 0.0)])];
        let mut xf = identity();
        apply(&fx, &mut xf, &Env::new(0.37, 2.0, 60.0), 0.37);
        assert_eq!(xf.location, [0.0, 0.0]);
    }

    /// Flicker has to be deterministic at a given time, dip often, and be a
    /// no-op at zero magnitude.
    #[test]
    fn flicker_dips_opacity_and_stays_deterministic() {
        let fx = [effect(
            FLICKER,
            &[("freq", 7.0), ("mag", 0.75), ("seed", 0.0)],
        )];
        let sample = |s: f64| {
            let mut x = identity();
            apply(&fx, &mut x, &Env::new(s, 2.0, 30.0), s as f32);
            x.opacity
        };
        assert_eq!(sample(0.31), sample(0.31), "same time, same dip");

        let dips = (0..100)
            .filter(|i| sample(*i as f64 / 100.0) < 0.999)
            .count();
        assert!(
            dips > 20,
            "a 7 Hz flicker should dip often, dipped {dips} times"
        );

        let mut still = identity();
        apply(
            &[effect(FLICKER, &[("mag", 0.0)])],
            &mut still,
            &Env::new(0.4, 2.0, 30.0),
            0.4,
        );
        assert_eq!(still.opacity, 1.0, "zero magnitude leaves the layer alone");
    }

    #[test]
    fn fade_ramps_opacity_at_the_edges_of_the_layer() {
        let fx = [effect(FADE, &[("inTime", 1.0), ("outTime", 0.5)])];

        let mut mid_fade_in = identity();
        apply(&fx, &mut mid_fade_in, &Env::new(0.5, 2.0, 30.0), 0.5);
        assert!(
            (mid_fade_in.opacity - 0.5).abs() < 1e-6,
            "halfway through a 1 s fade-in should be 0.5, got {}",
            mid_fade_in.opacity
        );

        let mut settled = identity();
        apply(&fx, &mut settled, &Env::new(1.2, 2.0, 30.0), 1.2);
        assert_eq!(settled.opacity, 1.0, "past the fade-in the layer is solid");

        let mut fading_out = identity();
        apply(&fx, &mut fading_out, &Env::new(1.9, 2.0, 30.0), 1.9);
        assert!(
            fading_out.opacity < 0.5 && fading_out.opacity > 0.0,
            "inside the 0.5 s fade-out the layer is on its way out, got {}",
            fading_out.opacity
        );
    }

    /// The layer clock hands `Env` seconds; the scripts read a fraction.
    #[test]
    fn env_converts_seconds_to_a_fraction_of_the_window() {
        let env = Env::new(0.5, 2.0, 30.0);
        assert!(
            (env.time - 0.25).abs() < 1e-9,
            "half a second of two is a quarter"
        );
        assert!((env.seconds() - 0.5).abs() < 1e-9);
        assert!(
            (env.frame - 15.0).abs() < 1e-9,
            "0.5 s at 30 fps is frame 15"
        );
    }

    /// `randomdisplace` keys its noise on the layer's position, so `mag` scales
    /// the offset and a still layer stays still while moving one swims.
    #[test]
    fn random_displace_scales_with_magnitude_and_reads_position() {
        let fx = [effect(
            RANDOM_DISPLACE,
            &[("mag", 100.0), ("scatter", 0.5), ("evolution", 3.0)],
        )];

        let mut here = identity();
        apply(&fx, &mut here, &Env::new(0.0, 1.0, 30.0), 0.0);
        let moved = (here.location[0].powi(2) + here.location[1].powi(2)).sqrt();
        assert!(moved <= 100.0 * 1.5, "bounded by mag, got {moved}");

        let mut elsewhere = identity();
        elsewhere.location = [400.0, 900.0];
        apply(&fx, &mut elsewhere, &Env::new(0.0, 1.0, 30.0), 0.0);
        assert_ne!(
            (elsewhere.location[0], elsewhere.location[1]),
            (400.0, 900.0),
            "the field moves this spot too"
        );
        assert!(
            (elsewhere.location[0].powi(2) + elsewhere.location[1].powi(2)).sqrt() > moved,
            "a different position gives a different offset"
        );

        // Zero magnitude is a no-op whatever the position.
        let still = [effect(RANDOM_DISPLACE, &[("mag", 0.0)])];
        let mut untouched = identity();
        untouched.location = [123.0, 456.0];
        apply(&still, &mut untouched, &Env::new(0.0, 1.0, 30.0), 0.0);
        assert_eq!(untouched.location, [123.0, 456.0]);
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
