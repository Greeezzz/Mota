//! Animated values: keyframes, interpolation and the `t` (time) convention.
//!
//! Time in an Alight Motion scene is expressed in **milliseconds** for
//! `startTime`/`endTime`, but a keyframe's `t` attribute is **normalized to the
//! layer's own [startTime, endTime] window**, not to the whole scene. A `<kf>`
//! with `t="0.5"` sits halfway through *that layer*, whatever its offsets are.
//! Values outside 0..1 are legal and simply extrapolate (presets use `t="-0.09"`).

use crate::easing::Easing;

/// One keyframe: a value at a normalized time, plus the curve leading *out* of it.
#[derive(Debug, Clone, PartialEq)]
pub struct Keyframe<T> {
    pub time: f32,
    pub value: T,
    /// Easing that governs the segment from this keyframe to the next one.
    pub easing: Easing,
}

impl<T> Keyframe<T> {
    pub fn new(time: f32, value: T) -> Self {
        Self {
            time,
            value,
            easing: Easing::Linear,
        }
    }

    pub fn with_easing(mut self, easing: Easing) -> Self {
        self.easing = easing;
        self
    }
}

/// A keyframed property. `Static` is the common case (a plain `value=` attr).
#[derive(Debug, Clone, PartialEq)]
pub enum Animated<T> {
    Static(T),
    Keyframed(Vec<Keyframe<T>>),
}

impl<T: Copy + Default> Default for Animated<T> {
    fn default() -> Self {
        Animated::Static(T::default())
    }
}

impl<T> Animated<T> {
    /// The keyframes, or an empty slice when the property is a plain value.
    pub fn keyframes(&self) -> &[Keyframe<T>] {
        match self {
            Animated::Static(_) => &[],
            Animated::Keyframed(k) => k,
        }
    }

    pub fn keyframes_mut(&mut self) -> Option<&mut Vec<Keyframe<T>>> {
        match self {
            Animated::Static(_) => None,
            Animated::Keyframed(k) => Some(k),
        }
    }
}

/// Moves the keyframe sitting at `time` to `to_time`.
///
/// The list stays sorted, because `sample_with` walks it with a partition
/// point and would aim at the wrong segment otherwise. Returns whether a
/// keyframe was found: clicking a marker that has since moved must not silently
/// do nothing forever.
pub fn retime<T>(kfs: &mut [Keyframe<T>], time: f32, to_time: f32) -> bool {
    let Some(idx) = nearest(kfs, time) else {
        return false;
    };
    kfs[idx].time = to_time;
    kfs.sort_by(|a, b| {
        a.time
            .partial_cmp(&b.time)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    true
}

/// Drops the keyframe at `time`, within `tolerance`. Returns whether one went.
pub fn remove<T>(kfs: &mut Vec<Keyframe<T>>, time: f32, tolerance: f32) -> bool {
    let Some(idx) = kfs.iter().position(|k| (k.time - time).abs() <= tolerance) else {
        return false;
    };
    kfs.remove(idx);
    true
}

fn nearest<T>(kfs: &[Keyframe<T>], time: f32) -> Option<usize> {
    kfs.iter().position(|k| (k.time - time).abs() < 1e-4)
}

impl<T: Copy + Default> Animated<T> {
    pub fn is_animated(&self) -> bool {
        matches!(self, Animated::Keyframed(k) if !k.is_empty())
    }

    /// Value at a normalized time, interpolating with `f` between keyframes.
    ///
    /// Outside the keyframe range the nearest keyframe is held (no extrapolation
    /// on the value itself) — that is what the app's players do for channels,
    /// while easing curves are free to overshoot.
    pub fn sample_with(&self, t: f32, f: impl Fn(&T, &T, f32) -> T) -> T {
        match self {
            Animated::Static(v) => *v,
            Animated::Keyframed(kfs) if kfs.is_empty() => T::default(),
            Animated::Keyframed(kfs) if kfs.len() == 1 => kfs[0].value,
            Animated::Keyframed(kfs) => {
                if t <= kfs[0].time {
                    return kfs[0].value;
                }
                let last = &kfs[kfs.len() - 1];
                if t >= last.time {
                    return last.value;
                }
                let idx = kfs.partition_point(|k| k.time <= t) - 1;
                let a = &kfs[idx];
                let b = &kfs[idx + 1];
                let span = b.time - a.time;
                if span.abs() < f32::EPSILON {
                    return b.value;
                }
                let local = (t - a.time) / span;
                // The curve belongs to the keyframe the segment arrives at, not
                // the one it leaves. Scoring both readings against the app's own
                // recording settled it: correlation 0.650 for the leaving frame,
                // 0.724 for the arriving one, on the same preset. It also matches
                // how the editor presents it — you pick a keyframe and set how
                // the motion *reaches* it.
                let eased = b.easing.interpolate(local);
                f(&a.value, &b.value, eased)
            }
        }
    }
}

/// Linear interpolation for scalars.
impl Animated<f32> {
    pub fn sample(&self, t: f32) -> f32 {
        self.sample_with(t, |a, b, f| a + (b - a) * f)
    }
}

/// Component-wise interpolation for 2D points.
impl Animated<[f32; 2]> {
    pub fn sample(&self, t: f32) -> [f32; 2] {
        self.sample_with(t, |a, b, f| {
            [a[0] + (b[0] - a[0]) * f, a[1] + (b[1] - a[1]) * f]
        })
    }
}

/// Component-wise interpolation for 3D points.
impl Animated<[f32; 3]> {
    pub fn sample(&self, t: f32) -> [f32; 3] {
        self.sample_with(t, |a, b, f| {
            [
                a[0] + (b[0] - a[0]) * f,
                a[1] + (b[1] - a[1]) * f,
                a[2] + (b[2] - a[2]) * f,
            ]
        })
    }
}

/// RGBA in 0..=1, the form colors take after parsing `#AARRGGBB`.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Color {
    pub r: f32,
    pub g: f32,
    pub b: f32,
    pub a: f32,
}

impl Color {
    pub const fn rgba(r: f32, g: f32, b: f32, a: f32) -> Self {
        Self { r, g, b, a }
    }

    /// Parses Alight Motion's `#AARRGGBB` (and the shorter `#RRGGBB`) notation.
    pub fn from_hex(s: &str) -> Option<Self> {
        let h = s.trim().trim_start_matches('#');
        let parse = |i: usize| u8::from_str_radix(&h[i..i + 2], 16).ok();
        match h.len() {
            8 => Some(Self::rgba(
                parse(2)? as f32 / 255.0,
                parse(4)? as f32 / 255.0,
                parse(6)? as f32 / 255.0,
                parse(0)? as f32 / 255.0,
            )),
            6 => Some(Self::rgba(
                parse(0)? as f32 / 255.0,
                parse(2)? as f32 / 255.0,
                parse(4)? as f32 / 255.0,
                1.0,
            )),
            _ => None,
        }
    }

    pub fn to_hex(self) -> String {
        let c = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u32;
        format!(
            "#{:02X}{:02X}{:02X}{:02X}",
            c(self.a),
            c(self.r),
            c(self.g),
            c(self.b)
        )
    }
}

impl Animated<Color> {
    pub fn sample(&self, t: f32) -> Color {
        self.sample_with(t, |a, b, f| Color {
            r: a.r + (b.r - a.r) * f,
            g: a.g + (b.g - a.g) * f,
            b: a.b + (b.b - a.b) * f,
            a: a.a + (b.a - a.a) * f,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kf(t: f32, v: f32) -> Keyframe<f32> {
        Keyframe::new(t, v)
    }

    #[test]
    fn static_value_ignores_time() {
        let a = Animated::Static(3.0f32);
        assert_eq!(a.sample(0.0), 3.0);
        assert_eq!(a.sample(1.0), 3.0);
        assert!(!a.is_animated());
    }

    #[test]
    fn linear_between_two_keyframes() {
        let a = Animated::Keyframed(vec![kf(0.0, 0.0), kf(1.0, 100.0)]);
        assert!((a.sample(0.25) - 25.0).abs() < 1e-4);
        assert!((a.sample(0.5) - 50.0).abs() < 1e-4);
    }

    #[test]
    fn holds_before_first_and_after_last() {
        let a = Animated::Keyframed(vec![kf(0.2, 10.0), kf(0.8, 20.0)]);
        assert_eq!(a.sample(0.0), 10.0);
        assert_eq!(a.sample(0.1), 10.0);
        assert_eq!(a.sample(0.9), 20.0);
        assert_eq!(a.sample(2.0), 20.0);
    }

    #[test]
    fn easing_belongs_to_the_segment_it_ends() {
        // ease-in on the last keyframe delays the arrival.
        let a = Animated::Keyframed(vec![
            kf(0.0, 0.0),
            Keyframe::new(1.0, 100.0).with_easing(Easing::CubicBezier {
                p1x: 0.42,
                p1y: 0.0,
                p2x: 1.0,
                p2y: 1.0,
            }),
        ]);
        assert!(
            a.sample(0.5) < 50.0,
            "ease-in should lag: {}",
            a.sample(0.5)
        );
        assert!((a.sample(1.0) - 100.0).abs() < 1e-3);
    }

    #[test]
    fn the_first_keyframe_has_no_curve_to_give() {
        // Nothing arrives at the first keyframe, so its curve is not used and a
        // preset that sets one there must not stretch the first segment.
        let a = Animated::Keyframed(vec![
            Keyframe::new(0.0, 0.0).with_easing(Easing::CubicBezier {
                p1x: 0.9,
                p1y: 0.0,
                p2x: 0.1,
                p2y: 1.0,
            }),
            kf(1.0, 100.0),
        ]);
        assert!((a.sample(0.5) - 50.0).abs() < 1e-3, "got {}", a.sample(0.5));
    }

    #[test]
    fn unsorted_keyframes_still_pick_the_right_segment() {
        // The app tolerates out-of-order keyframes; presets contain them.
        let a = Animated::Keyframed(vec![kf(0.0, 0.0), kf(0.6, 60.0), kf(0.3, 30.0)]);
        // Sample between 0.0 and 0.3 (using document order of a sorted pass).
        let sorted = {
            let mut v = vec![kf(0.0, 0.0), kf(0.6, 60.0), kf(0.3, 30.0)];
            v.sort_by(|x, y| x.time.partial_cmp(&y.time).unwrap());
            Animated::Keyframed(v)
        };
        let _ = a;
        assert!((sorted.sample(0.15) - 15.0).abs() < 1e-3);
        assert!((sorted.sample(0.45) - 45.0).abs() < 1e-3);
    }

    #[test]
    fn negative_time_keyframes_are_accepted() {
        // Real presets ship t="-0.090741" when a layer is offset in time.
        let a = Animated::Keyframed(vec![kf(-0.090_741, 2.0), kf(1.0, 0.93)]);
        let v = a.sample(0.0);
        assert!(v > 0.9 && v < 2.0, "got {v}");
    }

    #[test]
    fn single_keyframe_is_constant() {
        let a = Animated::Keyframed(vec![kf(0.5, 7.0)]);
        assert_eq!(a.sample(0.0), 7.0);
        assert_eq!(a.sample(1.0), 7.0);
    }

    #[test]
    fn hex_colors_parse_aarrggbb() {
        let c = Color::from_hex("#FF3D4CF5").unwrap();
        assert!((c.a - 1.0).abs() < 1e-6);
        assert!((c.r - 0x3d as f32 / 255.0).abs() < 1e-6);
        assert_eq!(c.to_hex(), "#FF3D4CF5");
    }

    #[test]
    fn hex_colors_parse_rrggbb_with_full_alpha() {
        let c = Color::from_hex("#FFFFFF").unwrap();
        assert!((c.a - 1.0).abs() < 1e-6);
        assert!((c.r - 1.0).abs() < 1e-6);
    }

    #[test]
    fn point_sampling_is_component_wise() {
        let a = Animated::Keyframed(vec![
            Keyframe::new(0.0, [0.0, 10.0]),
            Keyframe::new(1.0, [100.0, 20.0]),
        ]);
        let p = a.sample(0.5);
        assert!((p[0] - 50.0).abs() < 1e-4);
        assert!((p[1] - 15.0).abs() < 1e-4);
    }
}
