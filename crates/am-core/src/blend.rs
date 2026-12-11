//! Layer blend modes.
//!
//! The format names them on the layer itself (`blending="screen"`), and the
//! catalogue of 25 matches the standard Photoshop set. All of them run on
//! straight (non-premultiplied) colour and treat the backdrop as opaque, which
//! is what the app's canvas is once the background colour is painted.

/// The blend named by a layer's `blending` attribute.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Blend {
    #[default]
    Normal,
    Darken,
    Multiply,
    Colorburn,
    Linearburn,
    Darkercolor,
    Lighten,
    Screen,
    Colordodge,
    Lineardodge,
    Lightercolor,
    Overlay,
    Softlight,
    /// `softoverlay`: a gentler overlay than the hard one, in the catalogue under
    /// its own name.
    Softoverlay,
    Hardlight,
    Vividlight,
    Linearlight,
    Pinlight,
    Diff,
    Exclusion,
    Subtract,
    Divide,
    Hue,
    Saturation,
    Color,
    Luminance,
    /// `exclude`: the layer erases what is beneath it instead of painting over
    /// it. This is the mask the editor's blend list offers.
    Erase,
}

impl Blend {
    pub fn from_attr(name: &str) -> Self {
        match name.trim().to_ascii_lowercase().as_str() {
            "darken" => Blend::Darken,
            "multiply" => Blend::Multiply,
            "colorburn" | "color_burn" => Blend::Colorburn,
            "linearburn" | "linear_burn" => Blend::Linearburn,
            "darkercolor" | "darker_color" => Blend::Darkercolor,
            "lighten" => Blend::Lighten,
            "screen" => Blend::Screen,
            "colordodge" | "color_dodge" => Blend::Colordodge,
            "lineardodge" | "linear_dodge" => Blend::Lineardodge,
            "lightercolor" | "lighter_color" => Blend::Lightercolor,
            "overlay" => Blend::Overlay,
            "softlight" | "soft_light" => Blend::Softlight,
            "softoverlay" | "soft_overlay" => Blend::Softoverlay,
            // The catalogue's `colormultiply` is plain multiply; the name only
            // exists to sit next to `color` (which is the HSL one).
            "colormultiply" | "color_multiply" => Blend::Multiply,
            "hardlight" | "hard_light" => Blend::Hardlight,
            "vividlight" | "vivid_light" => Blend::Vividlight,
            "linearlight" | "linear_light" => Blend::Linearlight,
            "pinlight" | "pin_light" => Blend::Pinlight,
            "diff" | "difference" => Blend::Diff,
            "exclusion" => Blend::Exclusion,
            // `exclude` is not the Exclusion blend: the app uses it to punch the
            // layer out of everything below, which is how a mask is drawn.
            // Confirmed against the app's own preview of a two-shape project.
            "exclude" | "erase" => Blend::Erase,
            "subtract" => Blend::Subtract,
            "divide" => Blend::Divide,
            "hue" => Blend::Hue,
            "saturation" => Blend::Saturation,
            "color" => Blend::Color,
            "luminance" | "luminosity" => Blend::Luminance,
            _ => Blend::Normal,
        }
    }
}

fn clamp01(v: f32) -> f32 {
    v.clamp(0.0, 1.0)
}

/// Overlay's per-channel curve, shared by soft/hard/vivid light.
fn hard_light_channel(b: f32, s: f32) -> f32 {
    if s <= 0.5 {
        2.0 * b * s
    } else {
        1.0 - 2.0 * (1.0 - b) * (1.0 - s)
    }
}

fn lum(c: [f32; 3]) -> f32 {
    0.3 * c[0] + 0.59 * c[1] + 0.11 * c[2]
}

fn clip_color(mut c: [f32; 3]) -> [f32; 3] {
    let l = lum(c);
    let n = c[0].min(c[1]).min(c[2]);
    let x = c[0].max(c[1]).max(c[2]);
    if n < 0.0 {
        for v in &mut c {
            *v = l + (*v - l) * l / (l - n).max(1e-6);
        }
    }
    if x > 1.0 {
        for v in &mut c {
            *v = l + (*v - l) * (1.0 - l) / (x - l).max(1e-6);
        }
    }
    c
}

fn set_lum(c: [f32; 3], l: f32) -> [f32; 3] {
    let d = l - lum(c);
    clip_color([c[0] + d, c[1] + d, c[2] + d])
}

fn sat(c: [f32; 3]) -> f32 {
    c[0].max(c[1]).max(c[2]) - c[0].min(c[1]).min(c[2])
}

fn set_sat(c: [f32; 3], s: f32) -> [f32; 3] {
    let mx = c[0].max(c[1]).max(c[2]);
    let mn = c[0].min(c[1]).min(c[2]);
    let span = mx - mn;
    if span <= 1e-6 {
        return [0.0; 3];
    }
    c.map(|v| (v - mn) * s / span)
}

/// `backdrop` and `source` are straight (non-premultiplied) 0..1 colours.
pub fn blend(mode: Blend, backdrop: [f32; 3], source: [f32; 3]) -> [f32; 3] {
    use Blend::*;
    let mut out = [0.0f32; 3];
    match mode {
        Normal => return source,
        Hue | Saturation | Color | Luminance => {
            // Non-separable: the result borrows one aspect of the source and the
            // rest from the backdrop.
            return match mode {
                Hue => set_lum(set_sat(source, sat(backdrop)), lum(backdrop)),
                Saturation => set_lum(set_sat(backdrop, sat(source)), lum(backdrop)),
                Color => set_lum(source, lum(backdrop)),
                _ => set_lum(backdrop, lum(source)),
            };
        }
        Darkercolor => {
            return if lum(source) < lum(backdrop) {
                source
            } else {
                backdrop
            }
        }
        Lightercolor => {
            return if lum(source) > lum(backdrop) {
                source
            } else {
                backdrop
            }
        }
        _ => {}
    }
    for i in 0..3 {
        let b = backdrop[i];
        let s = source[i];
        out[i] = clamp01(match mode {
            Darken => b.min(s),
            Multiply => b * s,
            Colorburn => {
                if s <= 0.0 {
                    0.0
                } else {
                    1.0 - (1.0 - b) / s
                }
            }
            Linearburn => b + s - 1.0,
            Lighten => b.max(s),
            Screen => b + s - b * s,
            Colordodge => {
                if s >= 1.0 {
                    1.0
                } else {
                    (b / (1.0 - s)).min(1.0)
                }
            }
            Lineardodge => b + s,
            Overlay => hard_light_channel(s, b),
            Hardlight => hard_light_channel(b, s),
            Softoverlay => {
                // Push away from the backdrop's own value in proportion to how
                // far the source is from neutral: no clamping needed, the
                // product b(1-b) keeps it inside the range.
                b + (2.0 * s - 1.0) * b * (1.0 - b)
            }
            Softlight => {
                if s <= 0.5 {
                    b - (1.0 - 2.0 * s) * b * (1.0 - b)
                } else {
                    let d = if b <= 0.25 {
                        ((16.0 * b - 12.0) * b + 4.0) * b
                    } else {
                        b.sqrt()
                    };
                    b + (2.0 * s - 1.0) * (d - b)
                }
            }
            Vividlight => {
                if s <= 0.5 {
                    clamp01(1.0 - (1.0 - b) / (2.0 * s).max(1e-6))
                } else {
                    clamp01(b / (2.0 * (1.0 - s)).max(1e-6))
                }
            }
            Linearlight => b + 2.0 * s - 1.0,
            Pinlight => {
                if s <= 0.5 {
                    b.min(2.0 * s)
                } else {
                    b.max(2.0 * s - 1.0)
                }
            }
            Diff => (b - s).abs(),
            Exclusion => b + s - 2.0 * b * s,
            Subtract => b - s,
            Divide => {
                if s <= 0.0 {
                    1.0
                } else {
                    b / s
                }
            }
            _ => s,
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every name the catalogue ships has to resolve to a real mode: silently
    /// falling back to Normal is how `softoverlay` went missing.
    #[test]
    fn every_catalogue_blend_name_resolves() {
        for name in [
            "colorburn",
            "colordodge",
            "colormultiply",
            "color",
            "darken",
            "darkercolor",
            "diff",
            "divide",
            "exclusion",
            "hardlight",
            "hue",
            "lighten",
            "lightercolor",
            "linearburn",
            "lineardodge",
            "linearlight",
            "luminance",
            "overlay",
            "pinlight",
            "saturation",
            "softlight",
            "softoverlay",
            "subtract",
            "vividlight",
        ] {
            assert_ne!(
                Blend::from_attr(name),
                Blend::Normal,
                "{name} should not fall back to Normal"
            );
        }
        assert_eq!(Blend::from_attr("colormultiply"), Blend::Multiply);
    }

    /// Soft overlay leaves a neutral source alone and pushes away from it in
    /// proportion to how far the source is from neutral.
    #[test]
    fn soft_overlay_moves_by_the_sources_distance_from_neutral() {
        let mid = [0.5, 0.5, 0.5];
        assert_eq!(blend(Blend::Softoverlay, mid, mid), mid);
        let pushed = blend(Blend::Softoverlay, mid, [1.0, 1.0, 1.0]);
        assert!(
            pushed[0] > mid[0],
            "a white source lightens, got {pushed:?}"
        );
        let pulled = blend(Blend::Softoverlay, mid, [0.0, 0.0, 0.0]);
        assert!(pulled[0] < mid[0], "a black source darkens, got {pulled:?}");
    }

    #[test]
    fn normal_is_the_source() {
        assert_eq!(
            blend(Blend::Normal, [0.2, 0.4, 0.6], [0.9, 0.1, 0.0]),
            [0.9, 0.1, 0.0]
        );
    }

    #[test]
    fn multiply_and_screen_match_the_textbook() {
        // 0.5 * 0.4 = 0.2, and screen is b + s - b*s = 0.5 + 0.4 - 0.2 = 0.7.
        let m = blend(Blend::Multiply, [0.5; 3], [0.4; 3]);
        let s = blend(Blend::Screen, [0.5; 3], [0.4; 3]);
        assert!((m[0] - 0.2).abs() < 1e-6, "{m:?}");
        assert!((s[0] - 0.7).abs() < 1e-6, "{s:?}");
    }

    #[test]
    fn exclusion_is_not_a_punch_out() {
        // Worth pinning: Exclusion the blend stays opaque. The app's `exclude`
        // attribute is a different thing — see `Blend::Erase`.
        let e = blend(Blend::Exclusion, [0.5; 3], [0.5; 3]);
        assert!((e[0] - 0.5).abs() < 1e-6, "{e:?}");
        let e = blend(Blend::Exclusion, [0.75, 0.56, 0.82], [0.57, 0.83, 0.36]);
        assert!(
            (e[0] - (0.75 + 0.57 - 2.0 * 0.75 * 0.57)).abs() < 1e-5,
            "{e:?}"
        );
    }

    #[test]
    fn hue_keeps_the_backdrops_lightness_and_saturation() {
        let b = [0.6, 0.3, 0.3]; // dim red
        let s = [0.2, 0.4, 0.9]; // blue-ish
        let out = blend(Blend::Hue, b, s);
        assert!((lum(out) - lum(b)).abs() < 1e-4, "lightness moved: {out:?}");
        assert!(
            (sat(out) - sat(b)).abs() < 1e-4,
            "saturation moved: {out:?}"
        );
        assert!(out[2] > out[0], "the blue came through: {out:?}");
    }

    #[test]
    fn attribute_names_map_to_modes() {
        assert_eq!(Blend::from_attr("screen"), Blend::Screen);
        assert_eq!(Blend::from_attr("Hue"), Blend::Hue);
        assert_eq!(Blend::from_attr("exclude"), Blend::Erase);
        assert_eq!(Blend::from_attr("exclusion"), Blend::Exclusion);
        assert_eq!(Blend::from_attr("nonsense"), Blend::Normal);
    }
}
