//! Easing curves, reimplemented to match Alight Motion's runtime.
//!
//! Every variant here was derived from the app's own `Easing` classes
//! (`com.alightcreative.app.motion.easing.*`) so that a preset imported from
//! Alight Motion animates with the same curve, not merely a similar one.
//!
//! The serialized form is what appears in the `e=` attribute of a `<kf>`:
//!
//! ```text
//! linear
//! cubicBezier 0.42 0.0 0.58 1.0
//! step 0.25 0.5
//! bounce 0.5 0.6
//! elastic 0.25 1.0 0.5 1.0
//! elasticStep 0.25 1.0
//! cyclic 0.2857143 0.0 0.5 0.0 0.0
//! random 1.0 0.5 0.0 0.5 0.5 0.0
//! local <inner>          (imported-only marker, strip it)
//! reverse <inner>        (plays the inner curve backwards)
//! ```

/// A keyframe easing curve.
#[derive(Debug, Clone, PartialEq)]
pub enum Easing {
    Linear,
    CubicBezier {
        p1x: f32,
        p1y: f32,
        p2x: f32,
        p2y: f32,
    },
    Step {
        step_length: f32,
        smoothing: f32,
    },
    Bounce {
        first_step_length: f32,
        bounciness: f32,
    },
    Elastic {
        step_length: f32,
        attack: f32,
        decay: f32,
        magnitude: f32,
    },
    ElasticStep {
        step_length: f32,
        magnitude: f32,
    },
    Cyclic {
        step_length: f32,
        sharpness: f32,
        skew: f32,
        decay: f32,
        reserved: f32,
    },
    Random {
        frequency: f32,
        magnitude: f32,
        seed: f32,
        attenuation: f32,
        warp: f32,
        tilt: f32,
    },
    Reversed(Box<Easing>),
}

impl Default for Easing {
    fn default() -> Self {
        Easing::Linear
    }
}

impl Easing {
    /// `Easing#interpolate`: maps a normalized 0..=1 time to a 0..=1 progress.
    ///
    /// The result is *not* clamped — bounce, elastic and random curves
    /// deliberately overshoot past 0 and 1.
    pub fn interpolate(&self, t: f32) -> f32 {
        match self {
            Easing::Linear => t,
            Easing::CubicBezier { p1x, p1y, p2x, p2y } => cubic_bezier(*p1x, *p1y, *p2x, *p2y, t),
            Easing::Step {
                step_length,
                smoothing,
            } => {
                let len = *step_length;
                if len <= 0.0 {
                    return t;
                }
                let rem = t % len;
                (t - rem) + smoothstep(len - smoothing * len, len, rem) * len
            }
            Easing::Bounce {
                first_step_length,
                bounciness,
            } => bounce(*first_step_length, *bounciness, t),
            Easing::Elastic {
                step_length,
                attack,
                decay,
                magnitude,
            } => {
                // NOTE: `attack` is stored but the reference implementation's
                // public `interpolate` ignores it and calls the plain curve.
                let _ = attack;
                elastic(*step_length, *decay, *magnitude, t)
            }
            Easing::ElasticStep {
                step_length,
                magnitude,
            } => elastic_step(*step_length, *magnitude, t),
            Easing::Cyclic {
                step_length,
                sharpness,
                skew,
                decay,
                reserved,
            } => {
                let _ = reserved;
                cyclic(*step_length, *sharpness, *skew, *decay, t)
            }
            Easing::Random {
                frequency,
                magnitude,
                seed,
                attenuation,
                warp,
                tilt,
            } => random(*frequency, *magnitude, *seed, *attenuation, *warp, *tilt, t),
            // The same curve run from the other end, so it still goes 0 to 1.
            Easing::Reversed(inner) => 1.0 - inner.interpolate(1.0 - t),
        }
    }

    /// Parses the `e="..."` attribute of a keyframe.
    ///
    /// Unknown curves fall back to `Linear` so an imported preset still plays
    /// instead of failing outright.
    pub fn from_serialized(s: &str) -> Easing {
        let s = s.trim();
        let mut parts = s.split_whitespace();
        let Some(head) = parts.next() else {
            return Easing::Linear;
        };
        let rest: Vec<&str> = parts.collect();
        let f = |i: usize| -> f32 { rest.get(i).and_then(|v| v.parse().ok()).unwrap_or(0.0) };
        match head {
            "cubicBezier" if rest.len() >= 4 => Easing::CubicBezier {
                p1x: f(0),
                p1y: f(1),
                p2x: f(2),
                p2y: f(3),
            },
            "step" if rest.len() >= 2 => Easing::Step {
                step_length: f(0),
                smoothing: f(1),
            },
            "bounce" if rest.len() >= 2 => Easing::Bounce {
                first_step_length: f(0),
                bounciness: f(1),
            },
            "elastic" if rest.len() >= 4 => Easing::Elastic {
                step_length: f(0),
                attack: f(1),
                decay: f(2),
                magnitude: f(3),
            },
            "elasticStep" if rest.len() >= 2 => Easing::ElasticStep {
                step_length: f(0),
                magnitude: f(1),
            },
            "cyclic" if rest.len() >= 5 => Easing::Cyclic {
                step_length: f(0),
                sharpness: f(1),
                skew: f(2),
                decay: f(3),
                reserved: f(4),
            },
            "random" if rest.len() >= 6 => Easing::Random {
                frequency: f(0),
                magnitude: f(1),
                seed: f(2),
                attenuation: f(3),
                warp: f(4),
                tilt: f(5),
            },
            "reverse" => Easing::Reversed(Box::new(Easing::from_serialized(&rest.join(" ")))),
            "local" => Easing::from_serialized(&rest.join(" ")),
            "linear" => Easing::Linear,
            _ => Easing::Linear,
        }
    }

    pub fn to_serialized(&self) -> String {
        match self {
            Easing::Linear => "linear".to_string(),
            Easing::CubicBezier { p1x, p1y, p2x, p2y } => {
                format!(
                    "cubicBezier {} {} {} {}",
                    fnum(*p1x),
                    fnum(*p1y),
                    fnum(*p2x),
                    fnum(*p2y)
                )
            }
            Easing::Step {
                step_length,
                smoothing,
            } => {
                format!("step {} {}", fnum(*step_length), fnum(*smoothing))
            }
            Easing::Bounce {
                first_step_length,
                bounciness,
            } => {
                format!("bounce {} {}", fnum(*first_step_length), fnum(*bounciness))
            }
            Easing::Elastic {
                step_length,
                attack,
                decay,
                magnitude,
            } => format!(
                "elastic {} {} {} {}",
                fnum(*step_length),
                fnum(*attack),
                fnum(*decay),
                fnum(*magnitude)
            ),
            Easing::ElasticStep {
                step_length,
                magnitude,
            } => {
                format!("elasticStep {} {}", fnum(*step_length), fnum(*magnitude))
            }
            Easing::Cyclic {
                step_length,
                sharpness,
                skew,
                decay,
                reserved,
            } => format!(
                "cyclic {} {} {} {} {}",
                fnum(*step_length),
                fnum(*sharpness),
                fnum(*skew),
                fnum(*decay),
                fnum(*reserved)
            ),
            Easing::Random {
                frequency,
                magnitude,
                seed,
                attenuation,
                warp,
                tilt,
            } => format!(
                "random {} {} {} {} {} {}",
                fnum(*frequency),
                fnum(*magnitude),
                fnum(*seed),
                fnum(*attenuation),
                fnum(*warp),
                fnum(*tilt)
            ),
            Easing::Reversed(inner) => format!("reverse {}", inner.to_serialized()),
        }
    }
}

fn smoothstep(edge0: f32, edge1: f32, x: f32) -> f32 {
    if (edge1 - edge0).abs() < f32::EPSILON {
        return if x < edge0 { 0.0 } else { 1.0 };
    }
    let t = ((x - edge0) / (edge1 - edge0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// Formats a float the way the app writes it: always with a decimal point, so
/// `to_serialized` round-trips its own output.
fn fnum(v: f32) -> String {
    if v.fract() == 0.0 && v.abs() < 1e9 {
        format!("{v:.1}")
    } else {
        format!("{v}")
    }
}

// ---------------------------------------------------------------- cubic bezier

fn bezier_a(a1: f32, a2: f32) -> f32 {
    1.0 - a2 * 3.0 + a1 * 3.0
}
fn bezier_b(a1: f32, a2: f32) -> f32 {
    a2 * 3.0 - a1 * 6.0
}
fn bezier_c(a1: f32) -> f32 {
    a1 * 3.0
}
fn calc_bezier(t: f32, a1: f32, a2: f32) -> f32 {
    ((bezier_a(a1, a2) * t + bezier_b(a1, a2)) * t + bezier_c(a1)) * t
}
fn slope(t: f32, a1: f32, a2: f32) -> f32 {
    bezier_a(a1, a2) * 3.0 * t * t + bezier_b(a1, a2) * 2.0 * t + bezier_c(a1)
}

/// Newton-Raphson solve of x(t) = target, matching the app's iteration budget.
fn t_for_x(p1x: f32, p2x: f32, target: f32) -> f32 {
    let x1 = p1x.min(0.95);
    let x2 = p2x.max(0.05);
    let iterations = if target < 0.05 || target > 0.95 {
        24
    } else {
        8
    };
    let mut t = target;
    let mut prev_slope = 1000.0f32;
    for i in 0..=iterations {
        let s = slope(t, x1, x2);
        if s == 0.0 {
            return t;
        }
        if i > 2 && (s - prev_slope).abs() < 0.01 / iterations.max(1) as f32 {
            return t;
        }
        t -= (calc_bezier(t, x1, x2) - target) / s;
        prev_slope = s;
    }
    t
}

pub fn cubic_bezier(p1x: f32, p1y: f32, p2x: f32, p2y: f32, t: f32) -> f32 {
    // A curve whose handles sit on the diagonal is the identity.
    if (p1x - p1y).abs() < f32::EPSILON && (p2x - p2y).abs() < f32::EPSILON {
        return t;
    }
    if t >= 0.0 {
        calc_bezier(t_for_x(p1x, p2x, t), p1y, p2y)
    } else {
        // Negative time: extrapolate with the initial slope, like the app does.
        let d = calc_bezier(t_for_x(p1x, p2x, 0.01), p1y, p2y) - calc_bezier(0.0, p1y, p2y);
        t * (d / 0.01)
    }
}

// --------------------------------------------------------------------- bounce

fn bounce(first_step_length: f32, bounciness: f32, t: f32) -> f32 {
    let mut step = first_step_length;
    if step == 0.0 {
        return 1.0;
    }
    let shifted = t + step / 2.0;
    let mut start = 0.0f32;
    let mut amplitude = 1.0f32;
    loop {
        let end = start + step;
        if shifted <= end {
            let third = step / 3.0 + start;
            if third > first_step_length / 2.0 + 1.0
                || (step < 0.1 && end > first_step_length / 2.0 + 1.0)
            {
                return 1.0;
            }
            let local = ((shifted - start) / step - 0.5) * 2.0;
            return local.abs().powi(2) * amplitude + (1.0 - amplitude);
        }
        step *= bounciness;
        amplitude *= bounciness;
        if amplitude < 0.005 {
            return 1.0;
        }
        start = end;
    }
}

// -------------------------------------------------------------------- elastic

fn basic_elastic_ease(step_length: f32, decay: f32, t: f32) -> f32 {
    let len = step_length.max(0.01);
    let cos = (std::f32::consts::PI * t / len).cos();
    let base = (1.0 - t.max(0.005)).max(0.0);
    cos * base.powf(decay * decay * 15.0 + 1.0).abs()
}

fn elastic(step_length: f32, decay: f32, magnitude: f32, t: f32) -> f32 {
    let len = step_length.max(0.01);
    if t >= len {
        return 1.0 - basic_elastic_ease(len, decay, t) * magnitude;
    }
    let attack_mix = (1.0 - (std::f32::consts::PI * t / len).cos()) / 2.0;
    let a = attack_mix * (1.0 - basic_elastic_ease(len, decay, len) * magnitude);
    let b = 1.0 - basic_elastic_ease(len, decay, t) * magnitude;
    lerp(a, b, (t / len).powi(3))
}

fn elastic_step(step_length: f32, magnitude: f32, t: f32) -> f32 {
    if t < step_length {
        return 0.0;
    }
    let inner = Easing::Elastic {
        step_length: 0.5 - 0.45 * magnitude,
        attack: 1.0,
        decay: 1.0 - magnitude * 0.5,
        magnitude: (1.0 - magnitude) * 0.5 + 0.5,
    };
    let len = step_length;
    let rem = t % len;
    (t - rem) + len * (inner.interpolate(rem / len) - 1.0)
}

// --------------------------------------------------------------------- cyclic

fn cyclic(step_length: f32, sharpness: f32, skew: f32, decay: f32, t: f32) -> f32 {
    let len = step_length.max(0.001);
    let pct_in_step = (t % len) / len;

    let skew_interp = {
        let mut half = 0.5f32;
        if pct_in_step < skew {
            half = 0.5 * pct_in_step / skew;
        } else if pct_in_step > skew {
            half = 0.5 + ((pct_in_step - skew) / (1.0 - skew)) / 2.0;
        }
        (t - pct_in_step * len) + len * half
    };

    let cos_interp = 1.0 - (((skew_interp / len) * std::f32::consts::PI * 2.0).cos() + 1.0) / 2.0;
    let saw_interp = 1.0 - ((skew_interp % len) / len - 0.5).abs() * 2.0;

    let mut mix = lerp(cos_interp, saw_interp, sharpness);

    let step_start = t - (t % len);
    if len / 4.0 + step_start > 1.0 {
        mix = 0.0;
    } else if len / 2.0 + step_start < 1.0
        && step_start + len * 3.0 / 4.0 > 1.0
        && pct_in_step > skew
    {
        mix = 1.0;
    }

    mix * (1.0 - t * decay) + t * decay
}

// --------------------------------------------------------------------- random

#[allow(clippy::too_many_arguments)]
fn random(
    frequency: f32,
    magnitude: f32,
    seed: f32,
    attenuation: f32,
    warp: f32,
    tilt: f32,
    t: f32,
) -> f32 {
    let amp = 1.0 - (1.0 - magnitude).abs();
    let centered = t * 2.0 - 1.0;
    let falloff = 1.0 - centered.abs().powi(3);
    let noise = falloff
        * (simplex_noise(frequency * 30.0 * t, (seed * 10.0) as f64) as f32
            + simplex_noise(frequency * 60.0 * t, seed as f64 * 10.0 + 23453.234534) as f32 * 0.5)
        * amp;

    let att = (attenuation - 0.5).abs() * 2.0;
    let att_mix = if attenuation > 0.5 {
        lerp(1.0, 1.0 - t, att)
    } else if attenuation < 0.5 {
        lerp(1.0, t, att)
    } else {
        1.0
    };

    let warp_amount = (warp - 0.5).abs() * 2.0;
    let warped = if warp < 0.5 {
        t.powf(warp_amount * 5.0 + 1.0)
    } else if warp > 0.5 {
        1.0 - (1.0 - t).powf(warp_amount * 5.0 + 1.0)
    } else {
        t
    };

    lerp(warped, 1.0 - warped, tilt) + noise * att_mix * att_mix
}

fn lerp(a: f32, b: f32, f: f32) -> f32 {
    a * (1.0 - f) + b * f
}

/// Ken Perlin's permutation, the table Alight Motion's noise is seeded with.
#[rustfmt::skip]
const PERM: [u8; 256] = [
    151, 160, 137, 91, 90, 15, 131, 13, 201, 95, 96, 53, 194, 233, 7, 225,
    140, 36, 103, 30, 69, 142, 8, 99, 37, 240, 21, 10, 23, 190, 6, 148,
    247, 120, 234, 75, 0, 26, 197, 62, 94, 252, 219, 203, 117, 35, 11, 32,
    57, 177, 33, 88, 237, 149, 56, 87, 174, 20, 125, 136, 171, 168, 68, 175,
    74, 165, 71, 134, 139, 48, 27, 166, 77, 146, 158, 231, 83, 111, 229, 122,
    60, 211, 133, 230, 220, 105, 92, 41, 55, 46, 245, 40, 244, 102, 143, 54,
    65, 25, 63, 161, 1, 216, 80, 73, 209, 76, 132, 187, 208, 89, 18, 169,
    200, 196, 135, 130, 116, 188, 159, 86, 164, 100, 109, 198, 173, 186, 3, 64,
    52, 217, 226, 250, 124, 123, 5, 202, 38, 147, 118, 126, 255, 82, 85, 212,
    207, 206, 59, 227, 47, 16, 58, 17, 182, 189, 28, 42, 223, 183, 170, 213,
    119, 248, 152, 2, 44, 154, 163, 70, 221, 153, 101, 155, 167, 43, 172, 9,
    129, 22, 39, 253, 19, 98, 108, 110, 79, 113, 224, 232, 178, 185, 112, 104,
    218, 246, 97, 228, 251, 34, 242, 193, 238, 210, 144, 12, 191, 179, 162, 241,
    81, 51, 145, 235, 249, 14, 239, 107, 49, 192, 214, 31, 181, 199, 106, 157,
    184, 84, 204, 176, 115, 121, 50, 45, 127, 4, 150, 254, 138, 236, 205, 93,
    222, 114, 67, 29, 24, 72, 243, 141, 128, 195, 78, 66, 215, 61, 156, 180,
];

/// The twelve edge midpoints of a cube: the classic 3D gradient set. The 2D
/// noise uses the first two components of the same list.
const GRAD: [(f64, f64, f64); 12] = [
    (1.0, 1.0, 0.0),
    (-1.0, 1.0, 0.0),
    (1.0, -1.0, 0.0),
    (-1.0, -1.0, 0.0),
    (1.0, 0.0, 1.0),
    (-1.0, 0.0, 1.0),
    (1.0, 0.0, -1.0),
    (-1.0, 0.0, -1.0),
    (0.0, 1.0, 1.0),
    (0.0, -1.0, 1.0),
    (0.0, 1.0, -1.0),
    (0.0, -1.0, -1.0),
];

fn perm(i: i64) -> i64 {
    i64::from(PERM[(i & 255) as usize])
}

fn gradient(hash: i64) -> (f64, f64, f64) {
    GRAD[(perm(hash) % 12) as usize]
}

/// 2D simplex noise, matching `AM.simplexNoise(x, y)`.
///
/// Presets drive shakes with it, so it has to be the app's own field and not
/// merely a smooth one: Stefan Gustavson's public domain formulation over
/// Perlin's permutation, which is what the app's `SimplexNoiseKt` computes.
pub fn simplex_noise(x: f32, y: f64) -> f64 {
    const F2: f64 = 0.366_025_403_784_438_6;
    const G2: f64 = 0.211_324_865_405_187_1;
    let x = f64::from(x);
    let s = (x + y) * F2;
    let i = (x + s).floor();
    let j = (y + s).floor();
    let t = (i + j) * G2;
    let x0 = x - (i - t);
    let y0 = y - (j - t);
    let (i1, j1) = if x0 > y0 { (1, 0) } else { (0, 1) };
    let (ii, jj) = (i as i64, j as i64);

    let corner = |dx: f64, dy: f64, oi: i64, oj: i64| -> f64 {
        let u = 0.5 - dx * dx - dy * dy;
        if u < 0.0 {
            return 0.0;
        }
        let (gx, gy, _) = gradient(ii + oi + perm(jj + oj));
        u * u * u * u * (gx * dx + gy * dy)
    };

    70.0 * (corner(x0, y0, 0, 0)
        + corner(x0 - f64::from(i1) + G2, y0 - f64::from(j1) + G2, i1.into(), j1.into())
        + corner(x0 - 1.0 + 2.0 * G2, y0 - 1.0 + 2.0 * G2, 1, 1))
}

/// 3D simplex noise, the form `randomdisplace` calls: it animates through the
/// third argument. Same formulation and table as [`simplex_noise`].
pub fn simplex_noise3(x: f64, y: f64, z: f64) -> f64 {
    const F3: f64 = 1.0 / 3.0;
    const G3: f64 = 1.0 / 6.0;
    let s = (x + y + z) * F3;
    let i = (x + s).floor();
    let j = (y + s).floor();
    let k = (z + s).floor();
    let t = (i + j + k) * G3;
    let x0 = x - (i - t);
    let y0 = y - (j - t);
    let z0 = z - (k - t);

    // Which of the six tetrahedra of the cell this point is in.
    let ((i1, j1, k1), (i2, j2, k2)) = if x0 >= y0 {
        if y0 >= z0 {
            ((1, 0, 0), (1, 1, 0))
        } else if x0 >= z0 {
            ((1, 0, 0), (1, 0, 1))
        } else {
            ((0, 0, 1), (1, 0, 1))
        }
    } else if y0 < z0 {
        ((0, 0, 1), (0, 1, 1))
    } else if x0 < z0 {
        ((0, 1, 0), (0, 1, 1))
    } else {
        ((0, 1, 0), (1, 1, 0))
    };
    let (ii, jj, kk) = (i as i64, j as i64, k as i64);

    // `steps` is how many skews back from the cell origin the corner is.
    let corner = |oi: i64, oj: i64, ok: i64, steps: f64| -> f64 {
        let dx = x0 - oi as f64 + steps * G3;
        let dy = y0 - oj as f64 + steps * G3;
        let dz = z0 - ok as f64 + steps * G3;
        let u = 0.6 - dx * dx - dy * dy - dz * dz;
        if u < 0.0 {
            return 0.0;
        }
        let (gx, gy, gz) = gradient(ii + oi + perm(jj + oj + perm(kk + ok)));
        u * u * u * u * (gx * dx + gy * dy + gz * dz)
    };

    32.0 * (corner(0, 0, 0, 0.0)
        + corner(i1, j1, k1, 1.0)
        + corner(i2, j2, k2, 2.0)
        + corner(1, 1, 1, 3.0))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `randomdisplace` animates through its third argument, so the noise has to
    /// care about it — a 2D version folds it away and the effect freezes.
    #[test]
    fn simplex_noise3_moves_in_all_three_axes() {
        // Not half-integers: on a lattice vertex simplex noise is exactly zero,
        // so a test built from them compares 0 with 0 and passes for the wrong
        // reason.
        let base = simplex_noise3(1.3, 2.7, 3.1);
        assert!(
            (simplex_noise3(3.9, 2.7, 3.1) - base).abs() > 1e-3,
            "x matters"
        );
        assert!(
            (simplex_noise3(1.3, 6.1, 3.1) - base).abs() > 1e-3,
            "y matters"
        );
        assert!(
            (simplex_noise3(1.3, 2.7, 7.4) - base).abs() > 1e-3,
            "z matters"
        );
        assert_eq!(simplex_noise3(1.3, 2.7, 3.1), base, "deterministic");
        assert!(base.abs() <= 1.05, "in range, got {base}");
    }

    #[test]
    fn linear_is_identity() {
        assert_eq!(Easing::Linear.interpolate(0.37), 0.37);
    }

    #[test]
    fn diagonal_bezier_is_identity() {
        // The app short-circuits p1x==p1y && p2x==p2y to a straight line.
        let e = Easing::CubicBezier {
            p1x: 0.3,
            p1y: 0.3,
            p2x: 0.7,
            p2y: 0.7,
        };
        assert!((e.interpolate(0.42) - 0.42).abs() < 1e-5);
    }

    #[test]
    fn bezier_endpoints_are_exact() {
        let e = Easing::CubicBezier {
            p1x: 0.42,
            p1y: 0.0,
            p2x: 0.58,
            p2y: 1.0,
        };
        assert!(e.interpolate(0.0).abs() < 1e-4);
        assert!((e.interpolate(1.0) - 1.0).abs() < 1e-4);
    }

    #[test]
    fn bezier_is_monotonic_and_centered() {
        let e = Easing::CubicBezier {
            p1x: 0.42,
            p1y: 0.0,
            p2x: 0.58,
            p2y: 1.0,
        };
        let mid = e.interpolate(0.5);
        assert!((mid - 0.5).abs() < 1e-3, "ease-in-out midpoint was {mid}");
        let mut prev = -1.0;
        for i in 0..=100 {
            let v = e.interpolate(i as f32 / 100.0);
            assert!(v >= prev - 1e-6, "not monotonic at {i}: {v} < {prev}");
            prev = v;
        }
    }

    #[test]
    fn ease_in_starts_flat() {
        let e = Easing::CubicBezier {
            p1x: 0.42,
            p1y: 0.0,
            p2x: 1.0,
            p2y: 1.0,
        };
        assert!(e.interpolate(0.1) < 0.1, "ease-in should lag early");
    }

    #[test]
    fn step_holds_then_jumps() {
        let e = Easing::Step {
            step_length: 0.25,
            smoothing: 0.0,
        };
        assert!(e.interpolate(0.10).abs() < 1e-6);
        assert!((e.interpolate(0.30) - 0.25).abs() < 1e-6);
        assert!((e.interpolate(0.90) - 0.75).abs() < 1e-6);
    }

    #[test]
    fn bounce_stays_in_range_and_lands_on_one() {
        let e = Easing::Bounce {
            first_step_length: 0.5,
            bounciness: 0.6,
        };
        assert!((e.interpolate(1.0) - 1.0).abs() < 1e-3);
        for i in 0..=100 {
            let v = e.interpolate(i as f32 / 100.0);
            assert!((-0.05..=1.05).contains(&v), "bounce out of range: {v}");
        }
    }

    #[test]
    fn elastic_settles_at_one() {
        let e = Easing::Elastic {
            step_length: 0.25,
            attack: 1.0,
            decay: 0.5,
            magnitude: 1.0,
        };
        assert!(
            (e.interpolate(1.0) - 1.0).abs() < 1e-2,
            "elastic end = {}",
            e.interpolate(1.0)
        );
    }

    #[test]
    fn reversed_is_the_curve_from_the_other_end() {
        let inner = Easing::from_serialized("elastic 0.5 1.0 0.0 1.0");
        let rev = Easing::from_serialized("reverse elastic 0.5 1.0 0.0 1.0");
        assert!(rev.interpolate(0.0).abs() < 1e-2, "{}", rev.interpolate(0.0));
        assert!((rev.interpolate(1.0) - 1.0).abs() < 1e-2);
        for i in 0..=20 {
            let t = i as f32 / 20.0;
            assert!((rev.interpolate(t) - (1.0 - inner.interpolate(1.0 - t))).abs() < 1e-6);
        }
    }

    #[test]
    fn round_trips_serialized_forms() {
        let samples = [
            "linear",
            "cubicBezier 0.5558544 0.0 1.0 1.0",
            "step 0.25 0.5",
            "bounce 0.5 0.6",
            "elastic 0.25 1.0 0.5 1.0",
            "elasticStep 0.25 1.0",
            "cyclic 0.2857143 0.0 0.5 0.0 0.0",
            "random 1.0 0.5 0.0 0.5 0.5 0.0",
        ];
        for s in samples {
            let e = Easing::from_serialized(s);
            assert_eq!(e.to_serialized(), s, "round trip failed for {s}");
        }
    }

    #[test]
    fn local_and_reverse_prefixes_are_handled() {
        let e = Easing::from_serialized("local cubicBezier 0.42 0.0 0.58 1.0");
        assert!(matches!(e, Easing::CubicBezier { .. }));
        let r = Easing::from_serialized("reverse linear");
        assert!(matches!(r, Easing::Reversed(_)));
    }

    #[test]
    fn unknown_curve_degrades_to_linear() {
        assert_eq!(Easing::from_serialized("warpdrive 1 2 3"), Easing::Linear);
        assert_eq!(Easing::from_serialized(""), Easing::Linear);
    }
}
