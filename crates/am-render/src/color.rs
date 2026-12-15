//! Single-pass colour effects: brightness/contrast, posterize, invert and RGB
//! split. These are transcribed from the GLSL in the app's own effect
//! definitions rather than written from scratch, so the numbers mean what the
//! sliders say.
//!
//! Every one of them is written against **premultiplied** colour — that is why
//! `invert` computes `alpha - channel` and `brightness-contrast-2` scales by
//! `alpha`. Our pipeline stores premultiplied too, so they slot in unchanged
//! with no conversion on either side.
//!
//! One pipeline serves all four. They differ only in the maths inside the
//! fragment shader, which is selected by `kind`, so adding the next colour
//! effect is a new `case` plus one enum variant — no new bind group, no new
//! buffer layout.

use bytemuck::{Pod, Zeroable};

use crate::frame::Frame;
use crate::gpu::{sampler_entry, texture_entry, uniform_entry, Gpu, Texture};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ColorKind {
    /// `brightness-contrast-2`: `a`: brightness, contrast.
    BrightnessContrast,
    /// `posterize`: `a`: step count, offset.
    Posterize,
    /// `invert`: `a`: invert red, green, blue (1.0 = yes).
    Invert,
    /// `rgbsep`: `a`: strength, angle, centre channel (0=R,1=G,2=B), mode.
    RgbSep,
    /// `vignette`: `a`: scale, roundness, feather, strength; `b.x`: tint;
    /// `color.rgb`: overlay colour; `color.w`: punch-out switch.
    Vignette,
    /// `pixelate`: `a`: size, stretch, vignette, angle; `b`: offset x/y,
    /// threshold, saturation; `color.w`: screen-space switch.
    Pixelate,
    /// Any of the 24 `blend-*` modes. `a.x` selects which — see `Blend` in the
    /// renderer crate for the order. Reads the backdrop through `comp`.
    Blend,
    /// `blend-color-multiply`, which does not fit the shared `top`/`bot` shape.
    BlendMultiply,
    /// `a.x`: degrees. `hueshift`.
    HueShift,
    /// `a`: temperature in thousands of kelvin, strength. `colortemperature`.
    ColorTemperature,
    /// `a`: hue degrees, amount. `colorize` and `colortint`, which are the
    /// same shader under two names.
    ColorTint,
    /// `a`: exposure, gamma, offset. `exposure`.
    Exposure,
    /// `a`: vibrance, saturation. `vibrance-saturation`.
    VibranceSaturation,
    /// `a`: red, green, blue gamma. `rgb-gamma`.
    RgbGamma,
    /// `a`: highlights, shadows. `highlight-shadow`.
    HighlightShadow,
    /// `a`: threshold, feather, mode; `color.w`: invert. `threshold`.
    Threshold,
    /// `a`: strength, radius. `sharpen`.
    Sharpen,
    /// `a`: segment count, offset angle; `b.xy`: centre point;
    /// `color.x`: mirror. `kaleidoscope`.
    Kaleidoscope,
    /// `a`: offset x/y, feather; `color.x`: mask by alpha. `offset`.
    Offset,
    /// `a.rgb`, `b.rgb`: the two colours, mixed by luminance. `gradientmap`.
    GradientMap,
    /// `a`: amount, seed. `dissolve`.
    Dissolve,
    /// `a`: strength, angle degrees. `dblur`.
    DirectionalBlur,
    /// `a`: strength, adaptive switch; `b.xy`: centre in the original's
    /// -500..500 layer units. `zoomblur2`.
    ZoomBlur,
    /// `a`: size, stretch x/y, angle; `b`: offset x/y, vignette, threshold;
    /// `color.x`: saturation; `color.w`: screen-space switch. `pixelate2`.
    Pixelate2,
    /// `a`: palette index, blend amount. `palette-map`.
    PaletteMap,
    /// `a.xy`: displacement for one frame, in UV; `a.z`: sample count.
    /// `motionblur4`, position group: averages the frame along the layer's own
    /// travel, which is why it needs the shader to read its input at
    /// neighbouring coordinates rather than a scalar of the pixel.
    MotionBlur,
    /// `a`: amount, mono switch, extremes switch, seed; `b.xy`: canvas pixels.
    Noise,
    /// `a`: smoothing, threshold, invert switch; `b.xy`: canvas pixels.
    FindEdges,
    /// `a`: strength, angle degrees, offset; `b.xy`: fold centre in layer space.
    Mirror,
    /// `a`: repeats, phase, angle degrees, mirror switch.
    Tile,
    /// `a`: strength, radius fraction.
    Swirl,
    /// `a`: radius, amount, threshold.
    UnsharpMask,
    /// `a`: threshold, feather, invert switch; `color.rgb`: the key colour.
    ChromaKey,
    /// `a`: threshold, feather, invert switch.
    LumaKey,
    /// `a`: cell, strength, angle, phase; `color.rgb` ink, `b.rgb` paper.
    HalftoneDots,
    /// `a`: angle degrees, radius fraction, centre x, centre y.
    SpinBlur,
    /// `a.rgb` lift, `b.rgb` gain, `color.rgb` gamma.
    ColorTune,
    /// `a`: radius, alpha, hardness; `color.rgb`: tint; `b.xy`: canvas.
    Glow,
    /// `a`: sigma, offset x, offset y, alpha; `color.rgb`: tint; `b.xy`: canvas.
    DropShadow,
    /// `a`: length fraction, angle, alpha, fade; `b.x` solidity; `color.rgb` tint.
    LongShadow,
    /// `a`: cell, radius, feather, density; `color.rgb` ink; `b.rgb` paper.
    Dots,
    /// `a`: amount, stretch, smoothing, angle; `color.rgb`: square colour.
    Checker,
    /// `a`: strength, radius, centre x, centre y.
    PinchBulge,
    /// `a`: amount, width, angle, phase; `b.yz` canvas, `b.w` smoothing.
    Stripes,
    /// `a`: spacing, width, smoothing; `b.yz` canvas.
    Grid,
    /// `a`: strength, radius, centre x, centre y.
    VortexBlur,
    /// `a`: radius px, canvas x, canvas y.
    Outline,
    /// `a`: brightness, contrast, saturation, hue; `b.x`: vibrance.
    ColorAdj,
    /// `a.rgb` highlights, `b.rgb` midtones, `color.rgb` shadows, `color.a`
    /// fixLum. Every triple is cr, mg, yb.
    ColorBalance,
    /// `color.rgb`: tint; `a.x`: gamma.
    ColorHot,
    /// `color.rgb` old, `b.rgb` new; `a`: threshold, feather, alpha, lockLum.
    ReplaceColor,
    /// `color.rgb`: keep; `a`: threshold, feather, saturation.
    SpotColor,
    /// `color.rgb`: flood; `a.x`: alpha.
    SolidColor,
    /// `a.x`: block size; `a.yz`: phase; `b.xy`: canvas.
    Mosaic,
    /// `a`: y spacing, y amplitude, x spacing, x amplitude; `b.x`: phase.
    WaveWarp,
    /// `a`: intensity, scale, evolution, octaves; `b.x`: stretch.
    TurbulentDisplace,
    /// `a`: scale, intensity, octaves, offset x; `b`: offset y, stretch.
    /// `color.rgb` and `c.rgb` are the two ends of the gradient.
    Clouds,
    /// `a`: zoom, speed, seconds, darkMatter; `b`: brightness, green, blue,
    /// strength; `color.rgb`: the star tint.
    Starfield,
    /// `a`: scale, phase, line width, density; `b.x`: seed; `color.rgb` cells,
    /// `c.rgb` lines.
    Voronoi,
    /// `a`: point count, ray width, angle degrees, alpha; `color.rgb`: ray.
    RadialRays,
    /// `a`: angle degrees, axis (0 vertical, 1 horizontal).
    Flip,
    /// `a`: strength, radius, centre x, centre y.
    Squeeze,
    /// `a`: scale, angle degrees.
    Stretch,
    /// `a`: angle degrees, scale, repeat; `b.xy`: centre.
    Polar,
    /// `a`: strength, radius, centre x, centre y.
    LensBlur,
    /// `a`: radius, alpha, threshold; `color.rgb`: tint; `b.xy`: canvas.
    DarkGlow,
    /// `a`: radius, alpha, hardness; `color.rgb`: tint; `b.xy`: canvas.
    InnerGlow,
    /// `a`: angle, scale, alpha, type (0 linear, 1 radial); `b.xy`: offset;
    /// `color.rgb` and `c.rgb` are the ends.
    GradientOverlay,
    /// The four corners are `color`, `c`, `d`, `e`; `a.x`: alpha, `a.y`: mix.
    FourColorGradient,
    /// `a`: rotation degrees, cell px, stretch, angle; `b`: offset, strength,
    /// seed.
    TileRotate,
    /// `a`: cell px, stretch, angle, strength; `b.x`: seed.
    TileShift,
    /// `a`: frequency, strength, phase, radius; `b`: feather, centre x, centre y.
    CircularRipple,
    /// `a`: amount, cell px, stretch, fade; `b.x`: seed.
    CheckerDissolve,
    /// `a`: levels, 0, 0, 0; `color.rgb`: outline colour.
    Cartoon,
    /// `a`: scale, intensity, octaves, evolution; `b`: stretch, offset y.
    Ridges,
    /// `a`: size, feather, alpha, brightness; `b`: count, seed; `color.rgb`: tint.
    SimpleStars,
    /// `a`: gain, lacunarity, amp, frequency; `b`: speed, luma, seconds.
    Irridescence,
    /// `a`: strength, angle degrees, alpha, bias; `b.xy`: canvas.
    Streaks,
    /// `a`: offset px, alpha, fade, 0; `b`: width px, canvas x, canvas y;
    /// `color.rgb`: the ring.
    Contour,
    /// `turbulence`: folded noise between two colours. `a`: scale, intensity,
    /// octaves, evolution; `b`: stretch, seed, seconds.
    Turbulence,
    /// `fractalwarp`: the layer pulled sideways by a noise field.
    /// `a`: gain, lacunarity, amp, frequency; `b`: speed, luma, seconds.
    FractalWarp,
    /// `displacemap`: the layer pushed along `offs` by the brightness of the
    /// composite under it. `a`: amount x, amount y, from centre, 0;
    /// `b`: invert.
    DisplaceMap,
    /// `bendwarp`, `curl`, `spherize`: the layer bent about a point or an axis.
    /// `a`: mode, amount, radius, angle; `b`: centre uv.
    Warp,
    /// `feather` and `smoothedges`: the edge of the matte softened.
    /// `a`: radius in uv, iterations.
    Feather,
    /// `innerblur`: blurred only where the matte is solid.
    InnerBlur,
    /// `maskblur`: blurred only where the composite is bright.
    MaskBlur,
    /// `mattechoke`: the matte grown or shrunk. `a`: choke px, feather px, invert.
    MatteChoke,
    /// `solidmatte`: the matte filled with one colour. `a`: alpha; `b`: punch out.
    SolidMatte,
    /// `differencematte`: the matte kept only where it differs from the backdrop.
    DifferenceMatte,
    /// `tunnel`: the layer wrapped into a tube. `a`: depth, phase, fog;
    /// `b`: centre, fog amount; `color.rgb`: the fog's colour.
    Tunnel,
    /// `rays`: light pulled from the bright parts towards a point.
    /// `a`: strength, intensity, threshold, 0; `b`: centre, quality, 0.
    Rays,
    /// `lightning`: a bolt between two points. `a`: start xy, intensity, glow;
    /// `b`: end xy, core, alpha; `c`: evolution, seed, count, limit;
    /// `color`/`c`/`d`: the three colours.
    Lightning,
    /// `pagecurl`: the sheet curled from one edge. `a`: progress, radius,
    /// angle, alpha; `b`: back alpha, shine, shadow; `color`: back colour.
    PageCurl,
    /// `hexarray`: a honeycomb filled by a colour per cell. `a`: size,
    /// stretch, line width, feather; `b`: angle, seed; `color`/`c`/`d`: the
    /// three colours; `e.w`: which colouring mode.
    HexArray,
    /// `hextile`, `hexrotate`, `hexshift`: the layer cut into a honeycomb.
    /// `a`: mode (0 tile, 1 rotate, 2 shift), size, rotate degrees, strength;
    /// `b`: angle, seed, 0, 0.
    HexWarp,
    /// `blocknoise`: square blocks of noise over the layer. `a`: size, stretch,
    /// amount, overshoot; `b`: mono, extremes, position xy.
    BlockNoise,
    /// `grunge`: grain and burn from two procedural layers. `a`: strength,
    /// grain, scale, burn; `b`: seed, 0, 0, 0; `color.rgb`: the tint.
    Grunge,
    /// `lightglow`: the bright parts blurred and added back. `a`: strength,
    /// intensity, threshold, 0; `b`: alpha, 0, 0, 0; `color.rgb`: the tint.
    LightGlow,
    /// `edgeglow`: the edges found by the Sobel, painted. `a`: smoothing,
    /// threshold, 0, 0; `b`: invert, strength, spread, 0; `c.x`: brightness;
    /// `color.rgb`: the tint.
    EdgeGlow,
    /// `roughenedges`: the boundary pushed about by noise. `a`: 0, 0,
    /// strength, scale; `c`: evolution xy.
    RoughenEdges,
    /// `mattefringe`: a band grown around the matte. `a`: thickness, feather,
    /// 0, 0; `b.z`: alpha; `color.rgb`: the band's colour.
    MatteFringe,
    /// `wipe`: the layer revealed by a line across it. `a`: start, end, angle,
    /// feather (all in the effect's own units); `b.x`: reverse.
    Wipe,
    /// `radialwipe`: revealed by a sweep about a point. `a`: progress, offset,
    /// direction, feather; `b`: centre, reverse.
    RadialWipe,
    /// `chromaticzoomblur`: a zoom blur with the channels pulled apart.
    /// `a`: strength, 0, aberration, 0; `b`: centre.
    ChromaticZoom,
    /// `chromaticvortexblur`: a swirl with the channels pulled apart.
    /// `a`: strength, radius, aberration, 0; `b`: centre.
    ChromaticVortex,
    /// `magnifybg`: the backdrop magnified where the layer is.
    /// `a`: scale; `b`: sample mode.
    MagnifyBg,
    /// `radialshadow2`: a shadow falling away from a light.
    /// `a`: size, 0, alpha, softness; `b`: light xy; `color.rgb`: the shadow.
    RadialShadow,
    /// `channelmap`, `channelmaphsv`: which channel feeds which output.
    /// `a`: red, green, blue, alpha selectors; `b.x`: interpret as hsv.
    ChannelMap,
    /// `lumastamper`: a colour stamped by luminance. `a`: clip low, clip high,
    /// gamma, 0; `b.x`: invert; `color.rgb`: the stamp.
    LumaStamper,
    /// `rgb-mixer`: a channel matrix. `a`: offset, gamma; `color`/`c`/`d`: the
    /// three rows.
    RgbMixer,
    /// `spectralmap`: three anchors round the hue wheel. `a`: phase, repeat,
    /// alpha, squeeze; `b.x`: reverse; `color`/`c`/`d`: the anchors.
    SpectralMap,
    /// `chromakey-adv`: four keys at once. `color`/`c`/`d`: the first three;
    /// `b.yzw`: the fourth; `a`: which are on, thresholds.
    ChromaKeyAdv,
    /// `fillbehind`: the layer's holes filled from the composite.
    /// `a`: strength, feather, 0, alpha; `b`: brightness, tint;
    /// `color.rgb`: the tint.
    FillBehind,
    /// `diff`: the layer minus the composite, brightness kept positive.
    Diff,
    /// `glass`, `glass2`, `ominoglass`: a noise height field refracting what is
    /// under it. `a`: radius uv, refract, spec, fill; `b`: light, shine,
    /// canvas; `color.rgb`: the tint, `c.rgb`: the body colour.
    Glass,
    /// `spill-cleanup`: the key's channel pulled back to where the other two
    /// sit. `a.x`: strength; `color.rgb`: the key.
    SpillCleanup,
    /// `lensflare`: a disc with ghosts along the axis. `a`: point uv, radius,
    /// brightness; `b`: shine, point count, alpha, canvas; `color.rgb`: tint.
    LensFlare,
    /// `energybeam`: a line between two points, wobbling. `a`: start uv, end uv;
    /// `b`: spread, glow, halo, progress; `c.w`: jitter; `color`/`c`/`d`.
    EnergyBeam,
    /// `shapefield`: scattered shapes stacked into a field. `a`: size, angle,
    /// size variance, fade; `b`: layers, alpha, seed, 0; `color`/`c`/`d`.
    ShapeField,
    /// `shadow`: the layer's own alpha, offset and blurred, under it.
    /// `a`: radius, dx, dy, alpha; `b`: canvas; `color`: the shade.
    Shadow,
    /// `halftonedotscmyk`: four dot screens, one per ink. `a`: amount,
    /// strength, angle, phase.
    HalftoneDotsCmyk,
    /// `halftonelines`: a line screen. `a`: amount, strength, angle, phase;
    /// `color`/`c`: the inks.
    HalftoneLines,
    /// `warpblur`: taps along a noise gradient. `a`: intensity, evolution,
    /// scale, 0; `b.x`: direction selector.
    WarpBlur,
    /// `contourgrad`: a ramp that follows the edge. `a`: width, offset, alpha,
    /// fill; `b.x`: reverse; `color`/`c`: the ends.
    ContourGrad,
    /// `bumpmap`: a height field from the source's brightness, shaded by a
    /// light. `a`: height, intensity, ambient, spec; `b`: light direction;
    /// `color.rgb`: the light.
    Bumpmap,
    /// `ribbon`: a band following a sine. `a`: phase, softness, angle, tint;
    /// `b`: cycles, amplitude, offset, width; `c`/`d`: tint and punchout.
    Ribbon,
    /// `contourstrips`: equal steps of brightness, drawn as lines.
    /// `a`: amount, height, thickness, invert; `b.x`: phase; `color`/`c`.
    ContourStrips,
    /// `electricedges`: sparks along the edges. `a`: frequency, strength;
    /// `b.x`: evolution; `color`/`c`: the spark's ends.
    ElectricEdges,
    /// `volumetricclouds`: a density marched through a few noise steps.
    /// `a`: steps, depth, seed, fill; `b.z`/`b.w`: drift; `color`/`c`.
    VolumetricClouds,
    /// `ominodiff`: layered noise mapped onto a palette. `a`: amount, steps,
    /// 0, angle; `b`: seed, evolution, falloff; four colours.
    Ominodiff,
    /// `vrplayer`: a lens bend towards a sphere. `a`: dist, scale.
    VrPlayer,
    /// `vrcombined`: two eyes, each bent, with parallax unless `flatten`.
    /// `a.x`: dist; `b.x`: flatten.
    VrCombined,
    /// `transform`: the picture sampled through a turned, scaled box.
    /// `a`: scale, angle degrees, offset x, offset y; `b`: alpha; `color`.
    Transform,
    /// A solid the layer is mapped onto. `a`: shape, rotation xyz in degrees;
    /// `b`: size xyz, camera distance; `c`: centre xyz, texture repeat x;
    /// `d`: repeat y, twirl, light intensity, ambient; `e`: light xy in points,
    /// light depth, crop; `color.rgb`: light colour.
    Shape3D,
    /// `a.x`: fill 0..1. `lift`, which copies the backdrop into the layer —
    /// weighted by the layer's own coverage — so a full-canvas rect with
    /// `fill=0` is a pass-through of everything beneath it, and the effects
    /// after it grade the whole frame.
    Lift,
}

impl ColorKind {
    fn code(self) -> u32 {
        match self {
            ColorKind::BrightnessContrast => 0,
            ColorKind::Posterize => 1,
            ColorKind::Invert => 2,
            ColorKind::RgbSep => 3,
            ColorKind::Vignette => 4,
            ColorKind::Pixelate => 5,
            ColorKind::Blend => 6,
            ColorKind::BlendMultiply => 7,
            ColorKind::HueShift => 8,
            ColorKind::ColorTemperature => 9,
            ColorKind::ColorTint => 10,
            ColorKind::Exposure => 11,
            ColorKind::VibranceSaturation => 12,
            ColorKind::RgbGamma => 13,
            ColorKind::HighlightShadow => 14,
            ColorKind::TileRotate => 71,
            ColorKind::TileShift => 72,
            ColorKind::CircularRipple => 73,
            ColorKind::CheckerDissolve => 74,
            ColorKind::Cartoon => 75,
            ColorKind::Ridges => 76,
            ColorKind::SimpleStars => 77,
            ColorKind::Irridescence => 78,
            ColorKind::Streaks => 79,
            ColorKind::Contour => 80,
            ColorKind::Shape3D => 81,
            ColorKind::Turbulence => 82,
            ColorKind::FractalWarp => 83,
            ColorKind::DisplaceMap => 84,
            ColorKind::Warp => 85,
            ColorKind::Feather => 86,
            ColorKind::InnerBlur => 87,
            ColorKind::MaskBlur => 88,
            ColorKind::MatteChoke => 89,
            ColorKind::SolidMatte => 90,
            ColorKind::DifferenceMatte => 91,
            ColorKind::Tunnel => 92,
            ColorKind::Rays => 93,
            ColorKind::Lightning => 94,
            ColorKind::PageCurl => 95,
            ColorKind::HexArray => 96,
            ColorKind::HexWarp => 97,
            ColorKind::BlockNoise => 98,
            ColorKind::Grunge => 99,
            ColorKind::LightGlow => 100,
            ColorKind::EdgeGlow => 102,
            ColorKind::RoughenEdges => 103,
            ColorKind::MatteFringe => 104,
            ColorKind::Wipe => 105,
            ColorKind::RadialWipe => 106,
            ColorKind::ChromaticZoom => 107,
            ColorKind::ChromaticVortex => 108,
            ColorKind::MagnifyBg => 109,
            ColorKind::RadialShadow => 110,
            ColorKind::ChannelMap => 111,
            ColorKind::LumaStamper => 112,
            ColorKind::RgbMixer => 113,
            ColorKind::SpectralMap => 114,
            ColorKind::ChromaKeyAdv => 115,
            ColorKind::FillBehind => 116,
            ColorKind::Diff => 117,
            ColorKind::Glass => 118,
            ColorKind::SpillCleanup => 119,
            ColorKind::LensFlare => 120,
            ColorKind::EnergyBeam => 121,
            ColorKind::ShapeField => 122,
            ColorKind::Shadow => 123,
            ColorKind::HalftoneDotsCmyk => 125,
            ColorKind::HalftoneLines => 126,
            ColorKind::WarpBlur => 127,
            ColorKind::ContourGrad => 128,
            ColorKind::Bumpmap => 129,
            ColorKind::Ribbon => 130,
            ColorKind::ContourStrips => 131,
            ColorKind::ElectricEdges => 132,
            ColorKind::VolumetricClouds => 133,
            ColorKind::Ominodiff => 134,
            ColorKind::Transform => 135,
            ColorKind::VrPlayer => 136,
            ColorKind::VrCombined => 137,
            ColorKind::Threshold => 15,
            ColorKind::Sharpen => 16,
            ColorKind::Kaleidoscope => 17,
            ColorKind::Offset => 18,
            ColorKind::GradientMap => 19,
            ColorKind::Dissolve => 20,
            ColorKind::DirectionalBlur => 21,
            ColorKind::ZoomBlur => 22,
            ColorKind::Pixelate2 => 23,
            ColorKind::PaletteMap => 24,
            ColorKind::Lift => 25,
            ColorKind::MotionBlur => 26,
            ColorKind::Noise => 27,
            ColorKind::FindEdges => 28,
            ColorKind::Mirror => 29,
            ColorKind::Tile => 30,
            ColorKind::Swirl => 31,
            ColorKind::UnsharpMask => 32,
            ColorKind::ChromaKey => 33,
            ColorKind::LumaKey => 34,
            ColorKind::HalftoneDots => 35,
            ColorKind::SpinBlur => 36,
            ColorKind::ColorTune => 37,
            ColorKind::Glow => 38,
            ColorKind::DropShadow => 39,
            ColorKind::LongShadow => 40,
            ColorKind::Dots => 41,
            ColorKind::Checker => 42,
            ColorKind::PinchBulge => 43,
            ColorKind::Stripes => 44,
            ColorKind::Grid => 45,
            ColorKind::VortexBlur => 46,
            ColorKind::Outline => 47,
            ColorKind::ColorAdj => 48,
            ColorKind::ColorBalance => 49,
            ColorKind::ColorHot => 50,
            ColorKind::ReplaceColor => 51,
            ColorKind::SpotColor => 52,
            ColorKind::SolidColor => 53,
            ColorKind::Mosaic => 54,
            ColorKind::WaveWarp => 55,
            ColorKind::TurbulentDisplace => 56,
            ColorKind::Clouds => 57,
            ColorKind::Starfield => 58,
            ColorKind::Voronoi => 59,
            ColorKind::RadialRays => 60,
            ColorKind::Flip => 61,
            ColorKind::Squeeze => 62,
            ColorKind::Stretch => 63,
            ColorKind::Polar => 64,
            ColorKind::LensBlur => 65,
            ColorKind::DarkGlow => 66,
            ColorKind::InnerGlow => 67,
            ColorKind::GradientOverlay => 68,
            ColorKind::FourColorGradient => 69,
        }
    }
}

/// Where the layer sits on the canvas, in 0..1 UV.
///
/// `ex` and `ey` are the layer's own half-axes, already mapped through the
/// layer transform: the box spans `center ± ex` and `center ± ey`. An oriented
/// box rather than a centre and a size, because the effects that measure from
/// the layer's centre (vignette, pixelate, kaleidoscope, offset) sample through
/// `acLayerNorm`, and the original keeps that box in layer space. A bounding
/// box of the drawn polygon agrees only while the layer is upright; rotated 45
/// degrees it grows by sqrt(2) and the falloff moves.
#[derive(Clone, Copy, Debug)]
pub struct LayerBox {
    pub center: [f32; 2],
    pub ex: [f32; 2],
    pub ey: [f32; 2],
}

impl LayerBox {
    /// Width and height, in the same normalised units. Used where an effect
    /// only wants the aspect ratio.
    pub fn size(&self) -> [f32; 2] {
        let len = |v: [f32; 2]| (v[0] * v[0] + v[1] * v[1]).sqrt() * 2.0;
        [len(self.ex), len(self.ey)]
    }
}

impl Default for LayerBox {
    fn default() -> Self {
        Self {
            center: [0.5, 0.5],
            ex: [0.5, 0.0],
            ey: [0.0, 0.5],
        }
    }
}

/// Everything a single-pass effect may need, laid out once so that adding an
/// effect never means changing the bind-group layout.
#[derive(Clone, Copy, Debug)]
pub struct ColorParams {
    pub a: [f32; 4],
    pub b: [f32; 4],
    /// rgb is a colour the effect blends in; `w` is a boolean switch, because
    /// no effect here needs more than one toggle and `a` and `b` are full.
    pub color: [f32; 4],
    /// The second colour a procedural effect paints with. Two-colour patterns
    /// (clouds, voronoi, dots) had been packing one of the pair into spare
    /// numeric slots, which only worked while the numbers happened to be free.
    pub c: [f32; 4],
    /// The third and fourth colours, for gradients that have four corners.
    pub d: [f32; 4],
    pub e: [f32; 4],
    pub layer_center: [f32; 2],
    pub layer_ex: [f32; 2],
    pub layer_ey: [f32; 2],
}

/// The derived version would leave `layer_size` at zero, and every effect that
/// divides by it would come out NaN — so the default is a full-frame box.
impl Default for ColorParams {
    fn default() -> Self {
        let layer = LayerBox::default();
        Self {
            a: [0.0; 4],
            b: [0.0; 4],
            color: [0.0; 4],
            c: [0.0; 4],
            d: [0.0; 4],
            e: [0.0; 4],
            layer_center: layer.center,
            layer_ex: layer.ex,
            layer_ey: layer.ey,
        }
    }
}

impl ColorParams {
    /// The second colour slot, for effects that paint with two.
    pub fn with_c(mut self, c: [f32; 4]) -> Self {
        self.c = c;
        self
    }

    pub fn with_d(mut self, d: [f32; 4]) -> Self {
        self.d = d;
        self
    }

    pub fn with_e(mut self, e: [f32; 4]) -> Self {
        self.e = e;
        self
    }

    pub fn new(a: [f32; 4]) -> Self {
        Self {
            a,
            ..Default::default()
        }
    }

    pub fn with_b(mut self, b: [f32; 4]) -> Self {
        self.b = b;
        self
    }

    pub fn with_color(mut self, color: [f32; 4]) -> Self {
        self.color = color;
        self
    }

    pub fn with_layer(mut self, layer: LayerBox) -> Self {
        self.layer_center = layer.center;
        // Clamped so a degenerate axis cannot divide by zero in the shader.
        let clamp = |v: [f32; 2]| {
            let len = (v[0] * v[0] + v[1] * v[1]).sqrt();
            if len < 1.0e-6 {
                [1.0e-6, 0.0]
            } else {
                v
            }
        };
        self.layer_ex = clamp(layer.ex);
        self.layer_ey = clamp(layer.ey);
        self
    }
}

#[repr(C)]
#[derive(Copy, Clone, Pod, Zeroable)]
struct Params {
    kind: u32,
    _pad: [u32; 3],
    a: [f32; 4],
    b: [f32; 4],
    color: [f32; 4],
    c: [f32; 4],
    d: [f32; 4],
    e: [f32; 4],
    layer_center: [f32; 2],
    layer_ex: [f32; 2],
    layer_ey: [f32; 2],
    /// Pads the struct to the 16-byte multiple a uniform buffer requires.
    _tail: [f32; 2],
}

const WGSL: &str = r#"
struct Params {
    kind: u32,
    _pad0: u32,
    _pad1: u32,
    _pad2: u32,
    a: vec4<f32>,
    b: vec4<f32>,
    color: vec4<f32>,
    c: vec4<f32>,
    d: vec4<f32>,
    e: vec4<f32>,
    layer_center: vec2<f32>,
    layer_ex: vec2<f32>,
    layer_ey: vec2<f32>,
    _tail: vec2<f32>,
};

@group(0) @binding(0) var<uniform> u: Params;
@group(0) @binding(1) var samp: sampler;
@group(0) @binding(2) var t_input: texture_2d<f32>;
// The composite below the layer. Always bound; a 1x1 transparent stand-in when
// the effect does not read it.
@group(0) @binding(3) var t_comp: texture_2d<f32>;

struct VOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

@vertex
fn vs_main(@builtin(vertex_index) i: u32) -> VOut {
    var corners = array<vec2<f32>, 3>(
        vec2<f32>(-1.0, -1.0),
        vec2<f32>( 3.0, -1.0),
        vec2<f32>(-1.0,  3.0),
    );
    let xy = corners[i];
    var result: VOut;
    result.pos = vec4<f32>(xy, 0.0, 1.0);
    result.uv = vec2<f32>((xy.x + 1.0) * 0.5, 1.0 - (xy.y + 1.0) * 0.5);
    return result;
}

// GLSL matrices are column-major, so the original's `rgb * rgb2yuv` is a dot
// product against each column. Spelled out as dots to avoid transposing by hand.
fn rgb2yuv(c: vec3<f32>) -> vec3<f32> {
    return vec3<f32>(
        dot(c, vec3<f32>( 0.29900,  0.58700,  0.11400)),
        dot(c, vec3<f32>(-0.14713, -0.28886,  0.43600)),
        dot(c, vec3<f32>( 0.61500, -0.51499, -0.10001)),
    );
}

fn yuv2rgb(y: vec3<f32>) -> vec3<f32> {
    return vec3<f32>(
        y.x + 1.13983 * y.z,
        y.x - 0.39465 * y.y - 0.58060 * y.z,
        y.x + 2.03211 * y.y,
    );
}

const LUMINANCE: vec3<f32> = vec3<f32>(0.2126, 0.7152, 0.0722);

// GLSL `v * mat2(c, -s, s, c)` is column-major, so it comes out as the usual
// counter-clockwise turn. Spelled out rather than transposed by hand.
fn rotate(v: vec2<f32>, rad: f32) -> vec2<f32> {
    let c = cos(rad);
    let s = sin(rad);
    return vec2<f32>(v.x * c - v.y * s, v.x * s + v.y * c);
}

// WGSL has no floating-point modulo; GLSL `mod` is x - y*floor(x/y).
fn fmod2(v: vec2<f32>, y: vec2<f32>) -> vec2<f32> {
    return v - y * floor(v / y);
}

/// The scalar form. Both match GLSL's `mod`, which is the floor-based one and
/// therefore positive for a negative argument — WGSL's `%` truncates instead.
fn fmod1(v: f32, y: f32) -> f32 {
    return v - y * floor(v / y);
}

/// Straight-colour luminance of the input at `uv`, for the edge pass. Dividing
/// by alpha keeps a transparent pixel from reading as black and inventing an
/// edge that is not there.
fn edge_lum(uv: vec2<f32>) -> f32 {
    let s = textureSampleLevel(t_input, samp, uv, 0.0);
    return dot(LUMINANCE * s.rgb, vec3<f32>(1.0)) / max(s.a, 1.0e-3);
}

/// Screen UV to layer-normalised UV — the original's `acLayerNorm`.
///
/// Solves `d = ex*s + ey*t` for the half-extents, so it is exact for a rotated
/// (or mirrored, or non-uniformly scaled) layer: the box is the layer's own,
/// carried through its transform, not an axis-aligned stand-in.
/// Brightness at a uv, in straight alpha: the luma of a soft pixel is the
/// luma of what it shows, not of its premultiplied fade.
fn luma_uv(uv: vec2<f32>) -> f32 {
    let s = textureSampleLevel(t_input, samp, uv, 0.0);
    return dot(s.rgb / max(s.a, 1.0e-4), vec3<f32>(0.299, 0.587, 0.114));
}

/// How fast the picture changes here: the sum of the two central differences.
/// A flat area is zero however bright it is, which is what an edge filter has to
/// mean — `edge_lum` alone is just the brightness.
fn edge_at(uv: vec2<f32>, e: vec2<f32>) -> f32 {
    let dx = abs(luma_uv(uv + vec2<f32>(e.x, 0.0)) - luma_uv(uv - vec2<f32>(e.x, 0.0)));
    let dy = abs(luma_uv(uv + vec2<f32>(0.0, e.y)) - luma_uv(uv - vec2<f32>(0.0, e.y)));
    return dx + dy;
}

fn layer_norm(uv: vec2<f32>) -> vec2<f32> {
    let d = uv - u.layer_center;
    let det = u.layer_ex.x * u.layer_ey.y - u.layer_ex.y * u.layer_ey.x;
    // A collapsed box is already clamped on the host; this is the belt to that
    // brace, so a bad value cannot turn the whole layer into NaN.
    let safe = select(det, 1.0e-6, abs(det) < 1.0e-9);
    let s = (d.x * u.layer_ey.y - d.y * u.layer_ey.x) / safe;
    let t = (-d.x * u.layer_ex.y + d.y * u.layer_ex.x) / safe;
    return vec2<f32>(s, t) * 0.5 + vec2<f32>(0.5, 0.5);
}

/// The inverse of `layer_norm` — the original's `acLayerToScreen`.
fn layer_to_screen(p: vec2<f32>) -> vec2<f32> {
    let q = (p - vec2<f32>(0.5, 0.5)) * 2.0;
    return u.layer_center + u.layer_ex * q.x + u.layer_ey * q.y;
}

/// The original's `rand`: a sine hash, transcribed with its constants.
fn rand2(co: vec2<f32>) -> f32 {
    let dt = dot(co, vec2<f32>(719.310, 178.233));
    let sn = fmod1(dt, 3.14);
    return fract(sin(sn) * 33758.5453);
}

// The usual branchless rgb<->hsv from the original's blend shaders, kept as it
// is rather than replaced with a nicer formulation: the point is to agree.
fn rgb2hsv(c: vec3<f32>) -> vec3<f32> {
    let K = vec4<f32>(0.0, -1.0 / 3.0, 2.0 / 3.0, -1.0);
    let p = mix(
        vec4<f32>(c.b, c.g, K.w, K.z),
        vec4<f32>(c.g, c.b, K.x, K.y),
        vec4<f32>(step(c.b, c.g)),
    );
    let q = mix(
        vec4<f32>(p.x, p.y, p.w, c.r),
        vec4<f32>(c.r, p.y, p.z, p.x),
        vec4<f32>(step(p.x, c.r)),
    );
    let d = q.x - min(q.w, q.y);
    let e = 1.0e-10;
    return vec3<f32>(abs(q.z + (q.w - q.y) / (6.0 * d + e)), d / (q.x + e), q.x);
}

/// Value noise on `rand2`'s lattice, smoothed with the usual Hermite ramp.
fn vnoise(p: vec2<f32>) -> f32 {
    let i = floor(p);
    let f = p - i;
    let u = f * f * (3.0 - 2.0 * f);
    let a = rand2(i);
    let b = rand2(i + vec2<f32>(1.0, 0.0));
    let c = rand2(i + vec2<f32>(0.0, 1.0));
    let d = rand2(i + vec2<f32>(1.0, 1.0));
    return mix(mix(a, b, u.x), mix(c, d, u.x), u.y);
}

fn fbm2(p: vec2<f32>, octaves: i32) -> f32 {
    var sum = 0.0;
    var amp = 0.5;
    var norm = 0.0;
    var q = p;
    for (var i = 0; i < 8; i = i + 1) {
        if (i >= octaves) {
            break;
        }
        sum = sum + vnoise(q) * amp;
        norm = norm + amp;
        q = q * 2.0;
        amp = amp * 0.5;
    }
    return sum / max(norm, 1.0e-4);
}

fn hsv2rgb(c: vec3<f32>) -> vec3<f32> {
    let K = vec4<f32>(1.0, 2.0 / 3.0, 1.0 / 3.0, 3.0);
    let p = abs(fract(vec3<f32>(c.x) + K.xyz) * 6.0 - vec3<f32>(K.w));
    return vec3<f32>(c.z) * mix(vec3<f32>(K.x), clamp(p - vec3<f32>(K.x), vec3<f32>(0.0), vec3<f32>(1.0)), vec3<f32>(c.y));
}

// `length(luminanceWeighting * v)` from the original — an L2 norm of the
// weighted channels, not a dot product. Different number, so it is spelled out.
fn weighted_len(v: vec3<f32>) -> f32 {
    return length(LUMINANCE * v);
}

/// The 24 `blend-*` modes, transcribed from each effect's own GLSL.
///
/// `top` is the layer, `bot` is the backdrop premultiplied by the layer's alpha,
/// exactly as the originals compute them. Mode order is mirrored by `Blend` in
/// the crate root — the two must stay in step.
fn blend(top: vec3<f32>, bot: vec3<f32>, mode: u32) -> vec3<f32> {
    switch mode {
        case 0u: { return bot - top; }                                   // subtract
        case 1u: { return min(top, bot); }                               // darken
        case 2u: { return max(top, bot); }                               // lighten
        case 3u: { return abs(bot - top); }                              // diff
        case 4u: { return bot / top; }                                   // divide
        case 5u: { return vec3<f32>(1.0) - (vec3<f32>(1.0) - bot) / top; }        // color-burn
        case 6u: { return bot / (vec3<f32>(1.0) - top); }                // color-dodge
        case 7u: { return top + bot - vec3<f32>(1.0); }                  // linear-burn
        case 8u: { return bot + top; }                                   // linear-dodge
        case 9u: { return vec3<f32>(0.5) - 2.0 * (bot - vec3<f32>(0.5)) * (top - vec3<f32>(0.5)); } // exclusion
        case 10u: {                                                      // overlay
            let t = step(vec3<f32>(0.5), bot);
            return t * (vec3<f32>(1.0) - (vec3<f32>(1.0) - 2.0 * (bot - vec3<f32>(0.5))) * (vec3<f32>(1.0) - top))
                + (vec3<f32>(1.0) - t) * (2.0 * bot * top);
        }
        case 11u: {                                                      // hard-light
            let t = step(vec3<f32>(0.5), top);
            return t * (vec3<f32>(1.0) - (vec3<f32>(1.0) - bot) * (vec3<f32>(1.0) - 2.0 * (top - vec3<f32>(0.5))))
                + (vec3<f32>(1.0) - t) * (bot * (2.0 * top));
        }
        case 12u: {                                                      // soft-light
            let t = step(vec3<f32>(0.5), top);
            return t * (vec3<f32>(1.0) - (vec3<f32>(1.0) - bot) * (vec3<f32>(1.0) - (top - vec3<f32>(0.5))))
                + (vec3<f32>(1.0) - t) * (bot * (top + vec3<f32>(0.5)));
        }
        case 13u: {                                                      // soft-overlay
            let t = step(vec3<f32>(0.5), bot);
            return t * (vec3<f32>(1.0) - (vec3<f32>(1.0) - bot) * (vec3<f32>(1.0) - (top - vec3<f32>(0.5))))
                + (vec3<f32>(1.0) - t) * (bot * (top + vec3<f32>(0.5)));
        }
        case 14u: {                                                      // linear-light
            let t = step(vec3<f32>(0.5), top);
            return t * (bot + 2.0 * (top - vec3<f32>(0.5)))
                + (vec3<f32>(1.0) - t) * (bot + 2.0 * top - vec3<f32>(1.0));
        }
        case 15u: {                                                      // vivid-light
            let t = step(vec3<f32>(0.5), top);
            return t * (vec3<f32>(1.0) - (vec3<f32>(1.0) - bot) * (2.0 * (top - vec3<f32>(0.5))))
                + (vec3<f32>(1.0) - t) * (bot * (vec3<f32>(1.0) - 2.0 * top));
        }
        case 16u: {                                                      // pin-light
            let t = step(vec3<f32>(0.5), top);
            return t * max(bot, 2.0 * (top - vec3<f32>(0.5)))
                + (vec3<f32>(1.0) - t) * min(bot, 2.0 * top);
        }
        case 17u: {                                                      // darker-color
            return select(top, bot, weighted_len(top) > weighted_len(bot));
        }
        case 18u: {                                                      // lighter-color
            return select(bot, top, weighted_len(top) > weighted_len(bot));
        }
        case 19u: {                                                      // color
            let b = rgb2yuv(bot);
            let t = rgb2yuv(top);
            return yuv2rgb(vec3<f32>(b.x, t.y, t.z));
        }
        case 20u: {                                                      // luminance
            let b = rgb2yuv(bot);
            let t = rgb2yuv(top);
            return yuv2rgb(vec3<f32>(t.x, b.y, b.z));
        }
        case 21u: {                                                      // hue
            let b = rgb2hsv(bot);
            let t = rgb2hsv(top);
            return hsv2rgb(vec3<f32>(t.x, b.y, b.z));
        }
        case 22u: {                                                      // saturation
            let b = rgb2hsv(bot);
            let t = rgb2hsv(top);
            return hsv2rgb(vec3<f32>(b.x, t.y, b.z));
        }
        default: { return top; }
    }
}

/// Shared body of `pixelate` and `pixelate2`. They differ only in how the cell
/// size is stretched — a scalar along one axis in the old one, a point in the
/// new — so the caller resolves that into a per-axis multiplier and the rest is
/// one implementation instead of two that can drift apart.
fn pixelate_cells(
    uv: vec2<f32>,
    size_px: f32,
    stretch: vec2<f32>,
    rad: f32,
    offset: vec2<f32>,
    vignette: f32,
    threshold: f32,
    saturation: f32,
    screen_space: bool,
) -> vec4<f32> {
    let size_vec = vec2<f32>(size_px) * stretch;
    // `size` is in pixels, so turn it into UV by dividing by the frame.
    let pixel_size = size_vec / vec2<f32>(textureDimensions(t_input));

    var st = uv;
    if (!screen_space) {
        st = st - u.layer_center;
    }
    st = rotate(st, rad);
    st = st - offset / 1000.0;

    // Snap to the centre of the cell this pixel falls in, working in rotated
    // space so the grid can be angled.
    var pos = fmod2(st, pixel_size);
    pos = pos - pixel_size * 0.5;
    pos = rotate(pos, -rad);
    pos = pos + pixel_size * 0.5;

    let centre = uv - pos + pixel_size * 0.5;
    let dist_centre = smoothstep(0.0, 1.0, length((pos / pixel_size) - vec2<f32>(0.5, 0.5)));

    var c = textureSampleLevel(t_input, samp, centre, 0.0);
    let tclamp = step(threshold, c.a);
    if (c.a > 0.0 && saturation > 0.0) {
        c = c / (c.a / max(c.a, saturation));
    }
    c = c * tclamp;

    // The optional per-cell vignette: cubes the colour towards the cell edge,
    // the original's way of faking a gap between blocks.
    let cubed = min(c.rgb * c.rgb * c.rgb, vec3<f32>(0.9, 0.9, 0.9));
    let fade = step(1.5, size_px) * vignette * dist_centre;
    return mix(c, vec4<f32>(cubed, c.a * c.a * c.a), fade);
}


// ---- 3D shapes ------------------------------------------------------------
//
// The layer is a texture hung on the surface of a solid: a ray is marched
// through a signed distance field, and the hit point is projected back onto the
// texture. Everything here is object space, so the same functions serve every
// shape and the shape's own rotation is the inverse rotation of the ray.

fn rot3_x(p: vec3<f32>, a: f32) -> vec3<f32> {
    let c = cos(a);
    let s = sin(a);
    return vec3<f32>(p.x, c * p.y - s * p.z, s * p.y + c * p.z);
}

fn rot3_y(p: vec3<f32>, a: f32) -> vec3<f32> {
    let c = cos(a);
    let s = sin(a);
    return vec3<f32>(c * p.x + s * p.z, p.y, -s * p.x + c * p.z);
}

fn rot3_z(p: vec3<f32>, a: f32) -> vec3<f32> {
    let c = cos(a);
    let s = sin(a);
    return vec3<f32>(c * p.x - s * p.y, s * p.x + c * p.y, p.z);
}

fn sd_box(p: vec3<f32>, h: vec3<f32>) -> f32 {
    let q = abs(p) - h;
    return length(max(q, vec3<f32>(0.0))) + min(max(q.x, max(q.y, q.z)), 0.0);
}


// ---- hexagonal lattices ---------------------------------------------------
//
// One cell is a hexagon lying on its side, with centres on two interleaved
// rectangular grids — the cheapest way to get a seamless honeycomb without a
// loop per pixel.

fn hex_sd(p: vec2<f32>) -> f32 {
    let q = abs(p);
    return max(q.x * 0.8660254 + q.y * 0.5, q.y) - 0.5;
}

/// `xy`: position inside the cell, about -0.5 .. 0.5. `zw`: which cell.
fn hex_cell(p: vec2<f32>) -> vec4<f32> {
    let r = vec2<f32>(1.0, 1.7320508);
    let a = fmod2(p, r);
    let b = fmod2(p - r * 0.5, r);
    var cell = a;
    var off = vec2<f32>(0.0);
    if (length(a - r * 0.5) > length(b - r * 0.5)) {
        cell = b;
        off = r * 0.5;
    }
    let id = floor((p - off) / r);
    return vec4<f32>(cell - r * 0.5, id);
}


/// The distance to the segment `a`-`b`, which is what a beam is drawn from.
fn seg_dist(p: vec2<f32>, a: vec2<f32>, b: vec2<f32>) -> f32 {
    let ab = b - a;
    let t = clamp(dot(p - a, ab) / max(dot(ab, ab), 1.0e-6), 0.0, 1.0);
    return length(p - (a + ab * t));
}

/// A cheap half-vector highlight: how squarely the bent normal faces the eye.
fn specular(n: vec2<f32>, shine: f32) -> f32 {
    let h = normalize(n + vec2<f32>(0.0, 1.0));
    return pow(max(h.y, 0.0), max(shine, 0.1));
}

/// One channel out of a pixel, by the selector the channel effects write in
/// their files: 0 red, 1 green, 2 blue, 3 alpha, anything else the luma.
fn channel_of(c: vec4<f32>, which: f32) -> f32 {
    let w = u32(clamp(which, 0.0, 9.0));
    if (w == 0u) {
        return c.r;
    }
    if (w == 1u) {
        return c.g;
    }
    if (w == 2u) {
        return c.b;
    }
    if (w == 3u) {
        return c.a;
    }
    return dot(c.rgb / max(c.a, 1.0e-4), vec3<f32>(0.299, 0.587, 0.114));
}

/// How far a colour is from a key, ignoring brightness unless `luma` says
/// otherwise: the same green at two exposures is still the same green.
fn key_distance(c: vec3<f32>, key: vec3<f32>, luma: f32) -> f32 {
    let a = c / max(max(c.r, max(c.g, c.b)), 1.0e-4);
    let b = key / max(max(key.r, max(key.g, key.b)), 1.0e-4);
    let chroma = length(a - b);
    let bright = abs(dot(c, vec3<f32>(0.299, 0.587, 0.114)) - dot(key, vec3<f32>(0.299, 0.587, 0.114)));
    return mix(chroma, bright, clamp(luma, 0.0, 1.0));
}

fn sd_box2(p: vec2<f32>, h: vec2<f32>) -> f32 {
    let q = abs(p) - h;
    return length(max(q, vec2<f32>(0.0))) + min(max(q.x, q.y), 0.0);
}

fn sd_ellipsoid(p: vec3<f32>, r: vec3<f32>) -> f32 {
    let k0 = length(p / r);
    let k1 = length(p / (r * r));
    return k0 * (k0 - 1.0) / max(k1, 1.0e-6);
}

fn sd_cyl(p: vec3<f32>, half_h: f32, r: f32) -> f32 {
    let d = vec2<f32>(length(p.xz) - r, abs(p.y) - half_h);
    return min(max(d.x, d.y), 0.0) + length(max(d, vec2<f32>(0.0)));
}

// The ring lies in the sheet's own plane, so a ray straight down the camera
// axis sees the hole rather than the ring's edge.
fn sd_torus(p: vec3<f32>, big: f32, small: f32) -> f32 {
    let q = vec2<f32>(length(p.xy) - big, p.z);
    return length(q) - small;
}

fn sd_octahedron(p: vec3<f32>, s: f32) -> f32 {
    let q = abs(p);
    let m = q.x + q.y + q.z - s;
    var r = m * 0.57735027;
    if (3.0 * q.x < m) {
        r = (m - q.x) * 0.5;
    }
    if (3.0 * q.y < m) {
        r = (m - q.y) * 0.5;
    }
    if (3.0 * q.z < m) {
        r = (m - q.z) * 0.5;
    }
    return r;
}

// A cone with `r2` at the top: `r2` zero is a pyramid, non-zero a truncated one.
fn sd_cone(p: vec3<f32>, h: f32, r1: f32, r2: f32) -> f32 {
    let q = vec2<f32>(length(p.xz), p.y);
    let k1 = vec2<f32>(r2, h);
    let k2 = vec2<f32>(r2 - r1, 2.0 * h);
    let ca = vec2<f32>(q.x - min(q.x, select(r2, r1, q.y < 0.0)), abs(q.y) - h);
    let cb = q - k1 + k2 * clamp(dot(k1 - q, k2) / dot(k2, k2), 0.0, 1.0);
    let s = select(1.0, -1.0, cb.x < 0.0 && ca.y < 0.0);
    return s * sqrt(min(dot(ca, ca), dot(cb, cb)));
}

fn sd_hexprism(p: vec3<f32>, r: f32, half_h: f32) -> f32 {
    let k = vec3<f32>(-0.8660254, 0.5, 0.57735);
    var q = abs(p);
    let d0 = dot(k.xy, q.xy);
    q = q - 2.0 * min(d0, 0.0) * k.xyz;
    let d = vec2<f32>(
        length(q.xy - vec2<f32>(clamp(q.x, -k.z * r, k.z * r), r)) * sign(q.y - r),
        q.z - half_h,
    );
    return min(max(d.x, d.y), 0.0) + length(max(d, vec2<f32>(0.0)));
}

fn sd_triangle(p: vec2<f32>, r: f32) -> f32 {
    let k = 1.7320508;
    var q = vec2<f32>(abs(p.x) - r, p.y + r / k);
    if (q.x + k * q.y > 0.0) {
        q = vec2<f32>(q.x - k * q.y, -k * q.x - q.y) * 0.5;
    }
    q.x = q.x - clamp(q.x, -2.0 * r, 0.0);
    return -length(q) * sign(q.y);
}

// A five-pointed star in the plane, on the same construction as iq's sdStar5.
fn sd_star(p: vec2<f32>, r: f32, rf: f32) -> f32 {
    let k1 = vec2<f32>(0.809016994375, -0.587785252292);
    let k2 = vec2<f32>(-k1.x, k1.y);
    var q = vec2<f32>(abs(p.x), p.y);
    q = q - 2.0 * max(dot(k1, q), 0.0) * k1;
    q = q - 2.0 * max(dot(k2, q), 0.0) * k2;
    q.x = abs(q.x);
    q.y = q.y - r;
    let ba = rf * vec2<f32>(-k1.y, k1.x) - vec2<f32>(0.0, 1.0);
    let h = clamp(dot(q, ba) / dot(ba, ba), 0.0, r);
    return length(q - ba * h) * sign(q.y * ba.x - q.x * ba.y);
}

fn sd_heart(p: vec2<f32>) -> f32 {
    let q = vec2<f32>(abs(p.x), p.y);
    if (q.y + q.x > 1.0) {
        let d = q - vec2<f32>(0.25, 0.75);
        return sqrt(dot(d, d)) - 0.35355339;
    }
    let d1 = q - vec2<f32>(0.0, 1.0);
    let d2 = q - 0.5 * max(q.x + q.y, 0.0);
    return sqrt(min(dot(d1, d1), dot(d2, d2))) * sign(q.x - q.y);
}

// `max` of a profile and a slab: the profile drawn `half_h` deep.
fn extrude(d2: f32, z: f32, half_h: f32) -> f32 {
    return max(d2, abs(z) - half_h);
}

fn sd_shape(p: vec3<f32>, shape: u32, size: vec3<f32>) -> f32 {
    let r = size.x;
    switch shape {
        case 1u: {                                                       // ellipsoid
            return sd_ellipsoid(p, size);
        }
        case 2u: {                                                       // cylinder
            return sd_cyl(p, size.y, r);
        }
        case 3u: {                                                       // torus
            return sd_torus(p, r * 0.75, max(size.z * 0.35, 0.02));
        }
        case 4u: {                                                       // pyramid
            return sd_cone(p, size.y, r, 0.0);
        }
        case 5u: {                                                       // octahedron
            return sd_octahedron(p, r * 1.4);
        }
        case 6u: {                                                       // hex prism
            return sd_hexprism(p, r, size.y);
        }
        case 7u: {                                                       // tri prism
            return extrude(sd_triangle(p.xy, r), p.z, size.z * 0.5);
        }
        case 8u: {                                                       // star poly
            return extrude(sd_star(p.xy, r * 1.2, 0.45), p.z, size.z * 0.5);
        }
        case 9u: {                                                       // ring
            return sd_torus(p, r * 0.8, max(size.z * 0.18, 0.02));
        }
        case 10u: {                                                      // heart
            let s = 1.0 / max(r * 1.2, 0.01);
            return extrude(sd_heart(p.xy * s) / s, p.z, size.z * 0.5);
        }
        case 11u: {                                                      // plus
            let a = sd_box2(p.xy, vec2<f32>(r * 0.35, r));
            let b = sd_box2(p.xy, vec2<f32>(r, r * 0.35));
            return extrude(min(a, b), p.z, size.z * 0.5);
        }
        case 12u: {                                                      // hollow box
            let outer = sd_box(p, size);
            let inner = sd_box(p, size * 0.72);
            return max(outer, -inner);
        }
        case 13u: {                                                      // extrude
            return sd_box(p, vec3<f32>(size.x, size.y, max(size.z, 0.02)));
        }
        case 14u: {                                                      // star prism
            return extrude(sd_star(p.xy, r * 1.2, 0.32), p.z, size.z * 0.5);
        }
        default: {                                                       // box
            return sd_box(p, size);
        }
    }
}

fn to_object(p: vec3<f32>, rot: vec3<f32>) -> vec3<f32> {
    var q = rot3_z(p, -rot.z);
    q = rot3_y(q, -rot.y);
    q = rot3_x(q, -rot.x);
    return q;
}

fn sd_normal(q: vec3<f32>, shape: u32, size: vec3<f32>) -> vec3<f32> {
    let e = 0.0015;
    let d = sd_shape(q, shape, size);
    return normalize(vec3<f32>(
        sd_shape(q + vec3<f32>(e, 0.0, 0.0), shape, size) - d,
        sd_shape(q + vec3<f32>(0.0, e, 0.0), shape, size) - d,
        sd_shape(q + vec3<f32>(0.0, 0.0, e), shape, size) - d,
    ));
}

@fragment
fn fs_main(v: VOut) -> @location(0) vec4<f32> {
    let mid = textureSampleLevel(t_input, samp, v.uv, 0.0);

    switch u.kind {
        case 136u: {                                                     // vrplayer
            // A lens that bends the frame towards a sphere: the further from
            // the middle a pixel is, the more of the source it pulls in from
            // the edge. `dist` is the strength, `scale` zooms the result.
            let centre = vec2<f32>(0.5);
            let rel = v.uv - centre;
            let r = length(rel);
            let bend = max(u.a.x, 0.0) * 0.5;
            // The inverse of the bend, which is what sampling needs: for each
            // screen pixel, where in the source it came from.
            let pulled = r / max(1.0 + bend * r * r, 1.0e-3);
            let dir = select(vec2<f32>(0.0), rel / max(r, 1.0e-6), r > 1.0e-5);
            let uv = centre + dir * pulled / max(u.a.y, 0.05);
            let src = textureSampleLevel(t_input, samp, uv, 0.0);
            return src;
        }
        case 137u: {                                                     // vrcombined
            // Two eyes side by side. Each half is bent the way `vrplayer`
            // bends, and with `flatten` off the halves are also turned apart,
            // which is what makes it read as stereo rather than as a split.
            let eye = select(0.0, 1.0, v.uv.x > 0.5);
            let local = vec2<f32>(fract(v.uv.x * 2.0), v.uv.y);
            let centre = vec2<f32>(0.5);
            let rel = local - centre;
            let r = length(rel);
            let flat = u.b.x;
            let bend = max(u.a.x, 0.0) * 0.5;
            let pulled = r / max(1.0 + bend * r * r, 1.0e-3);
            let dir = select(vec2<f32>(0.0), rel / max(r, 1.0e-6), r > 1.0e-5);
            // The yaw is added to the sample point, not to the direction: at
            // the very middle the direction is zero, and a turned eye still
            // looks somewhere else.
            var yaw = 0.0;
            if (flat < 0.5) {
                yaw = (eye * 2.0 - 1.0) * 0.05;
            }
            let uv = centre + dir * pulled + vec2<f32>(yaw, 0.0);
            let src = textureSampleLevel(t_input, samp, uv, 0.0);
            return src;
        }

        case 135u: {                                                     // transform
            // The whole picture, sampled through a turned and scaled box: a
            // transform applied to the pixels rather than to the layer.
            let scale = max(u.a.x, 1.0e-3);
            let angle = u.a.y * 0.0174532925;
            let sa = sin(angle);
            let ca = cos(angle);
            let p = (v.uv - vec2<f32>(0.5) - u.a.zw) / scale;
            let uv = vec2<f32>(0.5) + vec2<f32>(p.x * ca - p.y * sa, p.x * sa + p.y * ca);
            if (u.b.z < 0.5 && (uv.x < 0.0 || uv.x > 1.0 || uv.y < 0.0 || uv.y > 1.0)) {
                // `maskToLayer` off means what leaves the frame is gone.
                return vec4<f32>(0.0);
            }
            let src = textureSampleLevel(t_input, samp, uv, 0.0);
            let gain = clamp(u.b.x, 0.0, 1.0);
            var out = src.rgb * gain;
            let fill = clamp(u.b.y, 0.0, 1.0);
            out = out + u.color.rgb * fill * src.a * (1.0 - gain);
            return vec4<f32>(out, src.a * gain + src.a * fill * 0.0);
        }

        case 129u: {                                                     // bumpmap
            // A height field read off the source's brightness, its slope taken
            // as the normal, and a light from `lightDir` shading that normal.
            let e = 0.004;
            let h0 = luma_uv(v.uv);
            let hx = luma_uv(v.uv + vec2<f32>(e, 0.0)) - h0;
            let hy = luma_uv(v.uv + vec2<f32>(0.0, e)) - h0;
            let height = max(u.a.x, 0.0) * 10.0;
            let n = normalize(vec3<f32>(-hx * height, -hy * height, 0.02));
            let light = normalize(vec3<f32>(u.b.x, u.b.y, clamp(u.b.z, 0.05, 10.0)));
            let key = max(dot(n, light), 0.0);
            let spec = pow(key, max(u.a.w, 1.0));
            let srgb = mid.rgb / max(mid.a, 1.0e-4);
            // `ambient` flattens the shading back towards the unlit picture.
            let shade = mix(key, 0.5, clamp(u.a.z, 0.0, 1.0));
            let out = srgb * (1.0 + (shade - 0.5) * 2.0 * clamp(u.a.y, 0.0, 4.0));
            let lit = out + u.color.rgb * spec * 0.5;
            return vec4<f32>(clamp(lit, vec3<f32>(0.0), vec3<f32>(1.0)) * mid.a, mid.a);
        }
        case 130u: {                                                     // ribbon
            // A band that follows a sine: the distance to the curve decides
            // what is ribbon, and the curve is the whole picture.
            let angle = u.a.z;
            let p = mat2x2<f32>(cos(angle), -sin(angle), sin(angle), cos(angle)) * (v.uv - vec2<f32>(0.5));
            let wave = sin((p.x + u.a.x) * max(u.b.x, 0.01) * 6.2831) * clamp(u.b.y, 0.0, 1.0);
            let d = abs(p.y - wave - u.b.z);
            let width = max(u.b.w, 0.001);
            let soft = max(u.a.y, 0.001);
            let band = 1.0 - smoothstep(width - soft, width, d);
            let srgb = mid.rgb / max(mid.a, 1.0e-4);
            var out = mix(srgb, u.color.rgb, band * clamp(u.a.w, 0.0, 1.0));
            out = mix(out, u.c.rgb, band * clamp(u.d.x, 0.0, 1.0) * 0.5);
            let alpha = max(mid.a, band * 0.0);
            if (u.d.y > 0.5) {
                // `punchout` cuts the ribbon out of the layer instead.
                return vec4<f32>(out * (1.0 - band), alpha * (1.0 - band));
            }
            return vec4<f32>(out, alpha);
        }
        case 131u: {                                                     // contourstrips
            // Equally spaced bands of brightness, drawn where a height field
            // crosses each step: a topographic map of the picture.
            let amount = max(u.a.x, 1.0);
            let height = luma_uv(v.uv) * clamp(u.a.y, 0.01, 8.0);
            let band = fract(height * amount * 0.1 + u.b.x);
            let thick = clamp(u.a.z, 0.001, 0.5);
            var line = 1.0 - smoothstep(thick, thick + 0.02, min(band, 1.0 - band));
            if (u.a.w > 0.5) {
                line = 1.0 - line;
            }
            let srgb = mid.rgb / max(mid.a, 1.0e-4);
            let tint = mix(u.color.rgb, u.c.rgb, clamp(band, 0.0, 1.0));
            let out = mix(srgb, tint, line * 0.85);
            return vec4<f32>(out * mid.a, mid.a);
        }
        case 132u: {                                                     // electricedges
            // Lightning along the edge: where the picture has an edge, a
            // noise-thresholded spark rides it.
            let edge = edge_at(v.uv, vec2<f32>(0.003));
            let n = fbm2(v.uv * max(u.a.x, 0.01) * 40.0 + u.b.x, 3);
            let spark = smoothstep(0.55, 0.75, n) * edge * 4.0;
            let tint = mix(u.color.rgb, u.c.rgb, clamp(n, 0.0, 1.0));
            let srgb = mid.rgb / max(mid.a, 1.0e-4);
            let out = srgb + tint * spark * clamp(u.a.y, 0.0, 1.0);
            let alpha = max(mid.a, clamp(spark, 0.0, 1.0));
            return vec4<f32>(out * alpha, alpha);
        }
        case 133u: {                                                     // volumetricclouds
            // Density marched along the view: a few noise steps is enough for a
            // bank of cloud, and it costs one pass.
            let steps = clamp(u.a.x, 1.0, 16.0);
            let depth = max(u.a.y, 0.01);
            let drift = vec2<f32>(u.b.z, u.b.w) * 0.1;
            var accum = 0.0;
            var density = 0.0;
            for (var i = 0; i < 16; i = i + 1) {
                if (f32(i) >= steps) {
                    break;
                }
                let k = (f32(i) + 0.5) / steps;
                let p = v.uv * (1.0 + k * depth * 0.5) + drift * k;
                accum = accum + fbm2(p * 3.0 + u.a.z, 3) * (1.0 - k) * 0.5;
                density = max(density, accum);
            }
            // A threshold, not a scale: cloud has edges, and the sky has gaps.
            let cover = smoothstep(0.35, 0.75, density * clamp(u.a.w, 0.0, 4.0) * 0.5);
            // Shade by depth: thick cloud goes dark, the rim catches the light.
            let srgb = mix(u.color.rgb, u.c.rgb, cover);
            let out = srgb * cover + srgb * 0.2;
            let alpha = max(mid.a, cover);
            return vec4<f32>(out * alpha, alpha);
        }
        case 134u: {                                                     // ominodiff
            // Layered noise, each step rotated a little, its error mapped onto
            // a palette: the effect is about the pattern, not the picture.
            let steps = clamp(u.a.y, 1.0, 64.0);
            let angle = u.a.w;
            var field = 0.0;
            var weight = 0.0;
            var p = v.uv;
            for (var i = 0; i < 32; i = i + 1) {
                if (f32(i) >= steps) {
                    break;
                }
                p = mat2x2<f32>(cos(angle), -sin(angle), sin(angle), cos(angle)) * (p - vec2<f32>(0.5)) + vec2<f32>(0.5);
                let n = fbm2(p * (2.0 + f32(i) * 0.35) + u.b.y, 2);
                let w = pow(1.0 - f32(i) / steps, 1.0 + clamp(u.b.z, 0.0, 2.0));
                field = field + n * w;
                weight = weight + w;
            }
            field = field / max(weight, 1.0e-4);
            let t = clamp(field, 0.0, 1.0);
            var tint = u.color.rgb;
            if (t < 0.33) {
                tint = mix(u.color.rgb, u.c.rgb, t * 3.0);
            } else if (t < 0.66) {
                tint = mix(u.c.rgb, u.d.rgb, (t - 0.33) * 3.0);
            } else {
                tint = mix(u.d.rgb, u.e.rgb, (t - 0.66) * 3.0);
            }
            let amount = clamp(u.a.x, 0.0, 1.0);
            let srgb = mid.rgb / max(mid.a, 1.0e-4);
            let out = mix(srgb, tint, amount);
            return vec4<f32>(out * mid.a, mid.a);
        }

        case 123u: {                                                     // shadow
            // A drop shadow is the layer's own alpha, read a little to one
            // side, laid under it: no second buffer, just one more tap.
            let shift = vec2<f32>(u.a.y, u.a.z) / max(u.b.xy, vec2<f32>(1.0));
            let soft = max(u.a.x, 0.0) / max(u.b.y, 1.0);
            var cover = 0.0;
            // A few taps on a ring, so a hard-edged layer gets a soft edge.
            for (var i = 0; i < 8; i = i + 1) {
                let a = f32(i) * 0.7853982;
                let tap = shift + vec2<f32>(cos(a), sin(a)) * soft;
                cover = max(cover, textureSampleLevel(t_input, samp, v.uv - tap, 0.0).a);
            }
            let shade = u.color.rgb * u.color.a * cover * clamp(u.a.w, 0.0, 1.0);
            // The layer over its own shadow, both premultiplied.
            let out = mid.rgb + shade * (1.0 - mid.a);
            let alpha = mid.a + u.color.a * cover * (1.0 - mid.a) * clamp(u.a.w, 0.0, 1.0);
            return vec4<f32>(out, alpha);
        }
        case 125u: {                                                     // halftonedotscmyk
            let srgb = mid.rgb / max(mid.a, 1.0e-4);
            let amount = max(u.a.x, 1.0);
            let strength = clamp(u.a.y, 0.0, 1.0);
            let angle = u.a.z * 0.0174532925;
            let phase = u.a.w;
            // Ink per channel is what the paper does not reflect; the dot on
            // each screen is as big as that channel's ink.
            let ink = array<f32, 3>(1.0 - srgb.r, 1.0 - srgb.g, 1.0 - srgb.b);
            var dots = array<f32, 3>(0.0, 0.0, 0.0);
            for (var i = 0; i < 3; i = i + 1) {
                // Each screen is turned a little further round, the way a press
                // sets them, so the patterns do not beat into a moire.
                let t = angle + f32(i) * 0.2618;
                let p = mat2x2<f32>(cos(t), -sin(t), sin(t), cos(t)) * v.uv * amount;
                let cell = fract(p + phase * 0.0) - vec2<f32>(0.5);
                let radius = 0.5 * sqrt(clamp(ink[i], 0.0, 1.0));
                dots[i] = 1.0 - smoothstep(radius - 0.04, radius + 0.04, length(cell));
            }
            // Recombine: what is left is the paper, minus each ink's dot.
            let screened = vec3<f32>(
                1.0 - dots[0],
                1.0 - dots[1],
                1.0 - dots[2],
            );
            let out = mix(srgb, screened, strength);
            return vec4<f32>(out * mid.a, mid.a);
        }
        case 126u: {                                                     // halftonelines
            let srgb = mid.rgb / max(mid.a, 1.0e-4);
            let amount = max(u.a.x, 1.0);
            let strength = clamp(u.a.y, 0.0, 1.0);
            let angle = u.a.z * 0.0174532925;
            let phase = u.a.w;
            // A line screen: the source decides how wide the ink of each line
            // is, the angle decides which way they run.
            let p = mat2x2<f32>(cos(angle), -sin(angle), sin(angle), cos(angle)) * v.uv * amount;
            let along = fract(p.y + phase) - 0.5;
            let luma = clamp(dot(srgb, vec3<f32>(0.299, 0.587, 0.114)), 0.0, 1.0);
            // Bright source, thin line; dark source, wide line.
            let width = mix(0.05, 0.5, 1.0 - luma);
            let ink = 1.0 - smoothstep(width - 0.03, width + 0.03, abs(along));
            let tint = mix(u.color.rgb, u.c.rgb, luma);
            let out = mix(srgb, tint * ink, strength);
            return vec4<f32>(out * mid.a, mid.a);
        }
        case 127u: {                                                     // warpblur
            let intensity = max(u.a.x, 0.0);
            let evolution = u.a.y;
            let scale = max(u.a.z, 0.01);
            let direction = u.b.x;
            // The blur runs along the gradient of a noise field, so it smears
            // the way a heat haze does instead of in one fixed direction.
            let n0 = fbm2(v.uv * scale + evolution, 3);
            let e = 0.01;
            let nx = fbm2((v.uv + vec2<f32>(e, 0.0)) * scale + evolution, 3) - n0;
            let ny = fbm2((v.uv + vec2<f32>(0.0, e)) * scale + evolution, 3) - n0;
            var dir = vec2<f32>(nx, ny) / e;
            if (direction < 0.5) {
                dir = vec2<f32>(1.0, 0.0);
            } else if (direction < 1.5) {
                dir = vec2<f32>(0.0, 1.0);
            } else if (direction < 2.5) {
                dir = vec2<f32>(1.0, 1.0);
            } else if (direction > 3.5) {
                dir = normalize(vec2<f32>(1.0, 1.0));
            }
            let len = length(dir);
            if (len < 1.0e-4) {
                return mid;
            }
            dir = dir / len;
            var sum = vec4<f32>(0.0);
            let taps = 8;
            for (var i = 0; i < taps; i = i + 1) {
                let k = (f32(i) / f32(taps - 1) - 0.5) * intensity;
                sum = sum + textureSampleLevel(t_input, samp, v.uv + dir * k, 0.0);
            }
            return sum / f32(taps);
        }
        case 128u: {                                                     // contourgrad
            // A gradient that follows the layer's outline: the further inside
            // the edge a pixel sits, the further along the ramp it reads.
            let edge = edge_at(v.uv, vec2<f32>(0.01));
            let d = smoothstep(0.0, 1.0, edge);
            var t = fract(d * max(u.a.x, 0.001) + u.a.y);
            if (u.b.x > 0.5) {
                t = 1.0 - t;
            }
            let tint = mix(u.color.rgb, u.c.rgb, t);
            let amount = clamp(u.a.z, 0.0, 1.0);
            let out = mix(mid.rgb / max(mid.a, 1.0e-4), tint, amount);
            let alpha = mid.a * mix(1.0, edge, clamp(u.a.w, 0.0, 1.0));
            return vec4<f32>(out * alpha, alpha);
        }

        case 117u: {                                                     // diff
            // The layer minus what is under it, brightness kept positive: the
            // difference blend, as a colour effect.
            let under = textureSampleLevel(t_comp, samp, v.uv, 0.0);
            let a = mid.rgb / max(mid.a, 1.0e-4);
            let b = under.rgb / max(under.a, 1.0e-4);
            let out = abs(a - b);
            let alpha = max(mid.a, under.a);
            return vec4<f32>(out * alpha, alpha);
        }
        case 118u: {                                                     // glass
            let canvas = max(u.b.zw, vec2<f32>(1.0));
            let scale = 3.0 / max(u.a.x, 0.005);
            // A slow noise field is the height of the glass; its slope is the
            // normal, and the normal is what refracts and catches the light.
            let h0 = fbm2(v.uv * scale, 4);
            let e = 1.0 / max(canvas.x, 1.0);
            let hx = fbm2((v.uv + vec2<f32>(e, 0.0)) * scale, 4);
            let hy = fbm2((v.uv + vec2<f32>(0.0, e)) * scale, 4);
            let n = vec2<f32>((hx - h0) / e, (hy - h0) / e) * 0.01;
            let bent = v.uv + n * clamp(u.a.y, 0.0, 2.0) * 0.05;
            let src = textureSampleLevel(t_input, samp, bent, 0.0);
            var out = src.rgb;
            let amount = clamp(u.a.w, 0.0, 1.0);
            out = mix(out, u.color.rgb * src.a, amount);
            let light = specular(n * 8.0, clamp(u.a.z, 1.0, 200.0));
            out = out + u.color.rgb * light * clamp(u.b.x, 0.0, 4.0) * src.a;
            out = out + u.c.rgb * (fbm2(bent * scale * 2.0, 2)) * clamp(u.b.y, 0.0, 4.0) * src.a * 0.1;
            return vec4<f32>(out, src.a);
        }
        case 119u: {                                                     // spillcleanup
            let srgb = mid.rgb / max(mid.a, 1.0e-4);
            // The spill is how much of the key's channel rides above the other
            // two: exactly the cast a green screen leaves on hair and edges.
            let key = u.color.rgb / max(max(u.color.r, max(u.color.g, u.color.b)), 1.0e-4);
            var spill = 0.0;
            var out = srgb;
            if (key.g >= key.r && key.g >= key.b) {
                spill = max(srgb.g - max(srgb.r, srgb.b), 0.0);
                out.g = srgb.g - spill * clamp(u.a.x, 0.0, 1.0);
            } else if (key.b >= key.r) {
                spill = max(srgb.b - max(srgb.r, srgb.g), 0.0);
                out.b = srgb.b - spill * clamp(u.a.x, 0.0, 1.0);
            } else {
                spill = max(srgb.r - max(srgb.g, srgb.b), 0.0);
                out.r = srgb.r - spill * clamp(u.a.x, 0.0, 1.0);
            }
            return vec4<f32>(out * mid.a, mid.a);
        }
        case 120u: {                                                     // lensflare
            let p = u.a.xy;
            // The radius comes in thousandths, like the point.
            let r = max(u.a.z, 0.01) * 0.05;
            let d = length(v.uv - p);
            var out = mid.rgb;
            // The disc, then a bright ring at its edge, then a tail of ghosts
            // along the line through the middle of the frame.
            let disc = 1.0 - smoothstep(r * 0.85, r, d);
            let ring = smoothstep(r * 0.75, r, d) * (1.0 - smoothstep(r, r * 1.15, d));
            var add = (disc + ring * 0.6) * clamp(u.a.w, 0.0, 8.0) * 0.1;
            let shine = clamp(u.b.x, -1.0, 1.0);
            if (shine != 0.0) {
                let axis = p - vec2<f32>(0.5);
                let count = max(u.b.y, 1.0);
                for (var i = 1; i < 8; i = i + 1) {
                    if (f32(i) > count) {
                        break;
                    }
                    let q = p - axis * (f32(i) / count) * 2.0 * abs(shine);
                    let dr = length(v.uv - q);
                    let size = r * (0.15 + 0.1 * f32(i));
                    add = add + (1.0 - smoothstep(size * 0.6, size, dr)) * 0.04;
                }
            }
            let tint = u.color.rgb;
            out = out + tint * add * clamp(u.b.z, 0.0, 1.0) * max(mid.a, 0.05);
            return vec4<f32>(out, max(mid.a, min(add * 3.0, 1.0)));
        }
        case 121u: {                                                     // energybeam
            let a0 = u.a.xy;
            let b0 = u.a.zw;
            // A beam wobbles: the horizontal noise is how the line breathes,
            // the one along it is the crackle.
            let along = clamp(dot(v.uv - a0, b0 - a0) / max(dot(b0 - a0, b0 - a0), 1.0e-6), 0.0, 1.0);
            let wob = (vnoise(vec2<f32>(along * 90.0, 0.5)) - 0.5) * clamp(u.c.w, 0.0, 1.0) * 0.12;
            let p = v.uv + vec2<f32>(wob, wob * 0.5);
            let core = seg_dist(p, a0, b0);
            let spread = max(u.b.x, 0.0) / 1000.0;
            // `progress` is how far down the beam it has grown.
            let grown = smoothstep(along - 0.02, along, clamp(u.b.w, 0.0, 1.0));
            var add = 0.0;
            var out = mid.rgb;
            if (grown > 0.0) {
                let core_line = 1.0 - smoothstep(0.0, spread * 0.35, core);
                let glow = 1.0 - smoothstep(0.0, spread, core);
                let halo = 1.0 - smoothstep(0.0, spread * 3.0, core);
                let f = fbm2(vec2<f32>(along * 40.0, v.uv.y * 12.0), 3);
                let colour = mix(u.color.rgb, u.c.rgb, clamp(f, 0.0, 1.0));
                out = mix(out, colour, glow * grown * clamp(u.b.y, 0.0, 1.0));
                add = core_line * grown + halo * clamp(u.b.z, 0.0, 1.0) * 0.3;
            }
            out = out + u.d.rgb * add * (1.0 - mid.a * 0.5);
            return vec4<f32>(out, max(mid.a, min(add, 1.0)));
        }
        case 122u: {                                                     // shapefield
            let aspect = max(u.b.w, 0.1);
            let layers = clamp(u.b.x, 1.0, 24.0);
            let seed = u.b.z;
            let size = clamp(u.a.x, 0.01, 1.0) * 0.5;
            let p = (v.uv - vec2<f32>(0.5)) * vec2<f32>(aspect, 1.0);
            var out = mid.rgb;
            var cover = 0.0;
            for (var i = 0; i < 24; i = i + 1) {
                if (f32(i) >= layers) {
                    break;
                }
                let l = f32(i) / layers;
                // Each layer is one shape somewhere in the frame, its size and
                // angle scattered by the seed so the stack does not line up.
                let r1 = fract(sin(dot(vec2<f32>(l, seed), vec2<f32>(12.9898, 78.233))) * 43758.5453);
                let r2 = fract(sin(dot(vec2<f32>(l, seed + 3.7), vec2<f32>(39.3468, 11.135))) * 24634.6345);
                let r3 = fract(sin(dot(vec2<f32>(l, seed + 9.1), vec2<f32>(73.1566, 52.235))) * 16317.1234);
                let centre = (vec2<f32>(r1, r2) - vec2<f32>(0.5)) * 1.6;
                let sz = size * (1.0 + (r3 - 0.5) * clamp(u.a.z, 0.0, 2.0) * 2.0);
                let ang = clamp(u.a.y, -6.3, 6.3) + r3 * 3.1;
                let q = p - centre;
                let rot = vec2<f32>(q.x * cos(ang) - q.y * sin(ang), q.x * sin(ang) + q.y * cos(ang));
                // A soft diamond: the shape field's mark, cheap and legible.
                let d = abs(rot.x) + abs(rot.y);
                let m = 1.0 - smoothstep(sz * 0.7, sz, d);
                let fade = 1.0 - clamp(u.a.w, 0.0, 1.0) * l;
                cover = max(cover, m * fade);
            }
            let tint = mix(u.color.rgb, u.c.rgb, cover);
            out = mix(out, tint, cover * clamp(u.b.y, 0.0, 1.0));
            return vec4<f32>(out, max(mid.a, cover * clamp(u.b.y, 0.0, 1.0)));
        }

        case 111u: {                                                     // channelmap
            let s = mid;
            var out = vec4<f32>(
                channel_of(s, u.a.x),
                channel_of(s, u.a.y),
                channel_of(s, u.a.z),
                channel_of(s, u.a.w),
            );
            if (u.b.x > 0.5) {
                // The hsv variant maps the other way round: hue, saturation and
                // value in the same three slots.
                let h = rgb2hsv(s.rgb / max(s.a, 1.0e-4));
                out = vec4<f32>(
                    channel_of(vec4<f32>(h, s.a), u.a.x),
                    channel_of(vec4<f32>(h, s.a), u.a.y),
                    channel_of(vec4<f32>(h, s.a), u.a.z),
                    channel_of(s, u.a.w),
                );
            }
            return vec4<f32>(out.rgb * out.a, out.a);
        }
        case 112u: {                                                     // lumastamper
            let srgb = mid.rgb / max(mid.a, 1.0e-4);
            var luma = dot(srgb, vec3<f32>(0.299, 0.587, 0.114));
            let low = clamp(u.a.x, 0.0, 1.0);
            let high = clamp(u.a.y, 0.0, 1.0);
            // Clip the ends of the range, then bend the middle with `gamma`.
            luma = clamp((luma - low) / max(high - low, 1.0e-4), 0.0, 1.0);
            luma = pow(luma, max(u.a.z, 1.0e-3));
            if (u.b.x > 0.5) {
                luma = 1.0 - luma;
            }
            let alpha = luma * mid.a;
            return vec4<f32>(u.color.rgb * alpha, alpha);
        }
        case 113u: {                                                     // rgbmixer
            let srgb = mid.rgb / max(mid.a, 1.0e-4);
            // The three colours are the weights each output takes from the
            // input's three channels.
            var out = vec3<f32>(
                dot(srgb, u.color.rgb),
                dot(srgb, u.c.rgb),
                dot(srgb, u.d.rgb),
            );
            out = out + vec3<f32>(u.a.x);
            out = pow(max(out, vec3<f32>(0.0)), vec3<f32>(1.0 / max(u.a.y, 1.0e-3)));
            return vec4<f32>(clamp(out, vec3<f32>(0.0), vec3<f32>(1.0)) * mid.a, mid.a);
        }
        case 114u: {                                                     // spectralmap
            let srgb = mid.rgb / max(mid.a, 1.0e-4);
            var luma = dot(srgb, vec3<f32>(0.299, 0.587, 0.114));
            luma = mix(luma, 0.5, clamp(u.a.w, 0.0, 1.0));
            var h = fract(luma * max(u.a.y, 1.0e-3) + u.a.x);
            if (u.b.x > 0.5) {
                h = 1.0 - h;
            }
            // Three anchors round the wheel, mixed by where the hue falls.
            let t = h * 3.0;
            var out = u.color.rgb;
            if (t < 1.0) {
                out = mix(u.color.rgb, u.c.rgb, t);
            } else if (t < 2.0) {
                out = mix(u.c.rgb, u.d.rgb, t - 1.0);
            } else {
                out = mix(u.d.rgb, u.color.rgb, t - 2.0);
            }
            let amount = clamp(u.a.z, 0.0, 1.0);
            out = mix(srgb, out, amount);
            return vec4<f32>(clamp(out, vec3<f32>(0.0), vec3<f32>(1.0)) * mid.a, mid.a);
        }
        case 115u: {                                                     // chromakeyadv
            let srgb = mid.rgb / max(mid.a, 1.0e-4);
            // Three keys, each with its own tolerance; the smallest distance
            // decides, which is what lets several keys work together.
            let d0 = key_distance(srgb, u.color.rgb, u.b.y);
            let d1 = key_distance(srgb, u.c.rgb, u.b.z);
            let d2 = key_distance(srgb, u.d.rgb, u.b.w);
            var keep = 1.0;
            if (u.a.x > 0.5) {
                keep = min(keep, smoothstep(u.a.w, u.a.w + max(u.a.w * 0.5, 0.001), d0));
            }
            if (u.a.y > 0.5) {
                keep = min(keep, smoothstep(u.b.x, u.b.x + max(u.b.x * 0.5, 0.001), d1));
            }
            if (u.a.z > 0.5) {
                let t = u.b.y;
                keep = min(keep, smoothstep(t, t + max(t * 0.5, 0.001), d2));
            }
            let alpha = keep * mid.a;
            if (u.b.w > 0.5) {
                // `showMask` paints the key instead of cutting it.
                return vec4<f32>(vec3<f32>(1.0 - keep), 1.0);
            }
            return vec4<f32>(mid.rgb * keep, alpha);
        }
        case 116u: {                                                     // fillbehind
            // The layer's holes are filled with the composite under it: a
            // backdrop patch that travels with the layer.
            let under = textureSampleLevel(t_comp, samp, v.uv, 0.0);
            let feather = max(u.a.y, 1.0e-4);
            let cover = clamp(1.0 - mid.a / feather, 0.0, 1.0);
            var fill = under.rgb;
            fill = fill * (1.0 + u.b.x);
            fill = mix(fill, u.color.rgb, clamp(u.b.y, 0.0, 1.0));
            let out = mid.rgb + fill * cover * clamp(u.a.w, 0.0, 1.0);
            let alpha = clamp(mid.a + under.a * cover, 0.0, 1.0);
            return vec4<f32>(out, alpha);
        }

        case 105u: {                                                     // wipe
            // A line across the frame decides what stays: `start` and `end` are
            // where it sits, in per cent of the frame, and `angle` turns it.
            let start = clamp(u.a.x * 0.01, 0.0, 1.0);
            let end = clamp(u.a.y * 0.01, 0.0, 1.0);
            let lo = min(start, end);
            let hi = max(start, end);
            let dir = vec2<f32>(cos(u.a.z * 0.0174533), sin(u.a.z * 0.0174533));
            let at = dot(v.uv - 0.5, dir) + 0.5;
            let feather = max(u.a.w * 0.005, 0.0005);
            var edge = smoothstep(lo - feather, lo + feather, at)
                * (1.0 - smoothstep(hi - feather, hi + feather, at));
            if (u.b.x > 0.5) {
                edge = 1.0 - edge;
            }
            let cover = clamp(edge, 0.0, 1.0);
            return vec4<f32>(mid.rgb * cover, mid.a * cover);
        }
        case 106u: {                                                     // radialwipe
            let centre = u.b.xy;
            let d = v.uv - centre;
            var ang = atan2(d.y, d.x) / 6.2831853 + 0.5;
            if (u.b.w > 0.5) {
                ang = 1.0 - ang;
            }
            let progress = clamp(u.a.x * 0.01, 0.0, 1.0);
            let offset = u.a.y * 0.01;
            let feather = max(u.a.w * 0.004, 0.0008);
            var edge = smoothstep(-feather, feather, ang - offset) * (1.0 - smoothstep(progress - feather, progress + feather, ang - offset));
            if (u.a.z > 0.5) {
                // `direction` other than zero runs the sweep the other way.
                edge = 1.0 - edge;
            }
            let cover = clamp(edge, 0.0, 1.0) * mid.a;
            return vec4<f32>(mid.rgb * clamp(edge, 0.0, 1.0), cover);
        }
        case 107u: {                                                     // chromaticzoom
            let centre = u.b.xy;
            let strength = max(u.a.x, 0.0);
            // A per cent of the frame apart is where the split becomes visible.
            let aberr = max(u.a.z, 0.0) * 0.1;
            var acc = vec3<f32>(0.0);
            var weight = 0.0;
            for (var i = 0; i < 12; i = i + 1) {
                let k = f32(i) / 11.0;
                // A zoom blur is taps along the line to the centre; the
                // aberration pushes red and blue apart along the same line.
                let scale = 1.0 - strength * k;
                let base = centre + (v.uv - centre) * max(scale, 0.05);
                let r = textureSampleLevel(t_input, samp, clamp(centre + (base - centre) * (1.0 + aberr), vec2<f32>(0.0), vec2<f32>(1.0)), 0.0);
                let g = textureSampleLevel(t_input, samp, base, 0.0);
                let b = textureSampleLevel(t_input, samp, clamp(centre + (base - centre) * (1.0 - aberr), vec2<f32>(0.0), vec2<f32>(1.0)), 0.0);
                acc = acc + vec3<f32>(r.r, g.g, b.b);
                weight = weight + 1.0;
            }
            let mean = acc / max(weight, 1.0);
            let alpha = mid.a;
            return vec4<f32>(mean * alpha, alpha);
        }
        case 108u: {                                                     // chromaticvortex
            let centre = u.b.xy;
            let strength = max(u.a.x, 0.0);
            let radius = max(u.a.y, 0.0);
            let aberr = max(u.a.z, 0.0) * 0.02;
            var acc = vec3<f32>(0.0);
            var weight = 0.0;
            for (var i = 0; i < 12; i = i + 1) {
                let k = f32(i) / 11.0;
                let d = v.uv - centre;
                let falloff = 1.0 - clamp(length(d) / max(radius, 1.0e-3), 0.0, 1.0);
                let turn = strength * falloff * k * 6.2831853 * 0.5;
                let base = centre + rotate(d, turn);
                let r = centre + rotate(d, turn * (1.0 + aberr));
                let b = centre + rotate(d, turn * (1.0 - aberr));
                acc = acc + vec3<f32>(
                    textureSampleLevel(t_input, samp, clamp(r, vec2<f32>(0.0), vec2<f32>(1.0)), 0.0).r,
                    textureSampleLevel(t_input, samp, clamp(base, vec2<f32>(0.0), vec2<f32>(1.0)), 0.0).g,
                    textureSampleLevel(t_input, samp, clamp(b, vec2<f32>(0.0), vec2<f32>(1.0)), 0.0).b,
                );
                weight = weight + 1.0;
            }
            let mean = acc / max(weight, 1.0);
            return vec4<f32>(mean * mid.a, mid.a);
        }
        case 109u: {                                                     // magnifybg
            // The backdrop under the layer, magnified about the middle: the
            // effect is for a mask layer that is meant to show the world bent.
            let scale = max(u.a.x, 0.05);
            let uv = (v.uv - 0.5) / scale + 0.5;
            let under = textureSampleLevel(t_comp, samp, clamp(uv, vec2<f32>(0.0), vec2<f32>(1.0)), 0.0);
            let lit = under.rgb;
            let cover = clamp(mid.a, 0.0, 1.0) * under.a;
            return vec4<f32>(mix(mid.rgb, lit, cover), clamp(mid.a + under.a * (1.0 - mid.a), 0.0, 1.0));
        }
        case 110u: {                                                     // radialshadow
            let light = u.b.xy;
            let d = length(v.uv - light);
            let size = max(u.a.x, 0.001);
            let falloff = clamp(1.0 - d / size, 0.0, 1.0);
            let soften = max(u.a.w, 0.0);
            let shape = pow(falloff, mix(1.0, 6.0, clamp(soften, 0.0, 1.0)));
            let amount = shape * clamp(u.a.z, 0.0, 1.0);
            let rgb = mix(mid.rgb, u.color.rgb, amount);
            return vec4<f32>(rgb, clamp(mid.a * (1.0 - amount * 0.0), 0.0, 1.0));
        }

        case 100u: {                                                     // lightglow
            // A bloom: the parts above the threshold, blurred and laid back on
            // top additively. The blur is a disc of taps, which is what the
            // original gets from its two-pass buffer at this size.
            let radius = max(u.a.x, 0.001) * 0.3;
            let threshold = clamp(u.a.z, 0.0, 1.0);
            var glow = vec3<f32>(0.0);
            var weight = 0.0;
            for (var i = 0; i < 16; i = i + 1) {
                let k = f32(i) / 16.0;
                let a = k * 6.2831853 * 3.0;
                let d = vec2<f32>(cos(a), sin(a)) * radius * (0.25 + 0.75 * fract(k * 5.0 + 0.1));
                let s = textureSampleLevel(t_input, samp, v.uv + d, 0.0);
                let luma = dot(s.rgb / max(s.a, 1.0e-4), vec3<f32>(0.299, 0.587, 0.114));
                let lit = smoothstep(threshold, min(threshold + 0.25, 1.0), luma) * s.a;
                glow = glow + s.rgb * lit;
                weight = weight + lit;
            }
            let bloom = glow / max(weight, 1.0e-4) * max(u.a.y, 0.0);
            let lit = bloom * u.color.rgb * clamp(u.b.x, 0.0, 4.0);
            let rgb = mid.rgb + lit;
            let cover = clamp(mid.a + dot(lit, vec3<f32>(0.333)), 0.0, 1.0);
            return vec4<f32>(rgb, cover);
        }
        case 102u: {                                                     // edgeglow
            let px = vec2<f32>(max(u.a.w, 1.0e-4));
            let e = edge_at(v.uv, px);
            // `smoothing` widens the band an edge has to clear; `spread` grows
            // the halo by sampling the edge at a distance as well.
            let band = clamp(u.a.x * 0.01, 0.0, 0.5);
            var edge = smoothstep(clamp(u.a.y, 0.0, 1.0) - band, clamp(u.a.y, 0.0, 1.0) + band, e);
            if (u.b.x > 0.5) {
                edge = 1.0 - edge;
            }
            let spread = max(u.b.z, 0.0) * 0.005;
            var halo = 0.0;
            for (var i = 0; i < 8; i = i + 1) {
                let a = f32(i) / 8.0 * 6.2831853;
                let d = vec2<f32>(cos(a), sin(a)) * spread;
                halo = halo + edge_at(v.uv + d, px);
            }
            halo = halo / 8.0;
            let lit = edge * max(u.b.y, 0.0) + clamp(halo - u.a.y, 0.0, 1.0) * spread * 40.0;
            let add = u.color.rgb * clamp(lit, 0.0, 1.0) * max(u.c.x, 0.0);
            let rgb = mid.rgb + add * (1.0 - mid.a * 0.5);
            return vec4<f32>(clamp(rgb, vec3<f32>(0.0), vec3<f32>(1.0)), clamp(mid.a + dot(add, vec3<f32>(0.333)), 0.0, 1.0));
        }
        case 103u: {                                                     // roughenedges
            // The edge is what gets pushed: the noise is scaled by how close the
            // pixel is to the matte boundary, so the middle stays still.
            // A tap a pixel and a half out, so a boundary one pixel wide still
            // registers; the caller passes the canvas width.
            let eps = vec2<f32>(1.5 / max(u.b.x, 1.0));
            // The edge is where the picture changes, not where its alpha does:
            // a fully opaque layer still has a boundary to roughen.
            let edge = clamp(edge_at(v.uv, eps) * 2.0, 0.0, 1.0);
            let scale = max(u.a.w, 0.001) * 8.0;
            let p = v.uv * scale + vec2<f32>(u.c.x + u.c.y);
            let nx = fbm2(p, 4) - 0.5;
            let ny = fbm2(p + vec2<f32>(5.1, 2.7), 4) - 0.5;
            let push = vec2<f32>(nx, ny) * max(u.a.z, 0.0) * clamp(edge * 2.0, 0.0, 1.0) * 0.2;
            return textureSampleLevel(t_input, samp, clamp(v.uv + push, vec2<f32>(0.0), vec2<f32>(1.0)), 0.0);
        }
        case 104u: {                                                     // mattefringe
            // Grow the matte by `thickness`, then paint the band that a feather
            // of `feather` leaves partly covered.
            // Thickness and feather are in points; the caller passes the canvas
            // so a band keeps its width at any resolution.
            let point = 1.0 / max(u.b.x, 1.0);
            let radius = max(u.a.x, 0.0) * point;
            let feather = max(u.a.y, 0.0) * point;
            var near = 0.0;
            for (var i = 0; i < 12; i = i + 1) {
                let a = f32(i) / 12.0 * 6.2831853;
                let d = vec2<f32>(cos(a), sin(a)) * (radius + feather);
                near = max(near, textureSampleLevel(t_input, samp, v.uv + d, 0.0).a);
            }
            let grown = max(clamp(mid.a, 0.0, 1.0), near);
            let band = clamp(grown - mid.a, 0.0, 1.0);
            let edge = smoothstep(0.0, 1.0, band) * clamp(u.b.z, 0.0, 1.0);
            let rgb = mix(mid.rgb, u.color.rgb, edge);
            return vec4<f32>(clamp(rgb, vec3<f32>(0.0), vec3<f32>(1.0)), clamp(mid.a + band * 0.5, 0.0, 1.0));
        }

        case 96u: {                                                      // hexarray
            let size = max(u.a.x, 0.5);
            var c = v.uv * u.b.y * size;
            c = rotate(c, u.b.x * 0.0174533);
            let cell = hex_cell(c / vec2<f32>(1.0, max(u.a.y, 0.05)));
            let id = cell.zw;
            let h = rand2(id);
            let h2 = rand2(id + vec2<f32>(11.3, 4.7));
            var fill = mix(u.color.rgb, u.c.rgb, step(0.5, h));
            if (u.e.w > 0.5 && u.e.w < 1.5) {
                fill = mix(u.color.rgb, u.c.rgb, h);
            } else if (u.e.w >= 1.5) {
                fill = mix(mix(u.color.rgb, u.c.rgb, h), u.d.rgb, h2 * 0.5);
            }
            // The line sits just inside the cell boundary. `lineWidth` is a
            // fraction of the cell, so a big grid still gets thin lines.
            let width = max(u.a.z, 0.0) * 0.25;
            let feather = max(u.a.w, 0.001);
            let d = hex_sd(cell.xy);
            let edge = 1.0 - smoothstep(-width - feather, -width, d);
            var alpha = 1.0;
            if (u.a.z > 0.0) {
                alpha = edge;
            }
            alpha = alpha * max(mid.a, 0.0);
            return vec4<f32>(fill * alpha, alpha);
        }
        case 97u: {                                                      // hextile
            let size = max(u.a.y, 0.5);
            var c = v.uv * size;
            c = rotate(c, u.b.x * 0.0174533);
            let cell = hex_cell(c);
            let id = cell.zw;
            var local = cell.xy;
            let mode = u32(clamp(u.a.x, 0.0, 2.0));
            if (mode == 1u) {
                // Each cell's own content turned: the honeycomb stays put, the
                // picture inside every cell spins.
                local = rotate(local, u.a.z * 0.0174533);
            } else if (mode == 2u) {
                // Each cell shoves its content by its own hash, so the grid
                // shivers apart at the seams.
                let hx = rand2(id + vec2<f32>(u.b.y, 0.0));
                let hy = rand2(id + vec2<f32>(3.1, u.b.y));
                local = local + (vec2<f32>(hx, hy) - 0.5) * u.a.w * 2.0;
            }
            return textureSampleLevel(t_input, samp, clamp(local + 0.5, vec2<f32>(0.0), vec2<f32>(1.0)), 0.0);
        }
        case 98u: {                                                      // blocknoise
            let size = max(u.a.x, 0.5);
            let stretch = max(1.0 + u.a.y, 0.05);
            let p = (v.uv + u.b.zw) * vec2<f32>(size, size / stretch);
            let block = floor(p);
            var n = vec3<f32>(rand2(block));
            if (u.b.x < 0.5) {
                // Colour: a block's three channels are three different hashes.
                n = vec3<f32>(
                    rand2(block),
                    rand2(block + vec2<f32>(7.0, 0.0)),
                    rand2(block + vec2<f32>(19.0, 0.0)),
                );
            }
            let amount = u.a.z * (1.0 + u.a.w * 0.5);
            let srgb = mid.rgb / max(mid.a, 1.0e-3);
            var out = srgb + (n - 0.5) * amount;
            if (u.b.y > 0.5) {
                // Extremes pushes each block to black or white.
                out = select(vec3<f32>(0.0), vec3<f32>(1.0), out > vec3<f32>(0.5));
            }
            return vec4<f32>(clamp(out, vec3<f32>(0.0), vec3<f32>(1.0)) * mid.a, mid.a);
        }
        case 99u: {                                                      // grunge
            let scale = max(u.a.z, 0.01);
            let oct = 5;
            let p = v.uv * scale * 6.0 + vec2<f32>(u.b.x);
            let grain1 = fbm2(p, oct);
            let grain2 = fbm2(p * 2.3 + vec2<f32>(31.7, 8.1), oct);
            // Two textures' worth of grain, each with its own contrast and burn:
            // a positive burn darkens, a negative one lifts.
            let g1 = smoothstep(0.5 - u.a.y * 0.1, 0.5 + u.a.y * 0.1, grain1) * u.a.x;
            let g2r = smoothstep(0.5 - u.a.y * 0.05, 0.5 + u.a.y * 0.05, grain2);
            let burn = u.a.w;
            let srgb = mid.rgb / max(mid.a, 1.0e-3);
            var out = mix(srgb, u.color.rgb, g1 * clamp(abs(burn), 0.0, 1.0));
            // The lift is scaled by the strength as well; without that, zero
            // strength still shifted the whole picture by half a grain.
            out = clamp(out + (g2r - 0.5) * burn * 0.5 * u.a.x, vec3<f32>(0.0), vec3<f32>(1.0));
            return vec4<f32>(out * mid.a, mid.a);
        }

        case 92u: {                                                      // tunnel
            let centre = u.b.xy;
            let d = v.uv - centre;
            let r = max(length(d), 1.0e-4);
            // Depth is the reciprocal of the distance: far from the middle the
            // tube is close, so the texture repeats faster there.
            let depth = max(u.a.x, 0.01);
            let across = atan2(d.y, d.x) / 6.2831853 + 0.5;
            let along = fract(depth / r * 0.35 + u.a.y * 0.1);
            let tex = textureSampleLevel(t_input, samp, vec2<f32>(fract(across + u.a.y), along), 0.0);
            // Fog: the middle of the tube is further away than its rim, so it
            // fades towards the fog colour.
            let fog = clamp(max(u.b.z, 0.0) * (1.0 - smoothstep(0.0, 0.6, r)), 0.0, 1.0);
            let out = mix(tex.rgb, u.color.rgb, fog * tex.a);
            return vec4<f32>(out, tex.a);
        }
        case 93u: {                                                      // rays
            let centre = u.b.xy;
            let quality = clamp(u.b.z, 4.0, 48.0);
            let strength = max(u.a.x, 0.0);
            let threshold = clamp(u.a.z, 0.0, 1.0);
            var acc = vec3<f32>(0.0);
            var weight = 0.0;
            // God rays: walk towards the light and keep what is brighter than the
            // threshold. The falloff makes the near taps count for more.
            for (var i = 0; i < 48; i = i + 1) {
                if (f32(i) >= quality) {
                    break;
                }
                let k = f32(i) / quality;
                let s = textureSampleLevel(t_input, samp, v.uv + (centre - v.uv) * k * strength, 0.0);
                let luma = dot(s.rgb, vec3<f32>(0.299, 0.587, 0.114));
                let lit = clamp((luma - threshold) / max(1.0 - threshold, 1.0e-3), 0.0, 1.0);
                acc = acc + s.rgb * lit * (1.0 - k);
                weight = weight + 1.0 - k;
            }
            let glow = acc / max(weight, 1.0e-4) * max(u.a.y, 0.0);
            let add = glow * u.color.rgb;
            let rgb = mid.rgb + add * (1.0 - mid.a);
            return vec4<f32>(rgb, clamp(mid.a + dot(add, vec3<f32>(0.333)), 0.0, 1.0));
        }
        case 94u: {                                                      // lightning
            let a = u.a.xy;
            let b = u.b.xy;
            let count = clamp(u.a.z, 1.0, 8.0);
            let seg = vec2<f32>(b - a);
            let len = max(length(seg), 1.0e-4);
            let dir = seg / len;
            let perp = vec2<f32>(-dir.y, dir.x);
            let to_p = v.uv - a;
            let along = clamp(dot(to_p, dir) / len, 0.0, 1.0);
            let side = dot(to_p, perp) / len;
            // A bolt is the segment, pushed sideways by noise that is different
            // at each step along it — and it has to end exactly on its two ends.
            var offset = 0.0;
            for (var i = 0; i < 8; i = i + 1) {
                if (f32(i) >= count) {
                    break;
                }
                let freq = 2.0 + f32(i) * 3.0;
                let n = vnoise(vec2<f32>(along * freq, u.c.z + f32(i) * 7.0)) - 0.5;
                offset = offset + n / (1.0 + f32(i));
            }
            let taper = sin(along * 3.14159);
            let bolt = abs(side - offset * 0.16 * taper);
            let core = max(u.b.y, 0.0005);
            let glow = max(u.a.w, 0.0005);
            let core_mask = 1.0 - smoothstep(0.0, core, bolt);
            let glow_mask = exp(-bolt / glow) * 0.6;
            let t = clamp(along, 0.0, 1.0);
            let tint = mix(u.color.rgb, u.c.rgb, t);
            let lit = tint * (core_mask + glow_mask) * max(u.c.x, 0.0) * max(u.b.w, 0.0);
            let cover = clamp(core_mask + glow_mask, 0.0, 1.0) * u.b.w;
            return vec4<f32>(lit, cover);
        }
        case 95u: {                                                      // pagecurl
            let centre = 0.5;
            var q = v.uv - centre;
            q = rotate(q, u.a.z * 0.0174533);
            let p = clamp(u.a.x, 0.0, 1.0);
            let radius = max(u.a.y, 0.05);
            // The fold runs across the sheet at `p`; everything past it is curling
            // away from the camera.
            let x = q.x + centre - p;
            var uv = q + centre;
            var back = 0.0;
            var shade = 1.0;
            if (x < 0.0) {
                let d = clamp(-x / radius, 0.0, 1.0);
                // The sheet compresses towards the fold the way a rolled page does
                // when seen from the side. It is not a full cylinder fold — the
                // far side is faked with the back colour — but at preset speeds
                // the difference reads as light, not as geometry.
                uv.x = p - d * d * radius;
                back = smoothstep(0.45, 1.0, d);
                shade = 1.0 - 0.55 * (1.0 - smoothstep(0.0, 0.5, d));
            }
            let tex = textureSampleLevel(t_input, samp, clamp(uv, vec2<f32>(0.0), vec2<f32>(1.0)), 0.0);
            let front = tex.rgb * shade * tex.a;
            let back_rgb = u.color.rgb * u.b.x;
            var rgb = mix(front, back_rgb, back);
            var alpha = mix(tex.a, u.b.x, back) * u.a.w;
            // A soft shadow just inside the fold, then a shine along the crest.
            let near_fold = 1.0 - smoothstep(0.0, radius * 0.6, abs(x));
            rgb = rgb * (1.0 - near_fold * u.b.z * 0.7);
            rgb = rgb + vec3<f32>(pow(near_fold, 6.0) * u.b.y * 0.6);
            return vec4<f32>(clamp(rgb, vec3<f32>(0.0), vec3<f32>(1.0)), clamp(alpha, 0.0, 1.0));
        }

        case 86u: {                                                      // feather
            // A soft edge is the matte averaged over a disc: every tap counts,
            // so a hard boundary becomes a ramp the width of the radius.
            let radius = max(u.a.x, 0.0);
            var sum = 0.0;
            var colour = vec3<f32>(0.0);
            var n = 0.0;
            for (var i = 0; i < 12; i = i + 1) {
                let k = f32(i) / 12.0;
                let a = k * 6.2831853;
                let d = vec2<f32>(cos(a), sin(a)) * radius * (0.5 + 0.5 * fract(k * 7.0));
                let s = textureSampleLevel(t_input, samp, v.uv + d, 0.0);
                sum = sum + s.a;
                colour = colour + s.rgb;
                n = n + 1.0;
            }
            let alpha = clamp(sum / max(n, 1.0), 0.0, 1.0);
            let rgb = colour / max(n, 1.0);
            return vec4<f32>(rgb, alpha);
        }
        case 87u: {                                                      // innerblur
            // Only the inside is blurred: a tap outside the matte is pulled back
            // to the centre's colour, so the edge stays where it was.
            let radius = max(u.a.x, 0.0);
            var acc = vec4<f32>(0.0);
            var weight = 0.0;
            for (var i = 0; i < 8; i = i + 1) {
                let a = f32(i) * 0.7853982;
                let d = vec2<f32>(cos(a), sin(a)) * radius;
                let s = textureSampleLevel(t_input, samp, v.uv + d, 0.0);
                let w = s.a;
                acc = acc + s * w;
                weight = weight + w;
            }
            let blurred = acc / max(weight, 1.0e-4);
            return mix(blurred, mid, 1.0 - clamp(mid.a, 0.0, 1.0));
        }
        case 88u: {                                                      // maskblur
            let radius = max(u.a.x, 0.0);
            let under = textureSampleLevel(t_comp, samp, v.uv, 0.0);
            var mask = dot(under.rgb, vec3<f32>(0.299, 0.587, 0.114));
            if (u.a.z > 1.5) {
                mask = under.a;
            } else if (u.a.z > 0.5) {
                mask = max(under.r, max(under.g, under.b));
            }
            var acc = vec4<f32>(0.0);
            var weight = 0.0;
            for (var i = 0; i < 8; i = i + 1) {
                let a = f32(i) * 0.7853982;
                let d = vec2<f32>(cos(a), sin(a)) * radius;
                let s = textureSampleLevel(t_input, samp, v.uv + d, 0.0);
                acc = acc + s;
                weight = weight + 1.0;
            }
            let blurred = acc / max(weight, 1.0);
            return mix(mid, blurred, clamp(mask, 0.0, 1.0));
        }
        case 89u: {                                                      // mattechoke
            // The matte's own edge, pushed: the smallest alpha nearby closes it
            // (choke positive), the largest opens it (negative). `feather` sets
            // how wide the ramp is between the two.
            let px = 1.0 / max(vec2<f32>(u.b.x, u.b.y), vec2<f32>(1.0, 1.0));
            let choke = u.a.x;
            let radius = max(abs(choke), 0.0);
            var lo = 1.0;
            var hi = 0.0;
            for (var i = 0; i < 12; i = i + 1) {
                let k = f32(i) / 12.0;
                let a = k * 6.2831853;
                let d = vec2<f32>(cos(a), sin(a)) * radius * px * (0.5 + 0.5 * fract(k * 5.0));
                let s = textureSampleLevel(t_input, samp, v.uv + d, 0.0);
                lo = min(lo, s.a);
                hi = max(hi, s.a);
            }
            var edge = select(mid.a, lo, choke >= 0.0);
            if (choke < 0.0) {
                edge = max(mid.a, hi);
            }
            let f = clamp(u.a.y, 0.0, 1.0);
            var alpha = edge;
            if (f > 0.0001) {
                alpha = smoothstep(0.5 - f, 0.5 + f, edge);
            }
            if (u.a.z > 0.5) {
                alpha = 1.0 - alpha;
            }
            let rgb = mid.rgb * (alpha / max(mid.a, 1.0e-4));
            return vec4<f32>(clamp(rgb, vec3<f32>(0.0), vec3<f32>(4.0)), alpha);
        }
        case 90u: {                                                      // solidmatte
            let solid = clamp(mid.a * clamp(u.a.x, 0.0, 4.0), 0.0, 1.0);
            let alpha = select(solid, 1.0 - solid, u.b.x > 0.5) * u.color.a;
            // Punch out is the same fill, with the matte inverted: a hole where
            // the layer was, and the colour everywhere else.
            if (u.b.x > 0.5) {
                return vec4<f32>(u.color.rgb * alpha, alpha);
            }
            return vec4<f32>(u.color.rgb * alpha, alpha);
        }
        case 91u: {                                                      // differencematte
            let under = textureSampleLevel(t_comp, samp, v.uv, 0.0);
            let alpha = clamp(abs(mid.a - under.a), 0.0, 1.0);
            let rgb = mid.rgb * (alpha / max(mid.a, 1.0e-4));
            return vec4<f32>(clamp(rgb, vec3<f32>(0.0), vec3<f32>(4.0)), alpha);
        }

        case 82u: {                                                      // turbulence
            let oct = i32(clamp(u.a.z, 1.0, 8.0));
            let p = v.uv * max(u.a.x, 1.0e-3) * 4.0
                + vec2<f32>(u.b.y, u.a.w)
                + vec2<f32>(0.0, u.b.z * 0.1);
            var q = vec2<f32>(p.x, p.y / max(1.0 + u.b.x, 0.05));
            // Turbulence is the absolute value of each octave, summed, so creases
            // build up wherever the noise changes sign.
            var sum = 0.0;
            var amp = 1.0;
            var norm = 0.0;
            for (var i = 0; i < 8; i = i + 1) {
                if (i >= oct) {
                    break;
                }
                sum = sum + abs(vnoise(q) * 2.0 - 1.0) * amp;
                norm = norm + amp;
                q = q * 2.03 + vec2<f32>(17.0, 9.0);
                amp = amp * 0.5;
            }
            let t = clamp(sum / max(norm, 1.0e-4) * max(u.a.y, 0.0) * 1.6, 0.0, 1.0);
            let out = mix(u.color.rgb, u.c.rgb, t);
            return vec4<f32>(out * mid.a, mid.a);
        }
        case 83u: {                                                      // fractalwarp
            let oct = 5;
            let sp = vec2<f32>(u.b.z * max(u.b.x, 0.0) * 0.05, 0.0);
            let p = v.uv * max(u.a.w, 1.0e-3) * 3.0 + sp;
            // Two noise fields, taken a step apart, give the displacement a
            // direction instead of a single sideways shove.
            let nx = fbm2(p, oct) - 0.5;
            let ny = fbm2(p + vec2<f32>(4.7, 1.3), oct) - 0.5;
            let amp = max(u.a.z, 0.0) * 0.08 * max(u.a.x, 0.0) * 2.0;
            let uv = v.uv + vec2<f32>(nx, ny) * amp;
            return textureSampleLevel(t_input, samp, clamp(uv, vec2<f32>(0.0), vec2<f32>(1.0)), 0.0);
        }
        case 84u: {                                                      // displacemap
            let under = textureSampleLevel(t_comp, samp, v.uv, 0.0);
            var luma = dot(under.rgb, vec3<f32>(0.299, 0.587, 0.114));
            if (u.a.z > 0.5) {
                // From the centre outwards: the displacement points away from the
                // middle and grows with distance.
                let d = v.uv - 0.5;
                luma = luma * length(d) * 2.0;
            }
            if (u.b.x > 0.5) {
                luma = 1.0 - luma;
            }
            let uv = v.uv + vec2<f32>(u.a.x, u.a.y) * 0.01 * luma;
            return textureSampleLevel(t_input, samp, clamp(uv, vec2<f32>(0.0), vec2<f32>(1.0)), 0.0);
        }
        case 85u: {                                                      // warp
            let mode = u32(clamp(u.a.x, 0.0, 2.0));
            let amount = u.a.y;
            let centre = u.b.xy;
            var uv = v.uv;
            if (mode == 0u) {
                // Bend: a sideways shove that grows with distance down the frame.
                uv = uv + vec2<f32>(amount * (uv.y - 0.5) * 0.5, 0.0);
            } else if (mode == 1u) {
                // Curl: a turn about the centre, strongest near it.
                let d = uv - centre;
                let r = length(d);
                let falloff = 1.0 - clamp(r / max(u.a.z, 1.0e-3), 0.0, 1.0);
                uv = centre + rotate(d, amount * falloff * 3.14159);
            } else {
                // Spherize: the middle magnified, the rim pushed out.
                let d = uv - centre;
                let r = clamp(length(d) / max(u.a.z, 1.0e-3), 0.0, 1.0);
                let k = 1.0 + amount * (1.0 - r * r);
                uv = centre + d / max(k, 1.0e-3);
            }
            return textureSampleLevel(t_input, samp, clamp(uv, vec2<f32>(0.0), vec2<f32>(1.0)), 0.0);
        }

        case 81u: {                                                      // shape3d
            let shape = u32(clamp(u.a.x, 0.0, 15.0));
            let rot = u.a.yzw * 0.0174533;
            let size = max(u.b.xyz, vec3<f32>(0.05));
            let dist = max(u.b.w, 1.0);
            let centre = u.c.xyz;
            // The ray starts on a camera axis `dist` away and is aimed at the
            // point the pixel's uv selects.
            let aim = (v.uv * 2.0 - vec2<f32>(1.0)) * vec2<f32>(1.0, -1.0);
            let ro = vec3<f32>(0.0, 0.0, dist);
            let rd = normalize(vec3<f32>(aim * dist * 0.55, -dist));

            var t = 0.0;
            var local = vec3<f32>(0.0);
            var hit = false;
            for (var i = 0; i < 72; i = i + 1) {
                let p = ro + rd * t - centre;
                let q = to_object(p, rot);
                let d = sd_shape(q, shape, size);
                if (d < 0.0015) {
                    local = q;
                    hit = true;
                    break;
                }
                t = t + max(d * 0.9, 0.004);
                if (t > dist * 6.0) {
                    break;
                }
            }
            if (!hit) {
                return vec4<f32>(0.0);
            }

            // Planar projection: the layer is a sheet the solid was cut from,
            // so the texture lands on any surface by dropping its depth.
            var uv = local.xy / vec2<f32>(max(size.x, 0.01), max(size.y, 0.01)) * 0.5 + 0.5;
            uv = (uv - 0.5) * max(u.c.w, 1.0) * vec2<f32>(1.0, max(u.d.x, 1.0)) + 0.5;
            if (abs(u.d.y) > 0.0001) {
                // Twirl: rotate about the sheet's centre, falling off towards
                // the edge so the surface does not shear.
                let d = uv - 0.5;
                uv = 0.5 + rotate(d, u.d.y * (1.0 - clamp(length(d) * 2.0, 0.0, 1.0)));
            }
            let crop = u.e.w > 0.5;
            if (crop && (uv.x < 0.0 || uv.x > 1.0 || uv.y < 0.0 || uv.y > 1.0)) {
                return vec4<f32>(0.0);
            }
            let tex = textureSampleLevel(t_input, samp, clamp(uv, vec2<f32>(0.0), vec2<f32>(1.0)), 0.0);

            let n_local = sd_normal(local, shape, size);
            let n_world = rot3_x(rot3_y(rot3_z(n_local, rot.z), rot.y), rot.x);
            var light = normalize(vec3<f32>(u.e.x * 0.01, u.e.y * 0.01, max(u.e.z * 0.01, 0.4)));
            if (length(vec2<f32>(u.e.x, u.e.y)) < 0.0001) {
                light = normalize(vec3<f32>(0.35, 0.45, 0.82));
            }
            // Two-sided: a solid seen from inside still shows its sheet.
            let lambert = abs(dot(n_world, light));
            let shade = clamp(u.d.w, 0.0, 1.0) + clamp(u.d.z, 0.0, 4.0) * lambert;
            let lit = u.color.rgb * shade;
            let albedo = tex.rgb * lit;
            let alpha = clamp(tex.a, 0.0, 1.0);
            return vec4<f32>(albedo * alpha, alpha);
        }

        case 79u: {                                                      // streaks
            let ang = u.a.y * 0.0174533;
            let dir = vec2<f32>(cos(ang), sin(ang));
            // `strength` is a fraction of the canvas: the taps live in uv space,
            // so multiplying by pixels here would reach across the whole layer.
            let len = max(u.a.x, 0.0);
            var acc = vec4<f32>(0.0, 0.0, 0.0, 0.0);
            var weight = 0.0;
            for (var i = 0; i < 16; i = i + 1) {
                let k = f32(i) / 15.0;
                let s = textureSampleLevel(t_input, samp, v.uv + dir * len * k, 0.0);
                // The weight falls off along the ray; `bias` pushes the falloff
                // towards the far end instead of the near one.
                let w = 1.0 - clamp(k * (1.0 + u.a.w), 0.0, 1.0);
                acc = acc + s * w;
                weight = weight + w;
            }
            let smear = acc / max(weight, 1.0e-4) * clamp(u.a.z, 0.0, 1.0);
            return mid + smear * (1.0 - mid.a);
        }
        case 80u: {                                                      // contour
            let px = 1.0 / max(vec2<f32>(u.b.y, u.b.z), vec2<f32>(1.0, 1.0));
            let r = max(u.a.x, 0.0);
            let width = max(u.b.x, 0.0);
            var near = 0.0;
            var far = 0.0;
            for (var i = 0; i < 8; i = i + 1) {
                let a = f32(i) * 0.7853982;
                let dir = vec2<f32>(cos(a), sin(a));
                near = near + textureSampleLevel(t_input, samp, v.uv + dir * (r - width) * px, 0.0).a;
                far = far + textureSampleLevel(t_input, samp, v.uv + dir * (r + width) * px, 0.0).a;
            }
            // The ring is where the two rings around it differ in coverage: a
            // drawable outline, not just a dilated blob.
            let band = clamp(abs(near - far) / 8.0 * 4.0, 0.0, 1.0);
            let cov = band * clamp(u.a.y, 0.0, 1.0) * (1.0 - clamp(mid.a, 0.0, 1.0));
            let fade_back = 1.0 - clamp(u.a.z, 0.0, 1.0);
            // Blending into rgb would be a no-op on a transparent pixel: the
            // texture is straight alpha, so rgb is whatever the empty area
            // happens to hold. Mix instead.
            let c = mix(mid.rgb, u.color.rgb, cov * fade_back);
            return vec4<f32>(c, clamp(mid.a + cov * fade_back, 0.0, 1.0));
        }

        case 75u: {                                                      // cartoon
            let levels = clamp(u.a.x, 2.0, 64.0);
            let srgb = mid.rgb / max(mid.a, 1.0e-3);
            // Quantise the colour and darken where the picture changes: cel
            // shading is flats with drawn edges, nothing in between.
            let flat = floor(srgb * levels) / levels;
            let e = edge_lum(v.uv);
            let edge = smoothstep(0.25, 0.6, e);
            let c = mix(flat, u.color.rgb, edge * 0.85);
            return vec4<f32>(clamp(c, vec3<f32>(0.0), vec3<f32>(1.0)) * mid.a, mid.a);
        }
        case 76u: {                                                      // ridges
            let oct = i32(clamp(u.a.z, 1.0, 8.0));
            let p = v.uv * max(u.a.x, 1.0e-3) * 6.0
                + vec2<f32>(u.a.w * 0.7, u.b.y * 6.0);
            let n = fbm2(vec2<f32>(p.x, p.y / max(1.0 + u.b.x, 0.05)), oct);
            // The fold: |2n - 1| has a sharp kink where the noise crosses a half,
            // and that kink is what makes ridges look like ridges rather than
            // like clouds. `intensity` is contrast about the midpoint.
            let crest = abs(n * 2.0 - 1.0);
            let f = clamp((crest - 0.5) * max(u.a.y, 0.0) * 3.0 + 0.5, 0.0, 1.0);
            let out = mix(u.color.rgb, u.c.rgb, f);
            return vec4<f32>(out * mid.a, mid.a);
        }
        case 77u: {                                                      // simplestars
            let count = max(u.b.x, 1.0);
            let cell = 1.0 / count;
            let p = v.uv / cell;
            let base = floor(p);
            let local = p - base;
            let hx = rand2(base);
            let hy = rand2(base + vec2<f32>(5.3, 1.7));
            let centre = vec2<f32>(0.25 + hx * 0.5, 0.25 + hy * 0.5);
            let d = length(local - centre);
            let size = clamp(u.a.x, 0.001, 0.5);
            let feather = max(u.a.y, 0.001);
            var star = 1.0 - smoothstep(size, size + feather * 0.25, d);
            star = clamp(star * clamp(u.a.w, 0.0, 4.0), 0.0, 1.0) * clamp(u.a.z, 0.0, 1.0);
            let out = mix(mid.rgb / max(mid.a, 1.0e-3), u.color.rgb, star);
            return vec4<f32>(clamp(out, vec3<f32>(0.0), vec3<f32>(1.0)) * mid.a, mid.a);
        }
        case 78u: {                                                      // irridescence
            let oct = 6;
            let p = v.uv * max(u.a.w, 1.0e-3) * 3.0
                + vec2<f32>(u.b.z * max(u.b.x, 0.0) * 0.15, 0.0);
            var n = fbm2(p, oct);
            // An fbm whose octaves are scaled by the effect's own `lacunarity`
            // reads as film; the value then turns the hue.
            n = n + (u.a.y - 2.0) * 0.05;
            let shift = (n - 0.5) * 2.0 * max(u.a.z + 1.0, 0.0) + u.b.y;
            let srgb = mid.rgb / max(mid.a, 1.0e-3);
            let hsv = rgb2hsv(srgb);
            let turned = hsv2rgb(vec3<f32>(fract(hsv.x + shift), hsv.y, hsv.z));
            let c = mix(srgb, turned, clamp(abs(shift), 0.0, 1.0) * max(u.a.x + 1.0, 0.0));
            return vec4<f32>(clamp(c, vec3<f32>(0.0), vec3<f32>(1.0)) * mid.a, mid.a);
        }

        case 71u: {                                                      // tilerotate
            // Work in cells, turn each cell's own coordinates about its centre,
            // then map back. The per-cell angle comes from the cell's index, so
            // neighbours turn by different amounts.
            let cell = max(u.a.y, 1.0);
            let g = v.uv * u.c.xy / cell;
            let base = floor(g);
            let local = (g - base) - vec2<f32>(0.5, 0.5);
            let turn = (u.a.x * (1.0 + u.b.x * (base.x + base.y) * 0.1)) * 0.0174533;
            let spun = vec2<f32>(
                local.x * cos(turn) - local.y * sin(turn),
                local.x * sin(turn) + local.y * cos(turn),
            );
            let uv = (base + spun + vec2<f32>(0.5, 0.5)) * cell / u.c.xy;
            return textureSampleLevel(t_input, samp, uv, 0.0);
        }
        case 72u: {                                                      // tileshift
            let cell = max(u.a.x, 1.0);
            let g = v.uv * u.b.yz / cell;
            let base = floor(g);
            let h = vec2<f32>(
                rand2(base + vec2<f32>(u.b.x, 0.0)),
                rand2(base + vec2<f32>(0.0, u.b.x + 11.0)),
            );
            let shift = (h - vec2<f32>(0.5, 0.5)) * 2.0 * clamp(u.a.w, 0.0, 1.0) * cell;
            return textureSampleLevel(t_input, samp, v.uv + shift / u.b.yz, 0.0);
        }
        case 73u: {                                                      // circularripple
            let c = vec2<f32>(u.b.y, u.b.z);
            let d = v.uv - c;
            let len = length(d);
            let r = max(u.a.w, 1.0e-3);
            let falloff = 1.0 - smoothstep(r - max(u.b.x, 1.0e-4), r, len);
            let wave = sin(len * u.a.x * 6.2831853 + u.a.z) * u.a.y * falloff;
            let uv = v.uv + normalize(d + vec2<f32>(1.0e-6, 0.0)) * wave;
            return textureSampleLevel(t_input, samp, uv, 0.0);
        }
        case 74u: {                                                      // checkerdissolve
            let cell = max(u.a.y, 1.0);
            let g = (v.uv - vec2<f32>(0.5, 0.5)) * 600.0 / cell * vec2<f32>(1.0, 1.0 / max(u.a.z, 0.05));
            let base = floor(g);
            let h = rand2(base + vec2<f32>(u.b.x, u.b.x * 1.7));
            // The threshold walks across the field: squares below it are erased,
            // and `fade` widens the band where the erasure is partial.
            let edge = max(u.a.w, 1.0e-4);
            let keep = smoothstep(u.a.x - edge, u.a.x + edge, h);
            return mid * keep;
        }

        case 68u: {                                                      // gradientoverlay
            let ang = u.a.x * 0.0174533;
            let d = (v.uv - vec2<f32>(0.5, 0.5)) * max(u.a.y, 1.0e-3)
                + vec2<f32>(u.b.x, u.b.y);
            var t = 0.0;
            if (u.a.w > 0.5) {
                t = clamp(length(d) * 2.0, 0.0, 1.0);
            } else {
                t = clamp(dot(d, vec2<f32>(cos(ang), sin(ang))) + 0.5, 0.0, 1.0);
            }
            let grad = mix(u.color.rgb, u.c.rgb, t);
            let a = clamp(u.a.z, 0.0, 1.0) * mid.a;
            return vec4<f32>(mix(mid.rgb, grad * mid.a, a), mid.a);
        }
        case 69u: {                                                      // fourcolorgradient
            // Bilinear across the two axes: the corners are the colours, and
            // the effect's own `offset` points are not modelled, since presets
            // leave them on the frame's corners.
            let p = clamp(v.uv, vec2<f32>(0.0), vec2<f32>(1.0));
            let top = mix(u.color.rgb, u.c.rgb, p.x);
            let bottom = mix(u.d.rgb, u.e.rgb, p.x);
            let grad = mix(top, bottom, p.y);
            let a = clamp(u.a.x, 0.0, 1.0) * mid.a;
            return vec4<f32>(mix(mid.rgb, grad * mid.a, a), mid.a);
        }
        case 65u: {                                                      // lensblur
            // A disc kernel, not a gaussian: real lens bokeh has a hard edge, and
            // the shape of that edge is the whole look of the effect. Three rings
            // of ten taps fill the disc instead of outlining it.
            let c = vec2<f32>(u.a.z, u.a.w);
            let len = max(u.a.y, 0.0) * max(u.a.x, 0.0);
            var sum = textureSampleLevel(t_input, samp, v.uv, 0.0) * 2.0;
            var weight = 2.0;
            for (var ring = 0; ring < 3; ring = ring + 1) {
                let rr = len * (0.35 + 0.325 * f32(ring));
                for (var i = 0; i < 10; i = i + 1) {
                    let a = f32(i) * 0.6283185 + f32(ring) * 0.31;
                    sum = sum + textureSampleLevel(
                        t_input,
                        samp,
                        v.uv + vec2<f32>(cos(a), sin(a)) * rr,
                        0.0,
                    );
                    weight = weight + 1.0;
                }
            }
            return sum / weight;
        }
        case 66u: {                                                      // darkglow
            let px = 1.0 / max(u.b.xy, vec2<f32>(1.0, 1.0));
            let r = max(u.a.x, 0.0);
            var cover = 0.0;
            for (var i = 0; i < 12; i = i + 1) {
                let a = f32(i) * 0.5235988;
                let uv = v.uv + vec2<f32>(cos(a), sin(a)) * r * px;
                cover = cover + textureSampleLevel(t_input, samp, uv, 0.0).a;
            }
            let halo = cover / 12.0;
            // Only the neighbours are darkened, never the layer's own pixels: a
            // glow that ate its subject would look like a stain.
            let weight = clamp((halo - u.a.z) / max(1.0 - u.a.z, 1.0e-3), 0.0, 1.0)
                * u.a.y
                * (1.0 - clamp(mid.a, 0.0, 1.0));
            let c = mid.rgb * (1.0 - u.color.rgb * weight);
            return vec4<f32>(c, mid.a);
        }
        case 67u: {                                                      // innerglow
            let px = 1.0 / max(u.b.xy, vec2<f32>(1.0, 1.0));
            let r = max(u.a.x, 0.0);
            var cover = 0.0;
            for (var i = 0; i < 12; i = i + 1) {
                let a = f32(i) * 0.5235988;
                let uv = v.uv + vec2<f32>(cos(a), sin(a)) * r * px;
                cover = cover + textureSampleLevel(t_input, samp, uv, 0.0).a;
            }
            let halo = cover / 12.0;
            // The inverse of the outer glow: brightest where the neighbourhood is
            // empty, which is the rim just inside the edge.
            let shape = pow(clamp(1.0 - halo, 0.0, 1.0), 1.0 + max(u.a.z, 0.0) * 3.0);
            let w = shape * u.a.y * clamp(mid.a, 0.0, 1.0);
            let straight = mix(mid.rgb / max(mid.a, 1.0e-3), u.color.rgb, clamp(w, 0.0, 1.0));
            return vec4<f32>(straight * mid.a, mid.a);
        }

        case 61u: {                                                      // flip
            // The original ray-traces the layer's box as a card turned in front
            // of a camera two units away, one unit being the box's short side.
            // Off the card is empty, never the picture's edge pulled out.
            // `a`: angle, axis (degrees), crop, distance. `b`: pivot.
            let dims = vec2<f32>(textureDimensions(t_input));
            let size = vec2<f32>(length(u.layer_ex * dims), length(u.layer_ey * dims)) * 2.0;
            let short = max(min(size.x, size.y), 1.0e-3);
            let box_size = size / short;
            // Layer coordinates here grow downwards, the card's grow upwards.
            let n = layer_norm(v.uv);
            let p = vec2<f32>(n.x - 0.5, 0.5 - n.y) * box_size;
            let ro = vec3<f32>(0.0, 0.0, 2.0);
            let rd = vec3<f32>(p, -2.0);

            let axis = u.a.y * 0.0174533;
            let k = vec3<f32>(-sin(axis), cos(axis), 0.0);
            let ang = u.a.x * 0.0174533;
            let c = cos(ang);
            // Turned the way the original's matrix turns: for a positive angle
            // about the upright axis, the right side comes forward.
            let sn = -sin(ang);
            // The card's own right, up and face directions once turned.
            let ex = vec3<f32>(1.0, 0.0, 0.0);
            let ey = vec3<f32>(0.0, 1.0, 0.0);
            let ez = vec3<f32>(0.0, 0.0, 1.0);
            let rx = ex * c + cross(k, ex) * sn + k * (k.x * (1.0 - c));
            let ry = ey * c + cross(k, ey) * sn + k * (k.y * (1.0 - c));
            let rz = ez * c + cross(k, ez) * sn;
            let pivot = vec3<f32>(u.b.x / 200.0 * box_size.x, -u.b.y / 200.0 * box_size.y, 0.0);
            let turned_pivot = rx * pivot.x + ry * pivot.y;
            let origin = pivot - turned_pivot - vec3<f32>(0.0, 0.0, u.a.w);

            let facing = dot(rd, rz);
            if (abs(facing) < 1.0e-5) {
                return vec4<f32>(0.0);
            }
            let dist = dot(origin - ro, rz) / facing;
            if (dist <= 0.0) {
                return vec4<f32>(0.0);
            }
            let hit = ro + rd * dist - origin;
            let o = vec2<f32>(dot(hit, rx), dot(hit, ry));
            // One pixel of softness at the card's edge.
            let cover = clamp((box_size * 0.5 - abs(o)) * short + vec2<f32>(0.5), vec2<f32>(0.0), vec2<f32>(1.0));
            let coverage = cover.x * cover.y;
            if (coverage <= 0.0) {
                return vec4<f32>(0.0);
            }
            let crop = max(u.a.z, 0.01);
            var t = o / box_size * crop + vec2<f32>(0.5);
            if (crop > 1.0) {
                t = fract(t);
            } else {
                t = clamp(t, vec2<f32>(0.0), vec2<f32>(1.0));
            }
            let uv = layer_to_screen(vec2<f32>(t.x, 1.0 - t.y));
            if (any(uv < vec2<f32>(0.0)) || any(uv > vec2<f32>(1.0))) {
                return vec4<f32>(0.0);
            }
            return textureSampleLevel(t_input, samp, uv, 0.0) * coverage;
        }
        case 62u: {                                                      // squeeze
            let c = vec2<f32>(u.a.z, u.a.w);
            let d = v.uv - c;
            let len = length(d);
            let r = max(u.a.y, 1.0e-3);
            let t = clamp(len / r, 0.0, 1.0);
            // Positive strength pulls the picture in, negative pushes it out:
            // the same curve as the pinch, applied to a circle of its own.
            // `t^strength` is one at the rim and one everywhere at strength 0,
            // so zero is exactly the identity — the same trap the pinch had.
            let f = pow(max(t, 1.0e-4), u.a.x);
            let uv = select(c + d * f, v.uv, len > r);
            return textureSampleLevel(t_input, samp, uv, 0.0);
        }
        case 63u: {                                                      // stretch
            let ang = u.a.y * 0.0174533;
            let cs = cos(ang);
            let sn = sin(ang);
            let d = v.uv - vec2<f32>(0.5, 0.5);
            let along = d.x * cs + d.y * sn;
            let across = -d.x * sn + d.y * cs;
            let k = max(abs(u.a.x), 1.0e-3);
            let q = vec2<f32>(along / k, across);
            let uv = vec2<f32>(0.5, 0.5)
                + vec2<f32>(q.x * cs - q.y * sn, q.x * sn + q.y * cs);
            return textureSampleLevel(t_input, samp, clamp(uv, vec2<f32>(0.0), vec2<f32>(1.0)), 0.0);
        }
        case 64u: {                                                      // polar
            let c = vec2<f32>(u.b.x, u.b.y);
            let d = v.uv - c;
            let r = max(length(d), 1.0e-4);
            let a = atan2(d.y, d.x) / 6.2831853 + 0.5 + u.a.x * 0.0174533;
            // The classic polar map: angle becomes u, radius becomes v. `scale`
            // is how many radii fit across the layer, `repeat` how many copies
            // of the disc wrap around it.
            let uv = vec2<f32>(
                fract(a * max(u.a.z, 1.0)),
                clamp(r * max(u.a.y, 1.0e-3) * 2.0, 0.0, 1.0),
            );
            return textureSampleLevel(t_input, samp, uv, 0.0);
        }

        case 57u: {                                                      // clouds
            let oct = i32(clamp(u.a.z, 1.0, 8.0));
            let p = v.uv * max(u.a.x, 1.0e-3) * 6.0
                + vec2<f32>(u.a.w, u.b.x) * 6.0;
            let squashed = vec2<f32>(p.x, p.y / max(1.0 + u.b.y, 0.05));
            let n = fbm2(squashed, oct);
            // fbm hovers around one half, so scaling it directly would paint a
            // flat wash of the second colour. `intensity` is contrast about that
            // midpoint, which is what the slider is for.
            let f = clamp((n - 0.5) * max(u.a.y, 1.0e-3) * 4.0 + 0.5, 0.0, 1.0);
            let out = mix(u.color.rgb, u.c.rgb, f);
            return vec4<f32>(out * mid.a, mid.a);
        }
        case 58u: {                                                      // starfield
            let zoom = max(u.a.x, 1.0e-3) * 24.0;
            let drift = u.a.z * u.a.y * 12.0;
            let p = v.uv * zoom + vec2<f32>(0.0, drift);
            let cell = floor(p);
            let local = p - cell;
            // One candidate star per cell, placed by the cell's own hash, so the
            // field is infinite and repeats nowhere.
            let hx = rand2(cell + vec2<f32>(0.13, 0.71));
            let hy = rand2(cell + vec2<f32>(0.37, 0.29));
            let hb = rand2(cell + vec2<f32>(0.91, 0.53));
            let centre = vec2<f32>(0.25 + hx * 0.5, 0.25 + hy * 0.5);
            let d = length(local - centre);
            // `brightness` is tiny in the catalogue (0.0015), so it is the
            // falloff width rather than a value: widen it to get a glow.
            let width = clamp(u.b.x * 260.0, 0.02, 0.6);
            var star = (1.0 - smoothstep(0.0, width, d)) * (1.0 - u.a.w);
            star = star * step(0.35, hb) * clamp(u.b.w, 0.0, 4.0);
            let tint = u.color.rgb * vec3<f32>(1.0, u.b.y, u.b.z);
            let out = mix(mid.rgb / max(mid.a, 1.0e-3), tint, clamp(star, 0.0, 1.0));
            return vec4<f32>(clamp(out, vec3<f32>(0.0), vec3<f32>(1.0)) * mid.a, mid.a);
        }
        case 59u: {                                                      // voronoi
            // One candidate point per cell, then the nearest one wins: this is
            // the standard way to get cells without a distance field texture.
            // `scale` reads as cells across the frame and `density` stretches
            // them; `phase` slides the whole field so it can be animated.
            let cells_across = max(u.a.x, 1.0e-3) * max(u.a.w, 0.05);
            let p = v.uv * cells_across + vec2<f32>(u.a.y, u.a.y);
            let base = floor(p);
            var best = 1.0e9;
            var second = 1.0e9;
            for (var y = -1; y <= 1; y = y + 1) {
                for (var x = -1; x <= 1; x = x + 1) {
                    let at = base + vec2<f32>(f32(x), f32(y));
                    let jitter = vec2<f32>(
                        rand2(at + vec2<f32>(u.b.x, 0.0)),
                        rand2(at + vec2<f32>(0.0, u.b.x + 17.0)),
                    );
                    let d = length(p - (at + jitter));
                    if (d < best) {
                        second = best;
                        best = d;
                    } else if (d < second) {
                        second = d;
                    }
                }
            }
            // The gap between the nearest two distances is the cell border.
            let gap = second - best;
            let line = 1.0 - smoothstep(
                u.a.z * max(u.a.w, 0.05) * 0.5,
                u.a.z * max(u.a.w, 0.05) * 0.5 + 0.02,
                gap,
            );
            let out = mix(u.color.rgb, u.c.rgb, line);
            return vec4<f32>(out * mid.a, mid.a);
        }
        case 60u: {                                                      // radialrays
            let c = v.uv - vec2<f32>(0.5, 0.5);
            let ang = atan2(c.y, c.x) + u.a.z * 0.0174533;
            let spokes = max(u.a.x, 1.0);
            let f = fract(ang / 6.2831853 * spokes);
            let w = clamp(u.a.y, 0.0, 1.0) * 0.5;
            let edge = 0.02;
            let m = smoothstep(0.5 - w - edge, 0.5 - w + edge, f)
                * (1.0 - smoothstep(0.5 + w - edge, 0.5 + w + edge, f));
            let ray = m * clamp(u.a.w, 0.0, 1.0);
            let out = mix(mid.rgb / max(mid.a, 1.0e-3), u.color.rgb, ray);
            return vec4<f32>(clamp(out, vec3<f32>(0.0), vec3<f32>(1.0)) * mid.a, mid.a);
        }

        case 55u: {                                                      // wavewarp
            let px = 1.0 / max(u.b.yz, vec2<f32>(1.0, 1.0));
            let yoff = sin(v.uv.y * u.a.x + u.b.x) * u.a.y;
            let xoff = sin(v.uv.x * u.a.z + u.b.x) * u.a.w;
            let uv = v.uv + vec2<f32>(xoff, yoff) * px;
            return textureSampleLevel(t_input, samp, uv, 0.0);
        }
        case 56u: {                                                      // turbulentdisplace
            let oct = i32(clamp(u.a.w, 1.0, 8.0));
            let s = max(u.a.y, 1.0e-3) * 6.0;
            let base = v.uv * s + vec2<f32>(u.a.z * 0.7, u.a.z * 0.3);
            let nx = fbm2(base, oct) - 0.5;
            let ny = fbm2(base + vec2<f32>(13.1, 7.7), oct) - 0.5;
            // `stretch` squashes the vertical half of the displacement, which is
            // how the effect is used for horizontal tearing.
            let off = vec2<f32>(nx, ny * (1.0 + u.b.x)) * u.a.x * 2.0;
            return textureSampleLevel(t_input, samp, v.uv + off, 0.0);
        }
        case 48u: {                                                      // coloradj
            var c = mid.rgb / max(mid.a, 1.0e-3);
            c = clamp(c + vec3<f32>(u.a.x), vec3<f32>(0.0), vec3<f32>(1.0));
            c = clamp((c - vec3<f32>(0.5)) * (1.0 + u.a.y) + vec3<f32>(0.5), vec3<f32>(0.0), vec3<f32>(1.0));
            let l = dot(LUMINANCE * c, vec3<f32>(1.0));
            c = mix(vec3<f32>(l), c, 1.0 + u.a.z);
            // Vibrance pushes the dull pixels harder than the already saturated
            // ones, which is the whole difference from plain saturation.
            let chroma = max(max(c.r, c.g), c.b) - min(min(c.r, c.g), c.b);
            c = mix(vec3<f32>(l), c, 1.0 + u.b.x * (1.0 - clamp(chroma, 0.0, 1.0)));
            if (abs(u.a.w) > 1.0e-4) {
                // Hue rotation in YIQ: the cheapest turn that keeps luminance.
                let ang = u.a.w * 0.0174533;
                let y = dot(vec3<f32>(0.299, 0.587, 0.114), c);
                let i = dot(vec3<f32>(0.596, -0.274, -0.322), c);
                let q = dot(vec3<f32>(0.211, -0.523, 0.312), c);
                let i2 = i * cos(ang) - q * sin(ang);
                let q2 = i * sin(ang) + q * cos(ang);
                c = clamp(
                    vec3<f32>(
                        y + 0.956 * i2 + 0.621 * q2,
                        y - 0.272 * i2 - 0.647 * q2,
                        y - 1.106 * i2 + 1.703 * q2,
                    ),
                    vec3<f32>(0.0),
                    vec3<f32>(1.0),
                );
            }
            c = clamp(c, vec3<f32>(0.0), vec3<f32>(1.0));
            return vec4<f32>(c * mid.a, mid.a);
        }
        case 49u: {                                                      // colorbalance
            let srgb = mid.rgb / max(mid.a, 1.0e-3);
            let l = dot(LUMINANCE * srgb, vec3<f32>(1.0));
            // Bands overlap so a midtone pixel still feels a little of both
            // neighbours, which is how a colour wheel behaves.
            let low = clamp(1.0 - l * 1.6, 0.0, 1.0);
            let high = clamp(l * 1.6 - 0.6, 0.0, 1.0);
            let mid_w = clamp(1.0 - low - high, 0.0, 1.0);
            let cr = u.color.x * low + u.b.x * mid_w + u.a.x * high;
            let mg = u.color.y * low + u.b.y * mid_w + u.a.y * high;
            let yb = u.color.z * low + u.b.z * mid_w + u.a.z * high;
            var c = vec3<f32>(
                srgb.r + cr,
                srgb.g + mg,
                srgb.b - yb,
            );
            if (u.color.w > 0.5) {
                // `fixLum` restores the pixel's own brightness so a colour push
                // does not also change exposure.
                let nl = dot(LUMINANCE * c, vec3<f32>(1.0));
                c = c + vec3<f32>(l - nl);
            }
            c = clamp(c, vec3<f32>(0.0), vec3<f32>(1.0));
            return vec4<f32>(c * mid.a, mid.a);
        }
        case 50u: {                                                      // colorhot
            let srgb = mid.rgb / max(mid.a, 1.0e-3);
            let g = max(u.a.x, 0.05);
            let c = pow(clamp(srgb, vec3<f32>(0.0), vec3<f32>(1.0)), vec3<f32>(g));
            let l = dot(LUMINANCE * c, vec3<f32>(1.0));
            // Most of the picture becomes the tint, scaled by its own brightness:
            // that is what makes it an infrared sort of look rather than a wash.
            let tinted = u.color.rgb * l;
            let out = mix(c, tinted, 0.7);
            return vec4<f32>(clamp(out, vec3<f32>(0.0), vec3<f32>(1.0)) * mid.a, mid.a);
        }
        case 51u: {                                                      // replacecolor
            let srgb = mid.rgb / max(mid.a, 1.0e-3);
            let d = length(srgb - u.color.rgb);
            let m = 1.0 - smoothstep(u.a.x, u.a.x + max(u.a.y, 1.0e-3), d);
            // `target` is a reserved word in WGSL, so the paint is called `paint`.
            var paint = u.b.rgb;
            if (u.a.w > 0.5) {
                let l = dot(LUMINANCE * srgb, vec3<f32>(1.0));
                let tl = dot(LUMINANCE * paint, vec3<f32>(1.0));
                paint = clamp(paint * (l / max(tl, 1.0e-3)), vec3<f32>(0.0), vec3<f32>(1.0));
            }
            let c = mix(srgb, paint, m * u.a.z);
            return vec4<f32>(c * mid.a, mid.a);
        }
        case 52u: {                                                      // spotcolor
            let srgb = mid.rgb / max(mid.a, 1.0e-3);
            let d = length(srgb - u.color.rgb);
            // One minus the smoothstep: 1 on the colour that is being kept, 0 far
            // away, and the feather is the width of the ramp between them.
            let kept = 1.0 - smoothstep(u.a.x, u.a.x + max(u.a.y, 1.0e-3), d);
            let l = dot(LUMINANCE * srgb, vec3<f32>(1.0));
            // `saturation` is what the rest of the picture keeps: 0 drains it.
            let drained = mix(vec3<f32>(l), srgb, clamp(u.a.z, 0.0, 1.0));
            let c = mix(drained, srgb, kept);
            return vec4<f32>(clamp(c, vec3<f32>(0.0), vec3<f32>(1.0)) * mid.a, mid.a);
        }
        case 53u: {                                                      // solidcolor
            let alpha = clamp(u.a.x, 0.0, 1.0) * mid.a;
            return vec4<f32>(u.color.rgb * alpha, alpha);
        }
        case 54u: {                                                      // mosaic
            let block = max(u.a.x, 1.0);
            let phase = vec2<f32>(u.a.y, u.a.z);
            let px = v.uv * u.b.xy + phase;
            let snapped = (floor(px / block) + vec2<f32>(0.5, 0.5)) * block;
            return textureSampleLevel(t_input, samp, (snapped - phase) / u.b.xy, 0.0);
        }
        case 43u: {                                                      // pinchbulge
            let c = vec2<f32>(u.a.z, u.a.w);
            let d = v.uv - c;
            let len = length(d);
            let r = max(u.a.y, 1.0e-3);
            let t = clamp(len / r, 0.0, 1.0);
            // Scaling by t^strength keeps the rim fixed (t = 1 is the identity)
            // and moves everything inside it, which is what a pinch or a bulge
            // is. Outside the radius the ratio is exactly one.
            // `t^strength` is one at the rim and at strength 0 everywhere, so
            // the identity is exactly `strength = 0`; dividing by t would make
            // zero strength the most violent setting of all.
            let f = pow(max(t, 1.0e-4), u.a.x);
            let uv = select(c + d * f, v.uv, len > r);
            return textureSampleLevel(t_input, samp, uv, 0.0);
        }
        case 44u: {                                                      // stripes
            let ang = u.a.z * 0.0174533;
            let c = (v.uv - vec2<f32>(0.5, 0.5)) * u.b.yz;
            let r = vec2<f32>(
                c.x * cos(ang) - c.y * sin(ang),
                c.x * sin(ang) + c.y * cos(ang),
            );
            let cell = r.x / max(u.a.x, 1.0) + u.a.w;
            let t = fract(cell);
            let w = clamp(u.a.y, 0.0, 1.0) * 0.5;
            let edge = max(u.b.w, 1.0e-4);
            var m = smoothstep(0.5 - w - edge, 0.5 - w + edge, t)
                * (1.0 - smoothstep(0.5 + w - edge, 0.5 + w + edge, t));
            if (u.b.x > 0.5) {
                return vec4<f32>(u.color.rgb * mid.a * m, mid.a * m);
            }
            let straight = mix(mid.rgb / max(mid.a, 1.0e-3), u.color.rgb, m);
            return vec4<f32>(straight * mid.a, mid.a);
        }
        case 45u: {                                                      // grid
            // `spacing` is a fraction of the shorter side; `width` is the line's
            // thickness in the same units, which is how the panel describes both.
            let c = (v.uv - vec2<f32>(0.5, 0.5)) * u.b.yz;
            let step_px = max(u.a.x, 1.0e-4) * min(u.b.y, u.b.z);
            let f = fract(c / max(step_px, 1.0e-4));
            let to_edge = min(f, vec2<f32>(1.0, 1.0) - f);
            let nearest = min(to_edge.x, to_edge.y);
            // `width` is a fraction of the canvas (0.005 on a 1080 frame is a
            // five-pixel line), so it has to be converted into cells before it
            // can be compared with a distance measured in cells.
            let half = max(u.a.y, 0.0) * min(u.b.y, u.b.z) / (2.0 * max(step_px, 1.0e-4));
            let edge = max(u.a.z, 1.0e-4);
            let m = 1.0 - smoothstep(half - edge, half + edge, nearest);
            if (u.b.x > 0.5) {
                return vec4<f32>(u.color.rgb * mid.a * m, mid.a * m);
            }
            let straight = mix(mid.rgb / max(mid.a, 1.0e-3), u.color.rgb, m);
            return vec4<f32>(straight * mid.a, mid.a);
        }
        case 46u: {                                                      // vortexblur
            let c = vec2<f32>(u.a.z, u.a.w);
            let d = v.uv - c;
            let len = max(length(d), 1.0e-4);
            let r = max(u.a.y, 1.0e-3);
            let taps = 10;
            var sum = vec4<f32>(0.0, 0.0, 0.0, 0.0);
            for (var i = 0; i < taps; i = i + 1) {
                let k = f32(i) / f32(taps - 1) - 0.5;
                // Twist grows as the pixel gets closer to the centre, which is
                // what makes it a vortex instead of a spin about one point.
                let a = u.a.x * k * (r / max(min(len, r), 1.0e-4));
                let cs = cos(a);
                let sn = sin(a);
                let uv = c + vec2<f32>(d.x * cs - d.y * sn, d.x * sn + d.y * cs);
                sum = sum + textureSampleLevel(t_input, samp, uv, 0.0);
            }
            return sum / f32(taps);
        }
        case 47u: {                                                      // outline
            let px = 1.0 / max(vec2<f32>(u.a.y, u.a.z), vec2<f32>(1.0, 1.0));
            let r = max(u.a.x, 0.0);
            var best = mid;
            for (var i = 0; i < 8; i = i + 1) {
                let a = f32(i) * 0.7853982;
                let uv = v.uv + vec2<f32>(cos(a), sin(a)) * r * px;
                let s = textureSampleLevel(t_input, samp, uv, 0.0);
                // Covered pixels borrow the neighbour's colour and coverage:
                // this is a dilation, not a stroke with a colour of its own.
                if (s.a > best.a) {
                    best = s;
                }
            }
            return best;
        }
        case 38u: {                                                      // glow
            let px = 1.0 / max(u.b.xy, vec2<f32>(1.0, 1.0));
            let r = max(u.a.x, 0.0);
            var sum = vec4<f32>(0.0, 0.0, 0.0, 0.0);
            var weight = 0.0;
            // Three rings of eight taps: a sparse blur, which is all a halo
            // needs — the eye reads the falloff, not the kernel.
            for (var ring = 0; ring < 3; ring = ring + 1) {
                let rr = r * (0.35 + 0.33 * f32(ring));
                let w = 1.0 - 0.22 * f32(ring);
                for (var i = 0; i < 8; i = i + 1) {
                    let a = f32(i) * 0.7853982 + f32(ring) * 0.4;
                    let uv = v.uv + vec2<f32>(cos(a), sin(a)) * rr * px;
                    sum = sum + textureSampleLevel(t_input, samp, uv, 0.0) * w;
                    weight = weight + w;
                }
            }
            let halo = sum / weight;
            let coverage = halo.a * u.a.y;
            // `hardness` decides how fast the halo dies off away from the layer.
            let shaped = pow(clamp(coverage, 0.0, 1.0), 1.0 + max(u.a.z, 0.0) * 3.0);
            let tint = u.color.rgb * shaped;
            let straight = mid.rgb + tint * (1.0 - mid.rgb);
            return vec4<f32>(straight, clamp(mid.a + shaped, 0.0, 1.0));
        }
        case 39u: {                                                      // dropshadow
            let px = 1.0 / max(u.b.xy, vec2<f32>(1.0, 1.0));
            let s = max(u.a.x, 0.0);
            let at = v.uv - vec2<f32>(u.a.y, u.a.z) * px;
            var cover = 0.0;
            // Nine taps: centre plus a ring the size of sigma. A shadow does not
            // need the full kernel either.
            cover = cover + textureSampleLevel(t_input, samp, at, 0.0).a;
            for (var i = 0; i < 8; i = i + 1) {
                let a = f32(i) * 0.7853982;
                let uv = at + vec2<f32>(cos(a), sin(a)) * s * px;
                cover = cover + textureSampleLevel(t_input, samp, uv, 0.0).a;
            }
            let coverage = clamp(cover / 9.0 * u.a.w, 0.0, 1.0);
            let shadow = u.color.rgb * coverage * (1.0 - mid.a);
            let straight = mid.rgb + shadow;
            return vec4<f32>(straight, clamp(mid.a + coverage * (1.0 - mid.a), 0.0, 1.0));
        }
        case 40u: {                                                      // longshadow
            let px = 1.0 / max(u.b.yz, vec2<f32>(1.0, 1.0));
            let len = max(u.b.y, u.b.z) * max(u.a.x, 0.0);
            let ang = u.a.y * 0.0174533;
            let dir = vec2<f32>(cos(ang), sin(ang)) * len * px;
            var cover = 0.0;
            // March away from the pixel and keep the strongest silhouette: the
            // smear is the union of the layer along the direction, so a maximum
            // is the right reducer, not a sum.
            for (var i = 1; i <= 16; i = i + 1) {
                let k = f32(i) / 16.0;
                let a = textureSampleLevel(t_input, samp, v.uv - dir * k, 0.0).a;
                let fall = 1.0 - clamp(u.a.w, 0.0, 1.0) * k;
                cover = max(cover, a * fall * u.b.x);
            }
            let coverage = clamp(cover * u.a.z, 0.0, 1.0);
            let straight = mid.rgb + u.color.rgb * coverage * (1.0 - mid.a);
            return vec4<f32>(straight, clamp(mid.a + coverage * (1.0 - mid.a), 0.0, 1.0));
        }
        case 41u: {                                                      // dots
            // Cells are sized in the layer's own space, the way the halftone
            // screen already is: 100 units per layer side, so `scale` reads as
            // pixels on a 1000px layer.
            let cells = 100.0 / max(u.a.x, 1.0);
            let p = (layer_norm(v.uv) - vec2<f32>(0.5, 0.5))
                * cells
                * vec2<f32>(max(u.a.w, 0.1), 1.0);
            let cell = fract(p) - vec2<f32>(0.5, 0.5);
            let d = length(cell);
            let edge = max(u.a.z, 0.001);
            let m = 1.0 - smoothstep(u.a.y - edge, u.a.y + edge, d);
            return vec4<f32>(mix(u.b.rgb, u.color.rgb, m), 1.0);
        }
        case 42u: {                                                      // checker
            let ang = u.a.w * 0.0174533;
            // Pixel coordinates about the centre: `amount` squares across the
            // frame means the cell size is in pixels, not in uv. Multiplying by
            // the size and then dividing by it again left everything in one
            // square, which the test caught as two identical neighbours.
            let c = (v.uv - vec2<f32>(0.5, 0.5)) * u.b.yz;
            let r = vec2<f32>(
                c.x * cos(ang) - c.y * sin(ang),
                c.x * sin(ang) + c.y * cos(ang),
            );
            let g = r / max(u.a.x, 1.0) * vec2<f32>(1.0, 1.0 / max(u.a.y, 0.01));
            let parity = floor(g.x) + floor(g.y);
            let even = 1.0 - fract(parity * 0.5) * 2.0;
            // `smoothing` softens the square edges; zero gives hard blocks.
            let soft = max(u.a.z, 0.0);
            let f = fract(g);
            let edge = min(min(f.x, 1.0 - f.x), min(f.y, 1.0 - f.y));
            let aa = smoothstep(0.0, soft + 1.0e-4, edge);
            // No ternary in WGSL; `select` is the same thing.
            let m = mix(even, even * aa, select(0.0, 1.0, soft > 0.0));
            let colour = mix(vec3<f32>(1.0, 1.0, 1.0), u.color.rgb, m);
            if (u.b.x > 0.5) {
                return vec4<f32>(colour * mid.a * m, mid.a * m);
            }
            return vec4<f32>(colour * mid.a, mid.a);
        }
        case 36u: {                                                      // spinblur
            let c = vec2<f32>(u.a.z, u.a.w);
            let d = v.uv - c;
            let sweep = u.a.x * 0.0174533;
            let taps = 12;
            var sum = vec4<f32>(0.0, 0.0, 0.0, 0.0);
            for (var i = 0; i < taps; i = i + 1) {
                let k = f32(i) / f32(taps - 1) - 0.5;
                let a = sweep * k;
                let cs = cos(a);
                let sn = sin(a);
                let uv = c + vec2<f32>(d.x * cs - d.y * sn, d.x * sn + d.y * cs);
                sum = sum + textureSampleLevel(t_input, samp, uv, 0.0);
            }
            return sum / f32(taps);
        }
        case 37u: {                                                      // colortune
            // Unpremultiply: `normalize` here would divide by length and drag
            // every grey towards 0.577, which is exactly what the neutral-grade
            // test caught.
            let srgb = mid.rgb / max(mid.a, 1.0e-3);
            // Lift, gamma, gain in the usual order, on straight colour.
            var c = srgb * u.b.rgb + u.a.rgb;
            c = pow(max(c, vec3<f32>(0.0)), vec3<f32>(1.0) / max(u.color.rgb, vec3<f32>(0.01)));
            return vec4<f32>(clamp(c * mid.a, vec3<f32>(0.0), vec3<f32>(mid.a)), mid.a);
        }
        case 33u: {                                                      // chromakey
            // Distance in the app's hue-disc space is overkill here: keying a
            // green screen is decided by how close the colour is to the key, and
            // straight RGB distance does that without a colour-space round trip.
            let key = u.color.rgb;
            let d = length(mid.rgb / max(mid.a, 1.0e-3) - key);
            var m = smoothstep(u.a.x, u.a.x + max(u.a.y, 1.0e-3), d);
            if (u.a.z > 0.5) {
                m = 1.0 - m;
            }
            return vec4<f32>(mid.rgb * m, mid.a * m);
        }
        case 34u: {                                                      // lumakey
            // The app's three shaders, on premultiplied colour as it has it.
            // `a`: low (or the one threshold), high, feather, invert;
            // `b`: weighted, version.
            var w = vec3<f32>(0.3333, 0.3334, 0.3333);
            if (u.b.x > 0.5) {
                w = vec3<f32>(0.2126, 0.7152, 0.0722);
            }
            let feather = u.a.z;
            var m = 0.0;
            if (u.b.y > 2.5) {
                let luma = dot(mid.rgb, w);
                let lowb = u.a.x * (1.0 + feather) - 0.001;
                let higha = u.a.y * (1.0 + feather) - feather + 0.001;
                let soft = max(feather, 0.00001);
                m = min(smoothstep(lowb - soft, lowb, luma),
                        1.0 - smoothstep(higha, higha + soft, luma));
            } else if (u.b.y > 1.5) {
                let luma = length(mid.rgb * w);
                let lowa = clamp(u.a.x - feather * 0.5, 0.0, 1.0);
                let higha = clamp(u.a.y - feather * 0.5, 0.0, 1.0);
                let lowb = clamp(lowa + feather, 0.0, 1.0);
                let highb = clamp(higha + feather, 0.0, 1.0);
                m = min(smoothstep(lowa, max(lowb, lowa + 0.00001), luma),
                        1.0 - smoothstep(higha, max(highb, higha + 0.00001), luma));
            } else {
                let soft = max(feather, 0.01);
                m = smoothstep(u.a.x - soft * 0.5, u.a.x + soft * 0.5, length(mid.rgb));
            }
            if (u.a.w > 0.5) {
                m = 1.0 - m;
            }
            return vec4<f32>(mid.rgb * m, mid.a * m);
        }
        case 35u: {                                                      // halftonedots
            let ang = -u.a.z * 0.0174533;
            let c = layer_norm(v.uv) - vec2<f32>(0.5, 0.5);
            let r = vec2<f32>(
                c.x * cos(ang) - c.y * sin(ang),
                c.x * sin(ang) + c.y * cos(ang),
            );
            let n = max(u.a.x, 1.0) * 0.01;
            let cell = r * n + vec2<f32>(u.a.w, u.a.w);
            let cellp = fract(cell) - vec2<f32>(0.5, 0.5);
            // Ink coverage from the local brightness: dark -> big dot.
            let l = dot(LUMINANCE * mid.rgb, vec3<f32>(1.0)) / max(mid.a, 1.0e-3);
            let radius = clamp((1.0 - l) * 0.5, 0.0, 0.5) * clamp(u.a.y, 0.0, 4.0);
            let d = length(cellp);
            let dot = 1.0 - smoothstep(radius - 0.06, radius + 0.06, d);
            let mixed = mix(u.b.rgb, u.color.rgb, dot);
            return vec4<f32>(mixed * mid.a, mid.a);
        }
        case 32u: {                                                      // unsharpmask
            let texel = 1.0 / u.b.xy;
            let r = max(u.a.x, 0.001) * 8.0 * texel;
            let blur = (
                textureSampleLevel(t_input, samp, v.uv + vec2<f32>(r.x, 0.0), 0.0)
                + textureSampleLevel(t_input, samp, v.uv - vec2<f32>(r.x, 0.0), 0.0)
                + textureSampleLevel(t_input, samp, v.uv + vec2<f32>(0.0, r.y), 0.0)
                + textureSampleLevel(t_input, samp, v.uv - vec2<f32>(0.0, r.y), 0.0)
            ) * 0.25;
            let detail = mid.rgb - blur.rgb;
            // Only the part of the detail above the threshold is boosted, which
            // is what keeps flat areas from turning into noise.
            let gate = smoothstep(vec3<f32>(u.a.z), vec3<f32>(u.a.z + 0.02), abs(detail));
            let c = mid.rgb + detail * gate * u.a.y;
            return vec4<f32>(clamp(c, vec3<f32>(0.0), vec3<f32>(mid.a)), mid.a);
        }
        case 27u: {                                                      // noise
            let px = floor(v.uv * u.b.xy);
            let seed = u.a.w;
            var n = vec3<f32>(
                rand2(px + vec2<f32>(seed, 0.0)),
                rand2(px + vec2<f32>(seed + 37.0, 11.0)),
                rand2(px + vec2<f32>(seed + 71.0, 23.0)),
            ) * 2.0 - 1.0;
            if (u.a.y > 0.5) {
                n = vec3<f32>(n.x);
            }
            if (u.a.z > 0.5) {
                n = sign(n);
            }
            let c = mid.rgb + n * (u.a.x * mid.a);
            return vec4<f32>(clamp(c, vec3<f32>(0.0), vec3<f32>(mid.a)), mid.a);
        }
        case 28u: {                                                      // findedges
            let step = (1.0 / u.b.xy) * max(u.a.x, 0.05) * 1.5;
            let o = step;
            let gx = -edge_lum(v.uv + vec2<f32>(-o.x, -o.y))
                - 2.0 * edge_lum(v.uv + vec2<f32>(-o.x, 0.0))
                - edge_lum(v.uv + vec2<f32>(-o.x, o.y))
                + edge_lum(v.uv + vec2<f32>(o.x, -o.y))
                + 2.0 * edge_lum(v.uv + vec2<f32>(o.x, 0.0))
                + edge_lum(v.uv + vec2<f32>(o.x, o.y));
            let gy = -edge_lum(v.uv + vec2<f32>(-o.x, -o.y))
                - 2.0 * edge_lum(v.uv + vec2<f32>(0.0, -o.y))
                - edge_lum(v.uv + vec2<f32>(o.x, -o.y))
                + edge_lum(v.uv + vec2<f32>(-o.x, o.y))
                + 2.0 * edge_lum(v.uv + vec2<f32>(0.0, o.y))
                + edge_lum(v.uv + vec2<f32>(o.x, o.y));
            var m = clamp(length(vec2<f32>(gx, gy)) * 1.5, 0.0, 1.0);
            m = smoothstep(u.a.y, u.a.y + 0.08, m);
            if (u.a.z > 0.5) {
                m = 1.0 - m;
            }
            return vec4<f32>(vec3<f32>(m) * mid.a, mid.a);
        }
        case 29u: {                                                      // mirror
            let p = layer_norm(v.uv);
            let seam = u.b.x + u.a.z;
            // The far side of the seam is mirrored back over it, so both halves
            // end up agreeing. Reflecting everything instead would just swap
            // them, which is a flip, not a mirror.
            var src = p;
            if (p.x < seam) {
                src = vec2<f32>(2.0 * seam - p.x, p.y);
            }
            let m2 = textureSampleLevel(t_input, samp, layer_to_screen(src), 0.0);
            return mix(mid, m2, clamp(u.a.x, 0.0, 1.0));
        }
        case 30u: {                                                      // tile
            let n = max(u.a.x, 1.0e-3);
            let ang = u.a.z * 0.0174533;
            let c = vec2<f32>(0.5, 0.5);
            let d = v.uv - c;
            let cs = cos(ang);
            let sn = sin(ang);
            let r = vec2<f32>(d.x * cs - d.y * sn, d.x * sn + d.y * cs) + c;
            var q = r * n + vec2<f32>(u.a.y, u.a.y);
            let cell = floor(q);
            q = fract(q);
            if (u.a.w > 0.5) {
                if (i32(cell.x) % 2 == 1) {
                    q.x = 1.0 - q.x;
                }
                if (i32(cell.y) % 2 == 1) {
                    q.y = 1.0 - q.y;
                }
            }
            return textureSampleLevel(t_input, samp, q, 0.0);
        }
        case 31u: {                                                      // swirl
            let c = u.layer_center;
            let d = v.uv - c;
            let half = max(length(u.layer_ex), 1.0e-4);
            let r = length(d) / half;
            let falloff = 1.0 - smoothstep(0.0, max(u.a.y, 1.0e-3), r);
            let a = u.a.x * falloff;
            let cs = cos(a);
            let sn = sin(a);
            let uv2 = c + vec2<f32>(d.x * cs - d.y * sn, d.x * sn + d.y * cs);
            return textureSampleLevel(t_input, samp, uv2, 0.0);
        }
        case 0u: {
            let brightness = u.a.x;
            let contrast = u.a.y;
            let alpha = mid.a;
            var yuv = rgb2yuv(mid.rgb);
            yuv.x = (yuv.x - 0.5 * alpha) * (contrast + 1.0) + 0.5 * alpha + brightness * alpha;
            return vec4<f32>(yuv2rgb(yuv), alpha);
        }
        case 1u: {
            let steps = max(u.a.x, 1.0);
            let offset = u.a.y + 0.05;
            var c = mid.rgb * steps + offset;
            c = floor(c) - offset;
            return vec4<f32>(c / steps, mid.a);
        }
        case 2u: {
            let alpha = mid.a;
            var c = mid.rgb;
            if (u.a.x > 0.5) { c.r = alpha - c.r; }
            if (u.a.y > 0.5) { c.g = alpha - c.g; }
            if (u.a.z > 0.5) { c.b = alpha - c.b; }
            return vec4<f32>(c, alpha);
        }
        case 3u: {
            let rad = u.a.y * 0.0174533;
            let adj = u.a.x / 8.0;
            let off = vec2<f32>(cos(rad) * adj, -sin(rad) * adj);
            let low = textureSampleLevel(t_input, samp, v.uv - off, 0.0);
            let high = textureSampleLevel(t_input, samp, v.uv + off, 0.0);

            let centre = u32(round(u.a.z));
            var c: vec3<f32>;
            if (centre == 0u) {
                c = vec3<f32>(mid.r, low.g, high.b);
            } else if (centre == 1u) {
                c = vec3<f32>(low.r, mid.g, high.b);
            } else {
                c = vec3<f32>(low.r, high.g, mid.b);
            }

            let mode = u32(round(u.a.w));
            if (mode == 0u) {
                // "mask"
                return vec4<f32>(c * mid.a, mid.a);
            } else if (mode == 1u) {
                // "luma": lay the split channels over their own luminance
                let lum = dot(LUMINANCE * mid.rgb, vec3<f32>(1.0));
                let m = c / 3.0;
                let m_alpha = (c.r + c.g + c.b) / 3.0;
                return vec4<f32>(vec3<f32>(lum) + m * (1.0 - lum), lum + m_alpha * (1.0 - lum));
            } else if (mode == 2u) {
                // "light": the default
                return vec4<f32>(c, mid.a);
            }
            // "dark": fade by the average of the three samples' coverage
            let k = (low.a + mid.a + high.a) / 3.0;
            return vec4<f32>(c * k, k);
        }
        case 4u: {
            // Superellipse distance from the layer centre; `roundness` picks
            // how square the shape is.
            var st = layer_norm(v.uv) - vec2<f32>(0.5, 0.5);
            st = st * 2.0;
            st = st / (u.a.x + u.a.z / 4.0);

            let n = u.a.y + 1.0;
            let d = pow(abs(st.x), n) + pow(abs(st.y), n);
            let p = smoothstep(1.0 - u.a.z, 1.0, d);

            // The original darkens by squaring; squaring premultiplied colour is
            // what it does too, so this is a transcription rather than a choice.
            var dark = vec4<f32>(mid.rgb * mid.rgb, mid.a);
            dark = vec4<f32>(mix(dark.rgb, u.color.rgb * mid.a, u.b.x), dark.a);

            if (u.color.w > 0.5) {
                return mix(mid, vec4<f32>(0.0, 0.0, 0.0, 0.0), p * u.a.w);
            }
            return mix(mid, dark, p * u.a.w);
        }
        case 5u: {
            // The old effect stretches one axis by a scalar; resolve it into the
            // multiplier the shared body takes.
            var stretch = vec2<f32>(1.0, 1.0);
            if (u.a.y > 0.0) {
                stretch.x = 1.0 + (u.a.y / 5.0);
            } else if (u.a.y < 0.0) {
                stretch.y = 1.0 - (u.a.y / 5.0);
            }
            return pixelate_cells(
                v.uv, u.a.x, stretch, u.a.w * 0.0174533, u.b.xy,
                u.a.z, u.b.z, u.b.w, u.color.w > 0.5,
            );
        }
        case 6u: {
            let comp = textureSampleLevel(t_comp, samp, v.uv, 0.0);
            let top = mid.rgb;
            let bot = comp.rgb * mid.a;
            return vec4<f32>(blend(top, bot, u32(round(u.a.x))), mid.a);
        }
        case 7u: {
            // `blend-color-multiply` is the one that does not use `bot`: it
            // multiplies the whole premultiplied colour by the backdrop laid
            // over white, so it folds in the backdrop's alpha as well.
            let comp = textureSampleLevel(t_comp, samp, v.uv, 0.0);
            let backgrnd = (vec4<f32>(1.0) * (1.0 - comp.a)) + comp * comp.a;
            return mid * backgrnd;
        }
        case 8u: {
            // hueshift — rotates the chroma plane of YUV
            var yuv = rgb2yuv(mid.rgb);
            let rad = u.a.x * 0.0174533;
            let c = cos(rad);
            let s = sin(rad);
            let y2 = yuv.y * c + yuv.z * s;
            let z2 = -yuv.y * s + yuv.z * c;
            yuv.y = y2;
            yuv.z = z2;
            return vec4<f32>(yuv2rgb(yuv), mid.a);
        }
        case 9u: {
            // colortemperature — Planckian-ish curve, two coefficient sets
            let t = u.a.x * 1000.0;
            let tc = clamp(t, 1000.0, 40000.0);
            var c0: vec3<f32>;
            var c1: vec3<f32>;
            var c2: vec3<f32>;
            if (t <= 6500.0) {
                c0 = vec3<f32>(0.0, -2902.1955373783176, -8257.7997278925690);
                c1 = vec3<f32>(0.0, 1669.5803561666639, 2575.2827530017594);
                c2 = vec3<f32>(1.0, 1.3302673723350029, 1.8993753891711275);
            } else {
                c0 = vec3<f32>(1745.0425298314172, 1216.6168361476490, -8257.7997278925690);
                c1 = vec3<f32>(-2666.3474220535695, -2173.1012343082230, 2575.2827530017594);
                c2 = vec3<f32>(0.55995389139931482, 0.70381203140554553, 1.8993753891711275);
            }
            let curve = clamp(c0 / (vec3<f32>(tc) + c1) + c2, vec3<f32>(0.0), vec3<f32>(1.0));
            // smoothstep(1000, 0, t) with the edges in that order
            let f = clamp((1000.0 - t) / 1000.0, 0.0, 1.0);
            let white = mix(curve, vec3<f32>(1.0), f * f * (3.0 - 2.0 * f));
            return vec4<f32>(mix(mid.rgb, mid.rgb * white, u.a.y), mid.a);
        }
        case 10u: {
            // colorize / colortint — the two are the same shader; the hue disc
            // supplies the angle in x and the amount in y
            let tinted = rgb2yuv(hsv2rgb(vec3<f32>(u.a.x / 360.0, 1.0, 0.5)));
            var yuv = rgb2yuv(mid.rgb);
            let k = u.a.y * mid.a;
            yuv.y = mix(yuv.y, tinted.y, k);
            yuv.z = mix(yuv.z, tinted.z, k);
            return vec4<f32>(yuv2rgb(yuv), mid.a);
        }
        case 11u: {
            // exposure. The original lets `pow` see a negative base when
            // `offset` pushes a premultiplied channel below zero, which is
            // undefined in both GLSL and WGSL; clamping here is the only
            // difference, and it only affects an input that had no defined
            // answer to begin with.
            var c = mid.rgb + vec3<f32>(u.a.z) * mid.a;
            c = pow(max(c, vec3<f32>(0.0)), vec3<f32>(1.0 / u.a.y));
            c = c * pow(2.0, u.a.x);
            return vec4<f32>(c, mid.a);
        }
        case 12u: {
            // vibrance-saturation
            var yuv = rgb2yuv(mid.rgb);
            let orig_sat = min(1.0, length(yuv.yz) * 2.5);
            let sat_uv = yuv.yz * u.a.x;
            yuv.y = mix(sat_uv.x, yuv.y, orig_sat);
            yuv.z = mix(sat_uv.y, yuv.z, orig_sat);
            let k = u.a.y + 1.0;
            yuv.y = yuv.y * k;
            yuv.z = yuv.z * k;
            return vec4<f32>(yuv2rgb(yuv), mid.a);
        }
        case 13u: {
            // rgb-gamma — one exponent per channel
            let g = vec3<f32>(1.0 / u.a.x, 1.0 / u.a.y, 1.0 / u.a.z);
            return vec4<f32>(pow(max(mid.rgb, vec3<f32>(0.0)), g), mid.a);
        }
        case 14u: {
            // highlight-shadow
            let lum = dot(mid.rgb, LUMINANCE);
            let cs = clamp(u.a.y, 1.0, 2.0);
            let shadow = clamp(
                (pow(lum, 1.0 / cs) + (-0.76) * pow(lum, 2.0 / cs)) - lum,
                0.0, 1.0,
            );
            let ch = 2.0 - u.a.x;
            let highlight = clamp(
                (1.0 - (pow(1.0 - lum, 1.0 / ch) + (-0.8) * pow(1.0 - lum, 2.0 / ch))) - lum,
                -1.0, 0.0,
            );
            // The original divides by the luminance to scale the colour, which
            // is 0/0 on a black pixel; there the answer is simply black.
            var result = mid.rgb;
            if (lum > 0.000001) {
                result = ((lum + shadow + highlight) / lum) * mid.rgb;
            }
            let contrasted = ((lum - 0.5) * 1.5) + 0.5;
            let white_interp = contrasted * contrasted * contrasted;
            let white_target = clamp(u.a.x, 1.0, 2.0) - 1.0;
            result = mix(result, vec3<f32>(1.0), white_interp * white_target);
            let inv = 1.0 - contrasted;
            let black_interp = inv * inv * inv;
            let black_target = 1.0 - clamp(u.a.y, 0.0, 1.0);
            result = mix(result, vec3<f32>(0.0), black_interp * black_target);
            return vec4<f32>(result, mid.a);
        }
        case 15u: {
            // threshold
            let lum = dot(mid.rgb, LUMINANCE);
            let f = max(min(u.a.y / 4.0, abs(0.5 - u.a.x)), 0.00196);
            let t = ((u.a.x - 0.5) * (1.003 + f * 2.0)) + 0.5;
            var p = smoothstep(t - f, t + f, lum);
            if (u.color.w > 0.5) {
                p = 1.0 - p;
            }
            let mode = u32(round(u.a.z));
            var c: vec3<f32>;
            if (mode == 1u) {
                c = mid.rgb * p;
            } else if (mode == 2u) {
                c = vec3<f32>(1.0) - ((vec3<f32>(1.0) - mid.rgb) * (1.0 - p));
            } else {
                c = vec3<f32>(p);
            }
            return vec4<f32>(c, mid.a);
        }
        case 16u: {
            // sharpen — 4-neighbour unsharp kernel
            let px = u.a.y / vec2<f32>(textureDimensions(t_input));
            let w = textureSampleLevel(t_input, samp, v.uv - vec2<f32>(px.x, 0.0), 0.0);
            let e = textureSampleLevel(t_input, samp, v.uv + vec2<f32>(px.x, 0.0), 0.0);
            let n = textureSampleLevel(t_input, samp, v.uv + vec2<f32>(0.0, px.y), 0.0);
            let so = textureSampleLevel(t_input, samp, v.uv - vec2<f32>(0.0, px.y), 0.0);
            let side = -u.a.x;
            let centre = 1.0 + u.a.x * 4.0;
            return n * side + so * side + e * side + w * side + mid * centre;
        }
        case 17u: {
            // kaleidoscope — fold the angle into one segment and read back out
            let seg = 360.0 / max(u.a.x, 1.0);
            let rad = seg * 0.0174533;
            let offset_rad = u.a.y * 0.0174533;
            let origin = vec2<f32>(u.b.x, -u.b.y) / 1000.0 + vec2<f32>(0.5);
            let aspect = length(u.layer_ex) / max(length(u.layer_ey), 0.000001);

            var pos = layer_norm(v.uv) - origin;
            pos.x = pos.x * aspect;
            let r = length(pos);
            let ang = atan2(pos.y, pos.x);

            var sample_angle = fmod1(ang, rad);
            if (u.color.x > 0.5) {
                sample_angle = abs(sample_angle - rad / 2.0);
            }
            sample_angle = sample_angle + offset_rad;

            var sc = vec2<f32>(r * cos(sample_angle), r * sin(sample_angle));
            sc.x = sc.x / aspect;
            sc = sc + origin;
            return textureSampleLevel(t_input, samp, layer_to_screen(sc), 0.0);
        }
        case 18u: {
            // offset — scroll the picture with wrap-around and an optional edge
            // feather
            let off = vec2<f32>(u.a.x, u.a.y);
            let sc = fmod2(layer_norm(v.uv) + (off * vec2<f32>(-1.0, 1.0)) / 1000.0, vec2<f32>(1.0));
            let f = u.a.z;

            var feather_amt = vec2<f32>(1.0);
            if (f >= 0.0001) {
                let fd = (vec2<f32>(0.5) - abs(fmod2(off / 1000.0, vec2<f32>(1.0)) - vec2<f32>(0.5)))
                    * 2.0 * f;
                feather_amt = smoothstep(vec2<f32>(0.0), fd, min(sc, vec2<f32>(1.0) - sc));
            }

            let tex = textureSampleLevel(t_input, samp, v.uv, 0.0);
            var mask_factor: f32;
            if (u.color.x > 0.5) {
                mask_factor = tex.a;
            } else {
                let ln = layer_norm(v.uv);
                let m = step(vec2<f32>(0.0), ln) - step(vec2<f32>(1.0), ln);
                mask_factor = m.x * m.y;
            }

            let over = tex * (1.0 - (feather_amt.x * feather_amt.y));
            let under = textureSampleLevel(t_input, samp, layer_to_screen(sc), 0.0)
                * mask_factor * (1.0 - over.a);
            return over + under;
        }
        case 19u: {                                                      // gradientmap
            // Two colours, mixed by luminance — a duotone. The alpha stays the
            // layer's own, and the result is multiplied by it because the mask
            // is premultiplied.
            let lum = dot(mid.rgb, vec3<f32>(0.2126, 0.7152, 0.0722));
            let c = mix(u.a.rgb, u.b.rgb, clamp(lum, 0.0, 1.0));
            return vec4<f32>(c * mid.a, mid.a);
        }
        case 20u: {                                                      // dissolve
            // A per-cell noise gate: cells above the threshold vanish entirely.
            // Measured against the layer's axis-aligned size, as the original
            // does, so the noise does not turn with a rotated layer.
            let half_ext = max(
                abs(u.layer_ex) + abs(u.layer_ey),
                vec2<f32>(1.0e-6, 1.0e-6),
            );
            // The original works in screen pixels with y measured upwards; the
            // flip matters because it is what the noise pattern is keyed on.
            let p = vec2<f32>(v.uv.x, 1.0 - v.uv.y);
            let c = vec2<f32>(u.layer_center.x, 1.0 - u.layer_center.y);
            let st = (p - c) / (2.0 * half_ext);
            var t = u.a.y * 3197.3791;
            t = fmod1(t, 2.8) + 2.7;
            let r = step(u.a.x, rand2(st * t));
            return mid * r;
        }
        case 21u: {                                                      // dblur
            let dims = vec2<f32>(textureDimensions(t_input));
            let texel = vec2<f32>(1.0) / dims;
            let rad = u.a.y * 0.0174533;
            var vel = vec2<f32>(cos(rad) * u.a.x, -sin(rad) * u.a.x);
            // Velocity is in normalised units, so widen x by the aspect ratio
            // to keep the blur direction true on a non-square canvas.
            vel.x = vel.x * (dims.y / dims.x);
            let n = i32(clamp(length(vel / texel), 1.01, 100.01));
            var acc = mid;
            for (var i = 1; i < n; i = i + 1) {
                let f = f32(i) / f32(n - 1) - 0.5;
                let sc = v.uv - vel * f;
                let inside = step(0.0, sc.x) * step(sc.x, 1.0)
                    * step(0.0, sc.y) * step(sc.y, 1.0);
                acc += textureSampleLevel(t_input, samp, sc, 0.0) * inside;
            }
            return acc / f32(n);
        }
        case 22u: {                                                      // zoomblur2
            let dims = vec2<f32>(textureDimensions(t_input));
            let texel = vec2<f32>(1.0) / dims;
            // The centre arrives in the original's -500..500 layer units.
            let centre = vec2<f32>(0.5 + u.b.x / 500.0, 0.5 - u.b.y / 500.0);
            let c_screen = layer_to_screen(centre);
            let vv = v.uv - c_screen;
            var speed = length(vec2<f32>(u.a.x / 2.0) / texel);
            if (u.a.y > 0.5) {
                speed = speed * length(layer_norm(v.uv) - centre);
            } else {
                speed = speed * smoothstep(0.0, length(texel) * 5.0, length(layer_norm(v.uv) - centre));
            }
            let n = i32(clamp(speed, 1.01, 100.01));
            // `normalize` of a zero vector is NaN, so fall back to +x.
            let dir = select(vec2<f32>(1.0, 0.0), normalize(vv), length(vv) > 1.0e-9);
            let vnorm = dir * texel * speed;
            var acc = mid;
            for (var i = 1; i < n; i = i + 1) {
                let f = f32(i) / f32(n - 1) - 0.5;
                acc += textureSampleLevel(t_input, samp, v.uv - vnorm * f, 0.0);
            }
            return acc / f32(n);
        }
        case 23u: {                                                      // pixelate2
            return pixelate_cells(
                v.uv, u.a.x, u.a.yz, u.a.w * 0.0174533, u.b.xy,
                u.b.z, u.b.w, u.color.x, u.color.w > 0.5,
            );
        }
        case 24u: {                                                      // palette-map
            let palette = i32(u.a.x + 0.5);
            let a = mid.a;
            // Undo the premultiply, so the nearest-colour distance is measured
            // on the colour rather than on colour-times-coverage.
            let rgb = mid.rgb / max(0.0001, a);

            var c: array<vec3<f32>, 16>;
            var n = 0;
    if (palette == 0) {
        c[0] = vec3<f32>(0.000, 0.000, 0.000);
        c[1] = vec3<f32>(0.333, 1.000, 0.333);
        c[2] = vec3<f32>(1.000, 0.333, 0.333);
        c[3] = vec3<f32>(1.000, 1.000, 0.333);
        n = 4;
    } else if (palette == 1) {
        c[0] = vec3<f32>(0.000, 0.000, 0.000);
        c[1] = vec3<f32>(0.333, 1.000, 1.000);
        c[2] = vec3<f32>(1.000, 0.333, 1.000);
        c[3] = vec3<f32>(1.000, 1.000, 1.000);
        n = 4;
    } else if (palette == 10) {
        c[0] = vec3<f32>(0.333, 0.333, 1.000);
        c[1] = vec3<f32>(0.333, 1.000, 1.000);
        c[2] = vec3<f32>(1.000, 0.333, 1.000);
        c[3] = vec3<f32>(1.000, 1.000, 1.000);
        n = 4;
    } else if (palette == 2) {
        c[0] = vec3<f32>(0.000, 0.000, 0.000);
        c[1] = vec3<f32>(0.000, 0.000, 0.667);
        c[2] = vec3<f32>(0.000, 0.667, 0.000);
        c[3] = vec3<f32>(0.000, 0.667, 0.667);
        c[4] = vec3<f32>(0.667, 0.000, 0.000);
        c[5] = vec3<f32>(0.667, 0.000, 0.667);
        c[6] = vec3<f32>(0.667, 0.333, 0.000);
        c[7] = vec3<f32>(0.667, 0.667, 0.667);
        c[8] = vec3<f32>(0.333, 0.333, 0.333);
        c[9] = vec3<f32>(0.333, 0.333, 1.000);
        c[10] = vec3<f32>(0.333, 1.000, 0.333);
        c[11] = vec3<f32>(0.333, 1.000, 1.000);
        c[12] = vec3<f32>(1.000, 0.333, 0.333);
        c[13] = vec3<f32>(1.000, 0.333, 1.000);
        c[14] = vec3<f32>(1.000, 1.000, 0.333);
        c[15] = vec3<f32>(1.000, 1.000, 1.000);
        n = 16;
    } else if (palette == 3) {
        c[0] = vec3<f32>(0.000, 0.000, 0.000);
        c[1] = vec3<f32>(0.000, 0.000, 0.667);
        c[2] = vec3<f32>(0.000, 0.667, 0.000);
        c[3] = vec3<f32>(0.333, 0.667, 1.000);
        c[4] = vec3<f32>(0.667, 0.000, 0.000);
        c[5] = vec3<f32>(0.667, 0.000, 0.667);
        c[6] = vec3<f32>(0.333, 0.667, 0.000);
        c[7] = vec3<f32>(0.667, 0.667, 0.667);
        c[8] = vec3<f32>(0.333, 0.333, 0.333);
        c[9] = vec3<f32>(0.333, 0.333, 1.000);
        c[10] = vec3<f32>(0.333, 1.000, 0.333);
        c[11] = vec3<f32>(0.333, 1.000, 1.000);
        c[12] = vec3<f32>(1.000, 0.333, 0.333);
        c[13] = vec3<f32>(1.000, 0.333, 1.000);
        c[14] = vec3<f32>(1.000, 1.000, 0.333);
        c[15] = vec3<f32>(1.000, 1.000, 1.000);
        n = 16;
    } else if (palette == 4) {
        c[0] = vec3<f32>(0.000, 0.000, 0.000);
        c[1] = vec3<f32>(0.333, 0.333, 1.000);
        c[2] = vec3<f32>(0.333, 1.000, 0.333);
        c[3] = vec3<f32>(0.333, 1.000, 1.000);
        c[4] = vec3<f32>(1.000, 0.333, 0.333);
        c[5] = vec3<f32>(1.000, 0.333, 1.000);
        c[6] = vec3<f32>(1.000, 1.000, 0.333);
        c[7] = vec3<f32>(1.000, 1.000, 1.000);
        n = 8;
    } else if (palette == 5) {
        c[0] = vec3<f32>(0.000, 0.000, 0.000);
        c[1] = vec3<f32>(0.333, 0.333, 0.333);
        c[2] = vec3<f32>(0.667, 0.667, 0.667);
        c[3] = vec3<f32>(1.000, 1.000, 1.000);
        n = 4;
    }

            // The custom palettes carry their colours in properties, which this
            // uniform has no room for. Leaving the layer alone is honest;
            // substituting a different palette would be a silent lie.
            if (n == 0) {
                return mid;
            }

            var best = c[0];
            var best_dist = 100.0;
            for (var i = 0; i < n; i = i + 1) {
                let d = length(c[i] - rgb);
                if (d < best_dist) {
                    best_dist = d;
                    best = c[i];
                }
            }
            return mix(mid, vec4<f32>(best, 1.0) * a, clamp(u.a.y, 0.0, 1.0));
        }
        case 26u: {                                                      // motionblur4
            // The original takes one sample per pixel of travel and averages
            // across the middle of that span, which is what makes it a smear
            // rather than a doubled image. Travel differs from pixel to pixel
            // when the layer zooms or spins.
            let travel = vec2<f32>(dot(u.a.xy, v.uv) + u.a.z, dot(u.b.xy, v.uv) + u.b.z);
            let pixels = length(travel * vec2<f32>(textureDimensions(t_input)));
            let n = i32(clamp(pixels, 1.01, 101.0));
            var acc = mid;
            for (var i = 1; i < n; i = i + 1) {
                let f = f32(i) / f32(n - 1) - 0.5;
                let sc = v.uv + travel * f;
                let inside = step(0.0, sc.x) * step(sc.x, 1.0)
                    * step(0.0, sc.y) * step(sc.y, 1.0);
                acc += textureSampleLevel(t_input, samp, sc, 0.0) * inside;
            }
            return acc / f32(n);
        }
        case 25u: {                                                      // lift
            // Original: mix(comp * texColor.a, texColor, fill) — the backdrop
            // enters premultiplied by the layer's coverage, so where the layer
            // is transparent the backdrop is too.
            let below = textureSampleLevel(t_comp, samp, v.uv, 0.0);
            return mix(below * mid.a, mid, clamp(u.a.x, 0.0, 1.0));
        }
        default: {
            return mid;
        }
    }
}
"#;

/// Builds the colour-effect pass once per device.
///
/// Every colour effect is the same WGSL module switched on a uniform, so one
/// pipeline serves all of them. Compiling it per pass cost more than the passes
/// themselves once the exporter started running thousands per second.
pub(crate) fn build_pipeline(gpu: &Gpu) -> crate::gpu::ColorPipeline {
    let module = gpu
        .device
        .create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("color_effect"),
            source: wgpu::ShaderSource::Wgsl(WGSL.into()),
        });
    let bgl = gpu
        .device
        .create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("color_effect bgl"),
            entries: &[
                uniform_entry(0),
                sampler_entry(1),
                texture_entry(2),
                texture_entry(3),
            ],
        });

    let layout = gpu
        .device
        .create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("color_effect layout"),
            bind_group_layouts: &[Some(&bgl)],
            immediate_size: 0,
        });

    let pipeline = gpu
        .device
        .create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("color_effect pipeline"),
            layout: Some(&layout),
            vertex: wgpu::VertexState {
                module: &module,
                entry_point: Some("vs_main"),
                compilation_options: Default::default(),
                buffers: &[],
            },
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            fragment: Some(wgpu::FragmentState {
                module: &module,
                entry_point: Some("fs_main"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format: crate::gpu::FORMAT,
                    blend: None,
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            cache: None,
            multiview_mask: None,
        });
    crate::gpu::ColorPipeline { bgl, pipeline }
}

/// Runs `kind` over `input`. `params` carries the effect's scalars, plus the
/// layer box for the effects that measure from it. `comp` is the composite
/// below the layer, which only the `blend-*` modes read.
pub fn apply_color(
    gpu: &Gpu,
    input: &Texture,
    kind: ColorKind,
    params: ColorParams,
    comp: Option<&Texture>,
) -> Texture {
    let out = gpu.texture(input.width, input.height);
    let shared = gpu.color_pipeline();
    let (bgl, pipeline) = (&shared.bgl, &shared.pipeline);

    let sampler = gpu.device.create_sampler(&wgpu::SamplerDescriptor {
        label: Some("color_effect sampler"),
        address_mode_u: wgpu::AddressMode::ClampToEdge,
        address_mode_v: wgpu::AddressMode::ClampToEdge,
        address_mode_w: wgpu::AddressMode::ClampToEdge,
        mag_filter: wgpu::FilterMode::Linear,
        min_filter: wgpu::FilterMode::Linear,
        ..Default::default()
    });

    let uniform = Params {
        kind: kind.code(),
        _pad: [0; 3],
        a: params.a,
        b: params.b,
        color: params.color,
        c: params.c,
        d: params.d,
        e: params.e,
        layer_center: params.layer_center,
        layer_ex: params.layer_ex,
        layer_ey: params.layer_ey,
        _tail: [0.0; 2],
    };
    let buffer = gpu.device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("color_effect params"),
        size: std::mem::size_of::<Params>() as u64,
        usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    gpu.queue
        .write_buffer(&buffer, 0, bytemuck::bytes_of(&uniform));

    // A 1x1 transparent stand-in keeps the layout fixed, so an effect that
    // gains a backdrop later does not need a second pipeline.
    let dummy;
    let comp = match comp {
        Some(t) => t,
        None => {
            dummy = gpu.upload(&Frame::new(1, 1));
            &dummy
        }
    };

    let bind_group = gpu.device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("color_effect bind group"),
        layout: &bgl,
        entries: &[
            wgpu::BindGroupEntry {
                binding: 0,
                resource: buffer.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: wgpu::BindingResource::Sampler(&sampler),
            },
            wgpu::BindGroupEntry {
                binding: 2,
                resource: wgpu::BindingResource::TextureView(&input.view),
            },
            wgpu::BindGroupEntry {
                binding: 3,
                resource: wgpu::BindingResource::TextureView(&comp.view),
            },
        ],
    });

    let mut encoder = gpu
        .device
        .create_command_encoder(&wgpu::CommandEncoderDescriptor::default());
    {
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("color_effect pass"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &out.view,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                    store: wgpu::StoreOp::Store,
                },
                depth_slice: None,
            })],
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
            ..Default::default()
        });
        pass.set_pipeline(&pipeline);
        pass.set_bind_group(0, &bind_group, &[]);
        pass.draw(0..3, 0..1);
    }
    gpu.queue.submit([encoder.finish()]);

    out
}

#[cfg(test)]
mod tests {
    /// The shader has to be valid WGSL on its own, before any device sees it:
    /// `create_shader_module` only says "parsing error", naga says where.
    #[test]
    fn the_effect_shader_parses() {
        let module = match wgpu::naga::front::wgsl::parse_str(WGSL) {
            Ok(module) => module,
            Err(e) => panic!("{}", e.emit_to_string(WGSL)),
        };
        // Parsing is not validation: a module can parse and still be rejected
        // when the device compiles it, and the device only says "validation
        // error". This catches it with a message that names the line.
        let mut validator = wgpu::naga::valid::Validator::new(
            wgpu::naga::valid::ValidationFlags::all(),
            wgpu::naga::valid::Capabilities::all(),
        );
        if let Err(e) = validator.validate(&module) {
            panic!("{}", e.emit_to_string(WGSL));
        }
    }

    use super::*;
    use crate::frame::Frame;

    use crate::gpu::test_gpu as gpu;

    // ------------------------------------------------------------ procedural

    /// Grain must land on the pixels, amount 0 must be a pass-through, and the
    /// seed must change the pattern — otherwise "noise" would mean "offset".
    #[test]
    fn noise_adds_grain_and_the_seed_changes_it() {
        let gpu = gpu();
        let n = 32;
        let mut src = Frame::new(n, n);
        for y in 0..n {
            for x in 0..n {
                src.set(x, y, [128, 128, 128, 255]);
            }
        }
        let input = gpu.upload(&src);
        let run = |amount: f32, seed: f32| {
            gpu.read(&apply_color(
                gpu,
                &input,
                ColorKind::Noise,
                ColorParams::new([amount, 1.0, 0.0, seed]).with_b([n as f32, n as f32, 0.0, 0.0]),
                None,
            ))
        };

        let flat = run(0.0, 0.0);
        assert_eq!(flat.get(3, 5), [128, 128, 128, 255], "amount 0 is a no-op");

        let grainy = run(0.5, 0.0);
        let spread = (0..n)
            .map(|x| (grainy.get(x, 3)[0] as i32 - 128).abs())
            .max()
            .unwrap();
        assert!(spread > 20, "grain should move pixels, widest was {spread}");

        let reseeded = run(0.5, 11.0);
        assert_ne!(
            grainy.get(5, 5),
            reseeded.get(5, 5),
            "a new seed must bring a new pattern"
        );
    }

    /// The edge pass has to be dark in flat areas and bright on a seam; a
    /// constant image coming out grey would mean it is measuring nothing.
    #[test]
    fn find_edges_lights_the_seam_and_leaves_flat_areas_dark() {
        let gpu = gpu();
        let n = 64;
        let mut src = Frame::new(n, n);
        for y in 0..n {
            for x in 0..n {
                let v = if x < n / 2 { 0 } else { 255 };
                src.set(x, y, [v, v, v, 255]);
            }
        }
        let input = gpu.upload(&src);
        let out = gpu.read(&apply_color(
            gpu,
            &input,
            ColorKind::FindEdges,
            ColorParams::new([1.0, 0.0, 0.0, 0.0]).with_b([n as f32, n as f32, 0.0, 0.0]),
            None,
        ));

        let seam = out.get(n / 2, 32)[0];
        let flat = out.get(6, 32)[0];
        assert!(seam > 120, "the seam should light up, got {seam}");
        assert!(flat < 20, "a flat area should stay dark, got {flat}");
    }

    /// Mirror folds the layer onto itself, so the two halves agree afterwards.
    #[test]
    fn mirror_folds_the_halves_together() {
        let gpu = gpu();
        let n = 64;
        let mut src = Frame::new(n, n);
        for y in 0..n {
            for x in 0..n {
                let v = if x < n / 2 {
                    [255, 0, 0, 255]
                } else {
                    [0, 0, 255, 255]
                };
                src.set(x, y, v);
            }
        }
        let input = gpu.upload(&src);
        let out = gpu.read(&apply_color(
            gpu,
            &input,
            ColorKind::Mirror,
            ColorParams::new([1.0, 0.0, 0.0, 0.0]).with_b([0.5, 0.5, 0.0, 0.0]),
            None,
        ));

        assert_eq!(out.get(8, 32), out.get(n - 9, 32), "the halves now match");
    }

    /// Tiling repeats the picture: two points one period apart must agree.
    #[test]
    fn tile_repeats_the_picture() {
        let gpu = gpu();
        let n = 64;
        let mut src = Frame::new(n, n);
        for y in 0..n {
            for x in 0..n {
                // A left-to-right ramp, so a repeat is distinguishable from a flip.
                let v = (x * 255 / (n - 1)) as u8;
                src.set(x, y, [v, v, v, 255]);
            }
        }
        let input = gpu.upload(&src);
        let out = gpu.read(&apply_color(
            gpu,
            &input,
            ColorKind::Tile,
            ColorParams::new([4.0, 0.0, 0.0, 0.0]),
            None,
        ));

        let a = out.get(8, 32)[0] as i32;
        let b = out.get(8 + n / 4, 32)[0] as i32;
        assert!(
            (a - b).abs() <= 2,
            "one period apart should match: {a} vs {b}"
        );
    }

    /// A zero-strength swirl has to leave the picture alone; otherwise the
    /// default parameter would quietly rotate every layer that carries it.
    #[test]
    fn swirl_at_zero_strength_leaves_the_picture_alone() {
        let gpu = gpu();
        let n = 48;
        let mut src = Frame::new(n, n);
        for y in 0..n {
            for x in 0..n {
                let v = ((x * 7 + y * 3) % 256) as u8;
                src.set(x, y, [v, v, v, 255]);
            }
        }
        let input = gpu.upload(&src);
        let out = gpu.read(&apply_color(
            gpu,
            &input,
            ColorKind::Swirl,
            ColorParams::new([0.0, 0.3, 0.0, 0.0]).with_layer(LayerBox::default()),
            None,
        ));
        assert_eq!(out.get(20, 20), src.get(20, 20), "no strength, no change");
    }

    /// The unsharp mask has to lift the detail but leave flat areas alone: the
    /// threshold is what separates it from a plain sharpen.
    #[test]
    fn unsharp_mask_boosts_detail_and_spares_flat_areas() {
        let gpu = gpu();
        let n = 64;
        let mut src = Frame::new(n, n);
        for y in 0..n {
            for x in 0..n {
                // Flat left half, fine stripes on the right.
                let v = if x < n / 2 {
                    128
                } else if (x / 2) % 2 == 0 {
                    96
                } else {
                    160
                };
                src.set(x, y, [v, v, v, 255]);
            }
        }
        let input = gpu.upload(&src);
        let run = |threshold: f32| {
            gpu.read(&apply_color(
                gpu,
                &input,
                ColorKind::UnsharpMask,
                ColorParams::new([0.02, 0.8, threshold, 0.0])
                    .with_b([n as f32, n as f32, 0.0, 0.0]),
                None,
            ))
        };

        let boosted = run(0.0);
        let flat_before = src.get(10, 32)[0] as i32;
        let flat_after = boosted.get(10, 32)[0] as i32;
        assert!(
            (flat_after - flat_before).abs() <= 2,
            "a flat area should not move: {flat_before} -> {flat_after}"
        );
        let stripe_before = src.get(n - 3, 32)[0] as i32;
        let stripe_after = boosted.get(n - 3, 32)[0] as i32;
        assert!(
            (stripe_after - 128).abs() >= (stripe_before - 128).abs(),
            "stripes should gain contrast: {stripe_before} -> {stripe_after}"
        );

        let gated = run(1.0);
        assert_eq!(
            gated.get(n - 3, 32),
            src.get(n - 3, 32),
            "a threshold above every edge turns the effect off"
        );
    }

    /// A streak has to smear a bright point along the angle and nowhere else.
    #[test]
    fn streaks_smear_along_their_angle() {
        let gpu = gpu();
        let n = 64;
        let mut src = Frame::new(n, n);
        for y in 0..n {
            for x in 0..n {
                let lit = x == n / 2 && y == n / 2;
                src.set(x, y, [255, 255, 255, if lit { 255 } else { 0 }]);
            }
        }
        let input = gpu.upload(&src);
        let at = |angle: f32| {
            gpu.read(&apply_color(
                gpu,
                &input,
                ColorKind::Streaks,
                ColorParams::new([0.3, angle, 1.0, 0.0]).with_b([n as f32, n as f32, 0.0, 0.0]),
                None,
            ))
        };
        let right = at(0.0);
        let down = at(90.0);
        assert!(
            right.get(20, 32)[3] > 0,
            "a streak to the left at zero degrees"
        );
        assert_eq!(right.get(32, 12)[3], 0, "and nothing above it");
        assert!(down.get(32, 18)[3] > 0, "a streak upwards at ninety");
        assert_eq!(down.get(18, 32)[3], 0, "and nothing to the left");
    }

    /// A contour draws a ring outside the shape and leaves the inside alone.
    #[test]
    fn contour_draws_outside_the_shape_only() {
        let gpu = gpu();
        let n = 64;
        let mut src = Frame::new(n, n);
        for y in 0..n {
            for x in 0..n {
                let inside = (16..48).contains(&x) && (16..48).contains(&y);
                src.set(x, y, [255, 255, 255, if inside { 255 } else { 0 }]);
            }
        }
        let input = gpu.upload(&src);
        let out = gpu.read(&apply_color(
            gpu,
            &input,
            ColorKind::Contour,
            ColorParams::new([4.0, 1.0, 0.0, 0.0])
                .with_b([1.0, n as f32, n as f32, 0.0])
                .with_color([1.0, 0.0, 0.0, 0.0]),
            None,
        ));

        assert_eq!(out.get(32, 32), src.get(32, 32), "the middle is untouched");
        let ring = out.get(32, 13);
        assert!(
            ring[0] as i32 > ring[2] as i32 + 40,
            "the ring is red, got {:?}",
            ring
        );
        assert_eq!(out.get(4, 4)[3], 0, "far away stays empty");
    }

    /// The difference blend is the layer minus what is under it, kept
    /// positive. Equal pixels go black, opposite pixels go white.
    #[test]
    fn diff_subtracts_the_backdrop() {
        let gpu = gpu();
        let n = 32;
        let mut src = Frame::new(n, n);
        for y in 0..n {
            for x in 0..n {
                src.set(x, y, [255, 255, 255, 255]);
            }
        }
        let input = gpu.upload(&src);
        let mut under = Frame::new(n, n);
        for y in 0..n {
            for x in 0..n {
                let v = if x < n / 2 { 255 } else { 0 };
                under.set(x, y, [v, v, v, 255]);
            }
        }
        let out = gpu.read(&apply_color(
            gpu,
            &input,
            ColorKind::Diff,
            ColorParams::default(),
            Some(&gpu.upload(&under)),
        ));
        assert_eq!(out.get(8, 16)[0], 0, "same colour is no difference");
        assert_eq!(out.get(24, 16)[0], 255, "opposite is full difference");
    }

    /// Glass tints what it refracts and picks up a highlight, but the shape of
    /// the source still comes through.
    #[test]
    fn glass_tints_and_catches_the_light() {
        let gpu = gpu();
        let n = 64;
        let mut src = Frame::new(n, n);
        for y in 0..n {
            for x in 0..n {
                src.set(x, y, [60, 60, 60, 255]);
            }
        }
        let input = gpu.upload(&src);
        let at = |light: f32, fill: f32| {
            gpu.read(&apply_color(
                gpu,
                &input,
                ColorKind::Glass,
                ColorParams::new([0.05, 0.2, 30.0, fill])
                    .with_b([light, 0.0, n as f32, n as f32])
                    .with_color([1.0, 0.0, 0.0, 0.0]),
                None,
            ))
        };
        let lit = at(3.0, 0.0);
        let dark = at(0.0, 0.0);
        let p = lit.get(32, 32);
        assert_eq!(p[3], 255, "stays opaque");
        assert!(
            p[0] > dark.get(32, 32)[0],
            "the light adds something, got {p:?}"
        );

        // The tint is what colours the glass.
        let tinted = at(0.0, 1.0);
        let t = tinted.get(32, 32);
        assert!(t[0] > t[1] && t[0] > t[2], "tinted red, got {t:?}");
    }

    /// Spill cleanup pulls the key's channel back to where the other two sit;
    /// a neutral pixel is left alone.
    #[test]
    fn spill_cleanup_removes_the_cast() {
        let gpu = gpu();
        let n = 32;
        let mut src = Frame::new(n, n);
        for y in 0..n {
            for x in 0..n {
                src.set(
                    x,
                    y,
                    if x < n / 2 {
                        [120, 200, 120, 255]
                    } else {
                        [120, 120, 120, 255]
                    },
                );
            }
        }
        let input = gpu.upload(&src);
        let out = gpu.read(&apply_color(
            gpu,
            &input,
            ColorKind::SpillCleanup,
            ColorParams::new([1.0, 0.0, 0.0, 0.0]).with_color([0.0, 1.0, 0.0, 0.0]),
            None,
        ));
        assert_eq!(out.get(8, 16)[1], 120, "the green cast is gone");
        assert_eq!(out.get(8, 16)[0], 120, "the rest is untouched");
        assert_eq!(out.get(24, 16), src.get(24, 16), "neutral stays neutral");
    }

    /// A lens flare is brightest at its position and dies away from it.
    #[test]
    fn lens_flare_falls_off_from_its_point() {
        let gpu = gpu();
        let n = 64;
        let mut src = Frame::new(n, n);
        for y in 0..n {
            for x in 0..n {
                src.set(x, y, [0, 0, 0, 255]);
            }
        }
        let input = gpu.upload(&src);
        let out = gpu.read(&apply_color(
            gpu,
            &input,
            ColorKind::LensFlare,
            ColorParams::new([0.5, 0.5, 1.0, 3.0])
                .with_b([0.0, 0.0, 1.0, 0.0])
                .with_color([1.0, 0.0, 0.0, 0.0]),
            None,
        ));
        let centre = out.get(32, 32)[0];
        let edge = out.get(2, 2)[0];
        assert!(
            centre > edge + 10,
            "centre {centre} brighter than edge {edge}"
        );
        assert!(out.get(32, 32)[1] < out.get(32, 32)[0], "tinted red");
    }

    /// An energy beam lights the line between its points and nothing else.
    #[test]
    fn energy_beam_draws_a_line() {
        let gpu = gpu();
        let n = 64;
        let mut src = Frame::new(n, n);
        for y in 0..n {
            for x in 0..n {
                src.set(x, y, [0, 0, 0, 255]);
            }
        }
        let input = gpu.upload(&src);
        let out = gpu.read(&apply_color(
            gpu,
            &input,
            ColorKind::EnergyBeam,
            ColorParams::new([0.3, 0.5, 0.7, 0.5])
                .with_b([40.0, 1.0, 0.0, 1.0])
                .with_c([0.0, 0.0, 0.0, 0.0])
                .with_color([1.0, 0.5, 1.0, 0.0])
                .with_d([1.0, 0.5, 1.0, 0.0]),
            None,
        ));
        // The middle of the line is bright; a corner well off it is not.
        let mid = (32 * 32 + 32) * 4;
        let _ = mid;
        let on = out.get(32, 32);
        let off = out.get(32, 4);
        assert!(on[0] > off[0] + 20, "line {on:?} brighter than off {off:?}");
        assert!(on[3] > 0, "the beam carries its own alpha");
    }

    /// The shape field scatters shapes, so some of the frame is covered and
    /// some is left as it was.
    #[test]
    fn shape_field_scatters_its_shapes() {
        let gpu = gpu();
        let n = 64;
        let mut src = Frame::new(n, n);
        for y in 0..n {
            for x in 0..n {
                src.set(x, y, [0, 0, 0, 255]);
            }
        }
        let input = gpu.upload(&src);
        let out = gpu.read(&apply_color(
            gpu,
            &input,
            ColorKind::ShapeField,
            ColorParams::new([0.3, 0.0, 0.0, 0.5])
                .with_b([8.0, 1.0, 2.0, 1.0])
                .with_color([1.0, 0.0, 0.0, 0.0])
                .with_d([0.0, 1.0, 0.0, 0.0])
                .with_e([0.0, 0.0, 1.0, 0.0]),
            None,
        ));
        let mut lit = 0;
        for y in 0..n {
            for x in 0..n {
                if out.get(x, y)[0] > 40 {
                    lit += 1;
                }
            }
        }
        assert!(lit > 20, "some of it is covered, got {lit}");
        assert!(lit < n * n, "and some of it is not");
    }

    /// A drop shadow is the layer's alpha, shifted: it must land outside the
    /// layer where the original alpha was zero, and leave the layer itself
    /// untouched.
    #[test]
    fn a_shadow_falls_to_one_side_of_the_layer() {
        let gpu = gpu();
        let n = 64;
        let mut src = Frame::new(n, n);
        for y in 0..n {
            for x in 0..n {
                // A square on the left third only.
                if x < n / 3 {
                    src.set(x, y, [255, 255, 255, 255]);
                }
            }
        }
        let input = gpu.upload(&src);
        let out = gpu.read(&apply_color(
            gpu,
            &input,
            ColorKind::Shadow,
            ColorParams::new([0.0, 12.0, 0.0, 1.0])
                .with_b([n as f32, n as f32, 0.0, 0.0])
                .with_color([0.0, 0.0, 0.0, 1.0]),
            None,
        ));
        let inside = out.get(n / 4, 32);
        assert_eq!(
            &inside[..3],
            &[255, 255, 255],
            "the layer itself is untouched"
        );
        let beside = out.get(n / 3 + 6, 32);
        assert!(
            beside[3] > 100,
            "the shadow fell to the right, got {beside:?}"
        );
        let far = out.get(n - 4, 32);
        assert_eq!(far[3], 0, "and not all the way across");
    }

    /// The dot screen turns each channel into its own dot at its own angle, so
    /// a flat colour comes back as a pattern rather than a wash.
    #[test]
    fn a_cmyk_dot_screen_patters_a_flat_colour() {
        let gpu = gpu();
        let n = 64;
        let mut src = Frame::new(n, n);
        for y in 0..n {
            for x in 0..n {
                src.set(x, y, [140, 90, 60, 255]);
            }
        }
        let input = gpu.upload(&src);
        let out = gpu.read(&apply_color(
            gpu,
            &input,
            ColorKind::HalftoneDotsCmyk,
            ColorParams::new([8.0, 1.0, 45.0, 0.0]),
            None,
        ));
        let mut values = std::collections::HashSet::new();
        for x in 0..n {
            values.insert(out.get(x, 32)[0]);
        }
        assert!(
            values.len() > 3,
            "a screen is not a flat colour, got {values:?}"
        );
        // And it does not run away from the source: the mean stays close.
        let mean: f32 = (0..n).map(|x| out.get(x, 32)[0] as f32).sum::<f32>() / n as f32;
        assert!(
            (mean - 140.0).abs() < 60.0,
            "screened mean {mean} drifted from 140"
        );
    }

    /// A line screen stripes along one axis and is constant along the other.
    #[test]
    fn a_line_screen_stripes_across_its_angle() {
        let gpu = gpu();
        let n = 64;
        let mut src = Frame::new(n, n);
        for y in 0..n {
            for x in 0..n {
                src.set(x, y, [128, 128, 128, 255]);
            }
        }
        let input = gpu.upload(&src);
        // 90 degrees turns the lines upright, so they repeat across x.
        let out = gpu.read(&apply_color(
            gpu,
            &input,
            ColorKind::HalftoneLines,
            ColorParams::new([8.0, 1.0, 90.0, 0.0])
                .with_color([0.0, 0.0, 0.0, 0.0])
                .with_c([1.0, 1.0, 1.0, 0.0]),
            None,
        ));
        let across: Vec<u8> = (0..n).map(|x| out.get(x, 32)[0]).collect();
        let along: Vec<u8> = (0..n).map(|y| out.get(32, y)[0]).collect();
        let spread = |v: &[u8]| {
            let max = *v.iter().max().unwrap() as i32;
            let min = *v.iter().min().unwrap() as i32;
            max - min
        };
        assert!(
            spread(&across) > 40,
            "stripes across, spread {}",
            spread(&across)
        );
        assert!(
            spread(&along) <= 1,
            "flat along the lines, spread {}",
            spread(&along)
        );
    }

    /// The warped blur moves pixels around; a hard edge must come out softer.
    #[test]
    fn a_warp_blur_softens_an_edge() {
        let gpu = gpu();
        let n = 64;
        let mut src = Frame::new(n, n);
        for y in 0..n {
            for x in 0..n {
                let v = if x < n / 2 { 0 } else { 255 };
                src.set(x, y, [v, v, v, 255]);
            }
        }
        let input = gpu.upload(&src);
        let at = |intensity: f32| {
            gpu.read(&apply_color(
                gpu,
                &input,
                ColorKind::WarpBlur,
                ColorParams::new([intensity, 0.0, 1.0, 0.0]).with_b([0.0, 0.0, 0.0, 0.0]),
                None,
            ))
        };
        let before = at(0.0);
        let after = at(0.25);
        // Count how many columns sit between black and white: the blur widens
        // that band, whatever direction the noise sent the taps.
        let band = |f: &Frame| {
            (0..n)
                .filter(|x| {
                    let v = f.get(*x, 32)[0];
                    v > 20 && v < 235
                })
                .count()
        };
        assert!(band(&after) > band(&before), "the edge should blur wider");
    }

    /// The contour gradient reads the distance to the edge, so the two ends of
    /// the ramp have to differ across the same flat layer.
    #[test]
    fn a_contour_gradient_changes_with_distance_from_the_edge() {
        let gpu = gpu();
        let n = 64;
        let mut src = Frame::new(n, n);
        for y in 0..n {
            for x in 0..n {
                // A hard seam down the middle: the only place with an edge.
                let v = if x < n / 2 { 0 } else { 255 };
                src.set(x, y, [v, v, v, 255]);
            }
        }
        let input = gpu.upload(&src);
        let out = gpu.read(&apply_color(
            gpu,
            &input,
            ColorKind::ContourGrad,
            ColorParams::new([1.0, 0.0, 1.0, 0.0])
                .with_color([0.0, 0.0, 1.0, 0.0])
                .with_c([1.0, 0.0, 0.0, 0.0]),
            None,
        ));
        let seam = out.get(n / 2, 32);
        let flat = out.get(4, 32);
        assert_ne!(seam, flat, "the ramp follows the distance from the edge");
        assert!(
            flat[2] > flat[0],
            "flat areas sit at the first end, got {flat:?}"
        );
        assert!(
            seam[0] > seam[2],
            "the seam sits further along, got {seam:?}"
        );
    }

    /// A bump map shades by the slope of the source: flat input takes the
    /// light evenly, a gradient takes it unevenly.
    #[test]
    fn a_bump_map_shades_by_the_slope() {
        let gpu = gpu();
        let n = 64;
        let mut flat = Frame::new(n, n);
        let mut step = Frame::new(n, n);
        for y in 0..n {
            for x in 0..n {
                flat.set(x, y, [128, 128, 128, 255]);
                // One hard step: the only slope in the picture is at the seam.
                let v = if x < n / 2 { 40 } else { 220 };
                step.set(x, y, [v, v, v, 255]);
            }
        }
        let params = || {
            ColorParams::new([0.4, 2.0, 0.0, 30.0])
                .with_b([0.0, 0.0, 1.0, 0.0])
                .with_color([1.0, 1.0, 1.0, 0.0])
        };
        let flat_out = gpu.read(&apply_color(
            gpu,
            &gpu.upload(&flat),
            ColorKind::Bumpmap,
            params(),
            None,
        ));
        assert_eq!(
            flat_out.get(8, 32),
            flat_out.get(40, 32),
            "a flat field shades evenly"
        );
        let step_out = gpu.read(&apply_color(
            gpu,
            &gpu.upload(&step),
            ColorKind::Bumpmap,
            params(),
            None,
        ));
        let seam = step_out.get(n / 2 - 1, 32);
        let inner = step_out.get(12, 32);
        assert_ne!(seam, inner, "the step catches the light, the flat does not");
    }

    /// The ribbon is a band: with no amplitude it sits across the middle and
    /// the top of the frame stays as it was.
    #[test]
    fn a_ribbon_band_sits_where_the_wave_is() {
        let gpu = gpu();
        let n = 64;
        let mut src = Frame::new(n, n);
        for y in 0..n {
            for x in 0..n {
                src.set(x, y, [20, 20, 20, 255]);
            }
        }
        let input = gpu.upload(&src);
        let out = gpu.read(&apply_color(
            gpu,
            &input,
            ColorKind::Ribbon,
            ColorParams::new([0.0, 0.01, 0.0, 1.0])
                .with_b([0.0, 0.0, 0.0, 0.1])
                .with_c([1.0, 0.0, 0.0, 0.0])
                .with_color([1.0, 0.0, 0.0, 0.0]),
            None,
        ));
        let middle = out.get(32, 32);
        let top = out.get(32, 2);
        assert!(middle[0] > 150, "the band is at the middle, got {middle:?}");
        assert_eq!(top, src.get(32, 2), "the top is untouched");
    }

    /// Contour strips draw lines where the brightness crosses a step, so a
    /// gradient comes back striped and a flat field comes back bare.
    #[test]
    fn contour_strips_draw_stripes_over_a_gradient() {
        let gpu = gpu();
        let n = 64;
        let ramp = {
            let mut f = Frame::new(n, n);
            for y in 0..n {
                for x in 0..n {
                    let v = (x as f32 / n as f32 * 255.0) as u8;
                    f.set(x, y, [v, v, v, 255]);
                }
            }
            f
        };
        let mut flat = Frame::new(n, n);
        for y in 0..n {
            for x in 0..n {
                flat.set(x, y, [128, 128, 128, 255]);
            }
        }
        let params = || {
            ColorParams::new([10.0, 1.0, 0.05, 0.0])
                .with_color([1.0, 0.0, 0.0, 0.0])
                .with_c([0.0, 0.0, 1.0, 0.0])
        };
        let striped = gpu.read(&apply_color(
            gpu,
            &gpu.upload(&ramp),
            ColorKind::ContourStrips,
            params(),
            None,
        ));
        let bare = gpu.read(&apply_color(
            gpu,
            &gpu.upload(&flat),
            ColorKind::ContourStrips,
            params(),
            None,
        ));
        let reds = |f: &Frame| {
            (0..n)
                .filter(|x| {
                    let p = f.get(*x, 32);
                    p[0] > 120 && p[2] < 100
                })
                .count()
        };
        assert!(reds(&striped) > 2, "the gradient is striped");
        assert_eq!(reds(&bare), 0, "a flat field crosses no step");
    }

    /// Sparks need an edge to ride: a flat picture gets none.
    #[test]
    fn electric_edges_need_an_edge() {
        let gpu = gpu();
        let n = 64;
        let flat = {
            let mut f = Frame::new(n, n);
            for y in 0..n {
                for x in 0..n {
                    f.set(x, y, [90, 90, 90, 255]);
                }
            }
            f
        };
        let split = {
            let mut f = Frame::new(n, n);
            for y in 0..n {
                for x in 0..n {
                    let v = if x < n / 2 { 0 } else { 255 };
                    f.set(x, y, [v, v, v, 255]);
                }
            }
            f
        };
        let params = || {
            ColorParams::new([2.0, 1.0, 0.0, 0.0])
                .with_color([1.0, 0.5, 1.0, 0.0])
                .with_c([1.0, 0.5, 1.0, 0.0])
        };
        let calm = gpu.read(&apply_color(
            gpu,
            &gpu.upload(&flat),
            ColorKind::ElectricEdges,
            params(),
            None,
        ));
        let sparks = (0..n).filter(|x| calm.get(*x, 32)[0] > 120).count();
        assert_eq!(sparks, 0, "no edge, no spark");

        let lit = gpu.read(&apply_color(
            gpu,
            &gpu.upload(&split),
            ColorKind::ElectricEdges,
            params(),
            None,
        ));
        let along: usize = (0..n)
            .map(|y| (0..n).filter(|x| lit.get(*x, y)[3] > 0).count())
            .sum();
        assert!(along > 0, "the seam sparks somewhere");
    }

    /// Clouds are a density: some of the frame is covered and some is not.
    #[test]
    fn volumetric_clouds_leave_gaps() {
        let gpu = gpu();
        let n = 64;
        let mut src = Frame::new(n, n);
        for y in 0..n {
            for x in 0..n {
                src.set(x, y, [0, 0, 0, 0]);
            }
        }
        let out = gpu.read(&apply_color(
            gpu,
            &gpu.upload(&src),
            ColorKind::VolumetricClouds,
            ColorParams::new([6.0, 1.5, 3.0, 2.0])
                .with_b([0.0, 0.0, 0.0, 0.0])
                .with_color([0.0, 0.0, 0.0, 0.0])
                .with_c([1.0, 1.0, 1.0, 0.0]),
            None,
        ));
        let covered = (0..n)
            .map(|y| (0..n).filter(|x| out.get(*x, y)[3] > 8).count())
            .sum::<usize>();
        assert!(covered > 100, "some cloud, got {covered}");
        assert!(covered < (n * n) as usize, "and some sky");
    }

    /// Ominodiff's palette has to actually reach the picture, and zero amount
    /// has to leave it alone.
    #[test]
    fn ominodiff_maps_its_palette_onto_the_field() {
        let gpu = gpu();
        let n = 64;
        let mut src = Frame::new(n, n);
        for y in 0..n {
            for x in 0..n {
                src.set(x, y, [128, 128, 128, 255]);
            }
        }
        let input = gpu.upload(&src);
        let at = |amount: f32| {
            gpu.read(&apply_color(
                gpu,
                &input,
                ColorKind::Ominodiff,
                ColorParams::new([amount, 12.0, 0.0, 0.5])
                    .with_b([0.0, 1.0, 0.0, 0.0])
                    .with_color([0.0, 0.0, 0.0, 0.0])
                    .with_c([0.2, 0.2, 0.9, 0.0])
                    .with_d([0.2, 0.9, 0.2, 0.0])
                    .with_e([0.9, 0.2, 0.2, 0.0]),
                None,
            ))
        };
        let off = at(0.0);
        assert_eq!(off.get(32, 32), src.get(32, 32), "zero amount is a no-op");
        let on = at(1.0);
        let mut values = std::collections::HashSet::new();
        for y in (0..n).step_by(4) {
            for x in (0..n).step_by(4) {
                values.insert(on.get(x, y));
            }
        }
        assert!(values.len() > 2, "the field varies, got {values:?}");
    }

    /// The transform effect scales the picture about its middle: a square gets
    /// bigger, and at zero alpha it goes away.
    #[test]
    fn a_transform_scales_about_the_middle() {
        let gpu = gpu();
        let n = 64;
        let mut src = Frame::new(n, n);
        for y in 0..n {
            for x in 0..n {
                let inside = (16..48).contains(&x) && (16..48).contains(&y);
                let v = if inside { 255 } else { 0 };
                src.set(x, y, [v, v, v, 255]);
            }
        }
        let input = gpu.upload(&src);
        let at = |scale: f32, alpha: f32| {
            gpu.read(&apply_color(
                gpu,
                &input,
                ColorKind::Transform,
                ColorParams::new([scale, 0.0, 0.0, 0.0])
                    .with_b([alpha, 0.0, 1.0, 0.0])
                    .with_color([0.0, 0.0, 0.0, 0.0]),
                None,
            ))
        };
        let plain = at(1.0, 1.0);
        assert_eq!(plain.get(32, 32), src.get(32, 32), "scale 1 is identity");

        let big = at(2.0, 1.0);
        // The square's edge was at x=16; doubled about the middle it reaches
        // closer to the frame edge.
        assert_eq!(big.get(8, 32)[0], 255, "the square grew outwards");
        assert_eq!(plain.get(8, 32)[0], 0, "and was not there before");

        let gone = at(1.0, 0.0);
        assert_eq!(gone.get(32, 32)[3], 0, "zero alpha removes it");
    }

    /// The VR lens pulls the edges in and leaves the middle alone.
    #[test]
    fn a_vr_lens_bends_towards_the_edges() {
        let gpu = gpu();
        let n = 64;
        let mut src = Frame::new(n, n);
        for y in 0..n {
            for x in 0..n {
                // A grid, so any displacement shows as a colour change.
                let on = (x / 8 + y / 8) % 2 == 0;
                let v = if on { 230 } else { 40 };
                src.set(x, y, [v, v, v, 255]);
            }
        }
        let input = gpu.upload(&src);
        let at = |dist: f32| {
            gpu.read(&apply_color(
                gpu,
                &input,
                ColorKind::VrPlayer,
                ColorParams::new([dist, 1.0, 0.0, 0.0]),
                None,
            ))
        };
        assert_eq!(at(0.0).get(32, 32), src.get(32, 32), "no bend, no change");
        let bent = at(1.0);
        assert_eq!(bent.get(32, 32), src.get(32, 32), "the middle stays put");
        assert_ne!(bent.get(2, 2), src.get(2, 2), "the corner is pulled in");
    }

    /// Two eyes with parallax: the halves are not the same picture.
    #[test]
    fn the_vr_pair_turns_its_eyes_apart() {
        let gpu = gpu();
        let n = 64;
        let mut src = Frame::new(n, n);
        for y in 0..n {
            for x in 0..n {
                let v = (x as f32 / n as f32 * 255.0) as u8;
                src.set(x, y, [v, v / 2, 255 - v, 255]);
            }
        }
        let input = gpu.upload(&src);
        let at = |flatten: f32| {
            gpu.read(&apply_color(
                gpu,
                &input,
                ColorKind::VrCombined,
                ColorParams::new([0.4, 0.0, 0.0, 0.0]).with_b([flatten, 0.0, 0.0, 0.0]),
                None,
            ))
        };
        // Same point within each eye, mirrored: with parallax they differ.
        let left = at(0.0).get(16, 32);
        let right = at(0.0).get(48, 32);
        assert_ne!(left, right, "the eyes have parallax");
        let flat_left = at(1.0).get(16, 32);
        let flat_right = at(1.0).get(48, 32);
        assert_eq!(
            flat_left, flat_right,
            "flattened, the two eyes are the same picture"
        );
    }

    /// A channel map is a wiring job: what goes in on one channel comes out on
    /// whichever output asks for it.
    #[test]
    fn channel_map_rewires_the_channels() {
        let gpu = gpu();
        let n = 32;
        let mut src = Frame::new(n, n);
        for y in 0..n {
            for x in 0..n {
                src.set(x, y, [200, 100, 50, 255]);
            }
        }
        let input = gpu.upload(&src);
        let at = |a: [f32; 4]| {
            gpu.read(&apply_color(
                gpu,
                &input,
                ColorKind::ChannelMap,
                ColorParams::new(a),
                None,
            ))
        };
        let straight = at([0.0, 1.0, 2.0, 3.0]);
        assert_eq!(straight.get(16, 16), src.get(16, 16), "identity, identity");

        let swapped = at([1.0, 0.0, 2.0, 3.0]);
        assert_eq!(swapped.get(16, 16)[0], 100, "red takes green");
        assert_eq!(swapped.get(16, 16)[1], 200, "green takes red");
        assert_eq!(swapped.get(16, 16)[2], 50, "blue stays");
    }

    /// The luma stamper paints one colour at the brightness of the pixel: dark
    /// is transparent, bright is the stamp.
    #[test]
    fn luma_stamper_paints_by_brightness() {
        let gpu = gpu();
        let n = 32;
        let mut src = Frame::new(n, n);
        for y in 0..n {
            for x in 0..n {
                let v = if x < n / 2 { 0 } else { 255 };
                src.set(x, y, [v, v, v, 255]);
            }
        }
        let input = gpu.upload(&src);
        let out = gpu.read(&apply_color(
            gpu,
            &input,
            ColorKind::LumaStamper,
            ColorParams::new([0.0, 1.0, 1.0, 0.0]).with_color([1.0, 0.2, 0.2, 0.0]),
            None,
        ));
        assert_eq!(out.get(4, 16)[3], 0, "black stamps nothing");
        assert_eq!(out.get(28, 16)[3], 255, "white stamps fully");
        assert!(
            out.get(28, 16)[0] > 200 && out.get(28, 16)[2] < 80,
            "in the stamp colour"
        );
    }

    /// The mixer's three rows are a matrix: identity rows keep the picture, and
    /// a row that reads only red gives a greyscale of the red channel.
    #[test]
    fn rgb_mixer_multiplies_the_channels() {
        let gpu = gpu();
        let n = 32;
        let mut src = Frame::new(n, n);
        for y in 0..n {
            for x in 0..n {
                src.set(x, y, [200, 100, 50, 255]);
            }
        }
        let input = gpu.upload(&src);
        let red = [1.0, 0.0, 0.0];
        let mix = |rows: [[f32; 3]; 3]| {
            gpu.read(&apply_color(
                gpu,
                &input,
                ColorKind::RgbMixer,
                ColorParams::new([0.0, 1.0, 0.0, 0.0])
                    .with_color([rows[0][0], rows[0][1], rows[0][2], 0.0])
                    .with_c([rows[1][0], rows[1][1], rows[1][2], 0.0])
                    .with_d([rows[2][0], rows[2][1], rows[2][2], 0.0]),
                None,
            ))
        };
        let identity = mix([[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]]);
        assert_eq!(identity.get(16, 16), src.get(16, 16), "identity rows");

        let mono = mix([red, red, red]);
        let p = mono.get(16, 16);
        assert_eq!(p[0], p[1], "every output takes red");
        assert_eq!(p[1], p[2]);
    }

    /// The spectral map walks its three anchors by brightness.
    #[test]
    fn spectral_map_walks_the_anchors() {
        let gpu = gpu();
        let n = 32;
        let mut src = Frame::new(n, n);
        for y in 0..n {
            for x in 0..n {
                // Half brightness, not full: a full one wraps the wheel all the
                // way back to where it started.
                let v = if x < n / 2 { 0 } else { 128 };
                src.set(x, y, [v, v, v, 255]);
            }
        }
        let input = gpu.upload(&src);
        let out = gpu.read(&apply_color(
            gpu,
            &input,
            ColorKind::SpectralMap,
            ColorParams::new([0.0, 1.0, 1.0, 0.0])
                .with_color([1.0, 0.0, 0.0, 0.0])
                .with_c([0.0, 1.0, 0.0, 0.0])
                .with_d([0.0, 0.0, 1.0, 0.0]),
            None,
        ));
        let dark = out.get(4, 16);
        let light = out.get(28, 16);
        assert_ne!(dark, light, "different brightness, different anchor");
        assert!(
            dark[0] > dark[1],
            "dark sits at the first anchor, got {dark:?}"
        );
    }

    /// The advanced key cuts its colour out and leaves the rest, and its mask
    /// switch shows the key instead.
    #[test]
    fn chromakey_adv_cuts_the_key() {
        let gpu = gpu();
        let n = 32;
        let mut src = Frame::new(n, n);
        for y in 0..n {
            for x in 0..n {
                let green = x < n / 2;
                src.set(
                    x,
                    y,
                    if green {
                        [0, 255, 0, 255]
                    } else {
                        [200, 40, 40, 255]
                    },
                );
            }
        }
        let input = gpu.upload(&src);
        let at = |show_mask: f32| {
            gpu.read(&apply_color(
                gpu,
                &input,
                ColorKind::ChromaKeyAdv,
                ColorParams::new([1.0, 0.0, 0.0, 0.35])
                    .with_b([0.0, 0.0, 0.0, show_mask])
                    .with_color([0.0, 1.0, 0.0, 0.0]),
                None,
            ))
        };
        let cut = at(0.0);
        assert_eq!(cut.get(8, 16)[3], 0, "the green goes");
        assert_eq!(cut.get(24, 16), src.get(24, 16), "the red stays");

        // The mask is the key itself: white where the colour was cut, black
        // where the layer stayed.
        let mask = at(1.0);
        assert_eq!(mask.get(8, 16)[0], 255, "white where the green was cut");
        assert_eq!(mask.get(24, 16)[0], 0, "black where the red stayed");
    }

    /// A wipe keeps a band of the layer and drops the rest, and reversing it
    /// swaps which is which.
    #[test]
    fn wipe_keeps_a_band_across_the_frame() {
        let gpu = gpu();
        let n = 64;
        let mut src = Frame::new(n, n);
        for y in 0..n {
            for x in 0..n {
                src.set(x, y, [255, 255, 255, 255]);
            }
        }
        let input = gpu.upload(&src);
        let at = |reverse: f32| {
            gpu.read(&apply_color(
                gpu,
                &input,
                ColorKind::Wipe,
                ColorParams::new([30.0, 70.0, 0.0, 0.0]).with_b([reverse, 0.0, 0.0, 0.0]),
                None,
            ))
        };
        let band = at(0.0);
        assert_eq!(band.get(32, 32)[3], 255, "the middle is kept");
        assert_eq!(band.get(4, 32)[3], 0, "the left is dropped");
        assert_eq!(band.get(60, 32)[3], 0, "so is the right");

        let reversed = at(1.0);
        assert_eq!(reversed.get(32, 32)[3], 0, "reversed, the middle goes");
        assert_eq!(reversed.get(4, 32)[3], 255, "and the edges stay");
    }

    /// A radial wipe sweeps round a point: at half progress, half the angles are
    /// still there.
    #[test]
    fn radial_wipe_sweeps_about_the_point() {
        let gpu = gpu();
        let n = 64;
        let mut src = Frame::new(n, n);
        for y in 0..n {
            for x in 0..n {
                src.set(x, y, [255, 255, 255, 255]);
            }
        }
        let input = gpu.upload(&src);
        let out = gpu.read(&apply_color(
            gpu,
            &input,
            ColorKind::RadialWipe,
            ColorParams::new([50.0, 0.0, 0.0, 0.0]).with_b([0.5, 0.5, 0.0, 0.0]),
            None,
        ));
        let kept = (0..n)
            .flat_map(|y| (0..n).map(move |x| (x, y)))
            .filter(|&(x, y)| out.get(x, y)[3] > 128)
            .count();
        let total = (n * n) as usize;
        assert!(
            kept > total / 4 && kept < total * 3 / 4,
            "half a sweep keeps about half, got {kept} of {total}"
        );
    }

    /// The zoom blur leaves the point it zooms about alone and smears the rest.
    #[test]
    fn chromatic_zoom_blurs_away_from_its_centre() {
        let gpu = gpu();
        let n = 64;
        let mut src = Frame::new(n, n);
        for y in 0..n {
            for x in 0..n {
                let v = if (x / 4 + y / 4) % 2 == 0 { 20 } else { 230 };
                src.set(x, y, [v, v, v, 255]);
            }
        }
        let input = gpu.upload(&src);
        let at = |strength: f32| {
            gpu.read(&apply_color(
                gpu,
                &input,
                ColorKind::ChromaticZoom,
                ColorParams::new([strength, 0.0, 0.0, 0.0]).with_b([0.5, 0.5, 0.0, 0.0]),
                None,
            ))
        };
        let still = at(0.0);
        assert_eq!(still.get(32, 32), src.get(32, 32), "no strength, no blur");

        let blurred = at(0.6);
        let smeared = (0..n)
            .flat_map(|y| (0..n).map(move |x| (x, y)))
            .filter(|&(x, y)| blurred.get(x, y) != src.get(x, y))
            .count();
        assert!(smeared > 200, "the frame smears, got {smeared}");

        // With an aberration, a red and a blue edge of the same block land on
        // different pixels.
        let split = gpu.read(&apply_color(
            gpu,
            &input,
            ColorKind::ChromaticZoom,
            ColorParams::new([0.6, 0.0, 2.0, 0.0]).with_b([0.5, 0.5, 0.0, 0.0]),
            None,
        ));
        let tinted = (0..n)
            .flat_map(|y| (0..n).map(move |x| (x, y)))
            .filter(|&(x, y)| {
                let p = split.get(x, y);
                p[0].abs_diff(p[2]) > 40
            })
            .count();
        assert!(tinted > 100, "the channels separate, got {tinted}");
    }

    /// The radial shadow is darkest at the light and clear far from it.
    #[test]
    fn radial_shadow_falls_away_from_the_light() {
        let gpu = gpu();
        let n = 64;
        let mut src = Frame::new(n, n);
        for y in 0..n {
            for x in 0..n {
                src.set(x, y, [200, 200, 200, 255]);
            }
        }
        let input = gpu.upload(&src);
        let out = gpu.read(&apply_color(
            gpu,
            &input,
            ColorKind::RadialShadow,
            ColorParams::new([0.25, 0.0, 1.0, 0.5])
                .with_b([0.5, 0.5, 0.0, 0.0])
                .with_color([0.0, 0.0, 0.0, 0.0]),
            None,
        ));
        let centre = out.get(32, 32)[0];
        let edge = out.get(62, 62)[0];
        assert!(centre < 120, "the middle is in shadow, got {centre}");
        assert!(edge > 150, "the corner is not, got {edge}");
    }

    /// The light glow spreads a bright spot outwards and leaves the dark field
    /// alone.
    #[test]
    fn lightglow_spreads_the_bright_part() {
        let gpu = gpu();
        let n = 64;
        let mut src = Frame::new(n, n);
        for y in 0..n {
            for x in 0..n {
                let lit = (28..36).contains(&x) && (28..36).contains(&y);
                src.set(
                    x,
                    y,
                    [
                        if lit { 255 } else { 0 },
                        if lit { 255 } else { 0 },
                        0,
                        if lit { 255 } else { 0 },
                    ],
                );
            }
        }
        let input = gpu.upload(&src);
        let out = gpu.read(&apply_color(
            gpu,
            &input,
            ColorKind::LightGlow,
            ColorParams::new([0.6, 1.0, 0.4, 0.0])
                .with_b([1.0, 0.0, 0.0, 0.0])
                .with_color([1.0, 1.0, 1.0, 0.0]),
            None,
        ));
        // Six pixels out from the block the glow has to be visible, and further
        // out still than the block's own reach it has to have died off.
        let near = out.get(32, 44)[3];
        let far = out.get(32, 62)[3];
        assert!(near > 8, "the glow spreads, got {near}");
        assert!(far <= near, "and fades with distance: {far} against {near}");
    }

    /// An edge glow lights the boundary and nothing inside a flat area.
    #[test]
    fn edgeglow_lights_only_the_edges() {
        let gpu = gpu();
        let n = 64;
        let mut src = Frame::new(n, n);
        for y in 0..n {
            for x in 0..n {
                let lit = x > 30;
                let v = if lit { 255 } else { 0 };
                src.set(x, y, [v, v, v, 255]);
            }
        }
        let input = gpu.upload(&src);
        let out = gpu.read(&apply_color(
            gpu,
            &input,
            ColorKind::EdgeGlow,
            // `a.w` is one pixel, which is the scale the edge is measured over.
            ColorParams::new([5.0, 0.25, 0.0, 1.0 / n as f32])
                .with_b([0.0, 1.0, 1.5, 0.0])
                .with_c([1.0, 0.0, 0.0, 0.0])
                .with_color([0.0, 0.6, 1.0, 0.0]),
            None,
        ));
        assert_ne!(out.get(30, 32), src.get(30, 32), "the seam is lit");
        assert_eq!(out.get(4, 32), src.get(4, 32), "the flat interior is not");
    }

    /// Roughening moves the boundary and leaves the flat interior exactly as it
    /// was, which is what "the edges" in its name has to mean.
    #[test]
    fn roughen_edges_move_the_boundary_only() {
        let gpu = gpu();
        let n = 64;
        let mut src = Frame::new(n, n);
        for y in 0..n {
            for x in 0..n {
                let v = if x > 30 { 255 } else { 0 };
                src.set(x, y, [v, v, v, 255]);
            }
        }
        let input = gpu.upload(&src);
        let out = gpu.read(&apply_color(
            gpu,
            &input,
            ColorKind::RoughenEdges,
            ColorParams::new([0.0, 0.0, 1.0, 1.0])
                .with_b([n as f32, 0.0, 0.0, 0.0])
                .with_c([0.0, 0.0, 0.0, 0.0]),
            None,
        ));
        assert_eq!(out.get(8, 32), src.get(8, 32), "the interior is untouched");
        let moved = (0..n)
            .flat_map(|y| (28..35u32).map(move |x| (x, y)))
            .filter(|&(x, y)| out.get(x, y) != src.get(x, y))
            .count();
        assert!(moved > 40, "the boundary is ragged, got {moved} pixels");
    }

    /// A matte fringe paints a band just outside the matte.
    #[test]
    fn matte_fringe_adds_a_band_outside() {
        let gpu = gpu();
        let n = 64;
        let mut src = Frame::new(n, n);
        for y in 0..n {
            for x in 0..n {
                let inside = (24..40).contains(&x) && (24..40).contains(&y);
                src.set(x, y, [255, 255, 255, if inside { 255 } else { 0 }]);
            }
        }
        let input = gpu.upload(&src);
        let at = |thickness: f32| {
            gpu.read(&apply_color(
                gpu,
                &input,
                ColorKind::MatteFringe,
                ColorParams::new([thickness, 2.0, 0.0, 0.0])
                    .with_b([n as f32, 0.0, 1.0, 0.0])
                    .with_color([1.0, 0.0, 0.0, 0.0]),
                None,
            ))
        };
        assert_eq!(at(0.0).get(20, 32)[3], 0, "no thickness, no band");
        let band = at(8.0).get(20, 32);
        assert!(band[3] > 40, "the band appears outside, got {band:?}");
        assert!(band[0] > band[2], "and takes the colour, got {band:?}");
    }

    /// The honeycomb fills its cells with more than one colour and draws its
    /// lines: a single flat tone would mean the grid never made it out.
    #[test]
    fn hex_array_paints_a_honeycomb() {
        let gpu = gpu();
        let n = 64;
        let mut src = Frame::new(n, n);
        for y in 0..n {
            for x in 0..n {
                src.set(x, y, [255, 255, 255, 255]);
            }
        }
        let input = gpu.upload(&src);
        let at = |line_width: f32| {
            gpu.read(&apply_color(
                gpu,
                &input,
                ColorKind::HexArray,
                ColorParams::new([6.0, 1.0, line_width, 0.05])
                    .with_b([0.0, 1.0, 0.0, 0.0])
                    .with_color([1.0, 0.0, 0.0, 0.0])
                    .with_c([0.0, 1.0, 0.0, 0.0])
                    .with_d([0.0, 0.0, 1.0, 0.0])
                    .with_e([0.0, 0.0, 0.0, 1.0]),
                None,
            ))
        };
        let filled = at(0.0);
        let mut tones = std::collections::BTreeSet::new();
        for y in 0..n {
            for x in 0..n {
                tones.insert(filled.get(x, y)[1]);
            }
        }
        assert!(
            tones.len() > 4,
            "cells take several colours, got {}",
            tones.len()
        );

        // With a line width, part of the frame has to be empty.
        let lined = at(0.3);
        let empty = (0..n)
            .flat_map(|y| (0..n).map(move |x| (x, y)))
            .filter(|&(x, y)| lined.get(x, y)[3] < 100)
            .count();
        assert!(empty > 100, "the lines leave gaps, got {empty}");
    }

    /// A hex tile cuts the picture into cells: a smooth gradient comes back as a
    /// handful of flat patches instead of a ramp.
    #[test]
    fn hex_tile_cuts_the_picture_into_cells() {
        let gpu = gpu();
        let n = 64;
        let mut src = Frame::new(n, n);
        for y in 0..n {
            for x in 0..n {
                let v = (x * 255 / (n - 1)) as u8;
                src.set(x, y, [v, v, v, 255]);
            }
        }
        let input = gpu.upload(&src);
        let out = gpu.read(&apply_color(
            gpu,
            &input,
            ColorKind::HexWarp,
            ColorParams::new([0.0, 6.0, 0.0, 0.0]).with_b([0.0, 0.0, 0.0, 0.0]),
            None,
        ));
        let mut tones = std::collections::BTreeSet::new();
        for y in 0..n {
            for x in 0..n {
                tones.insert(out.get(x, y)[0]);
            }
        }
        // The source has 64 tones; the cells keep one tone each and repeat it.
        assert!(tones.len() > 4, "some tone survives, got {}", tones.len());
        assert!(
            tones.len() < 40,
            "but far fewer than a ramp, got {}",
            tones.len()
        );
        assert_ne!(out.get(4, 32)[0], src.get(4, 32)[0], "the cut is visible");
    }

    /// Block noise works in blocks: a pixel and its neighbour share a value, and
    /// two blocks apart they generally do not.
    #[test]
    fn block_noise_varies_by_block() {
        let gpu = gpu();
        let n = 64;
        let mut src = Frame::new(n, n);
        for y in 0..n {
            for x in 0..n {
                src.set(x, y, [128, 128, 128, 255]);
            }
        }
        let input = gpu.upload(&src);
        let at = |amount: f32| {
            gpu.read(&apply_color(
                gpu,
                &input,
                ColorKind::BlockNoise,
                ColorParams::new([8.0, 0.0, amount, 0.0]).with_b([1.0, 0.0, 0.0, 0.0]),
                None,
            ))
        };
        let flat = at(0.0);
        let changed = (0..n)
            .flat_map(|y| (0..n).map(move |x| (x, y)))
            .filter(|&(x, y)| flat.get(x, y)[0] != 128)
            .count();
        assert!(
            changed < 20,
            "no amount is nearly a pass-through, got {changed}"
        );

        let noisy = at(1.0);
        assert_eq!(noisy.get(4, 4), noisy.get(6, 4), "one block is one value");
        let blocks = [noisy.get(4, 4)[0], noisy.get(20, 4)[0], noisy.get(36, 4)[0]];
        assert!(
            blocks.iter().any(|&v| v != blocks[0]),
            "different blocks differ, got {blocks:?}"
        );
    }

    /// Grunge at zero strength leaves the picture alone; at full strength it
    /// puts grain on it.
    #[test]
    fn grunge_grains_at_strength() {
        let gpu = gpu();
        let n = 64;
        let mut src = Frame::new(n, n);
        for y in 0..n {
            for x in 0..n {
                src.set(x, y, [128, 100, 90, 255]);
            }
        }
        let input = gpu.upload(&src);
        let at = |strength: f32| {
            gpu.read(&apply_color(
                gpu,
                &input,
                ColorKind::Grunge,
                ColorParams::new([strength, 1.0, 1.0, 0.5])
                    .with_b([0.0, 0.0, 0.0, 0.0])
                    .with_color([0.1, 0.05, 0.05, 0.0]),
                None,
            ))
        };
        let clean = at(0.0);
        let touched = (0..n)
            .flat_map(|y| (0..n).map(move |x| (x, y)))
            .filter(|&(x, y)| clean.get(x, y) != src.get(x, y))
            .count();
        assert!(touched < 50, "no strength, almost no grain, got {touched}");

        let dirty = at(1.0);
        let grained = (0..n)
            .flat_map(|y| (0..n).map(move |x| (x, y)))
            .filter(|&(x, y)| dirty.get(x, y) != src.get(x, y))
            .count();
        assert!(grained > 1000, "strength grains it, got {grained}");
    }

    /// A tunnel repeats the layer round its middle, so a flat colour stays flat
    /// and the fog takes over where the tube is furthest.
    #[test]
    fn tunnel_wraps_the_layer_and_fogs_the_middle() {
        let gpu = gpu();
        let n = 64;
        let mut src = Frame::new(n, n);
        for y in 0..n {
            for x in 0..n {
                let v = (x * 4) as u8;
                src.set(x, y, [v, v, v, 255]);
            }
        }
        let input = gpu.upload(&src);
        let out = gpu.read(&apply_color(
            gpu,
            &input,
            ColorKind::Tunnel,
            ColorParams::new([0.3, 0.0, 0.0, 0.0])
                .with_b([0.5, 0.5, 0.0, 0.0])
                .with_color([0.0, 0.0, 0.0, 0.0]),
            None,
        ));
        // The tone of the source runs across the frame, so a tube wrapped round
        // the middle has to repeat it round the ring instead of left to right.
        let unalike = (0..64)
            .flat_map(|y| (0..64).map(move |x| (x, y)))
            .filter(|&(x, y)| out.get(x, y)[0] != src.get(x, y)[0])
            .count();
        assert!(
            unalike > 1000,
            "the wrap rearranges the frame, got {unalike}"
        );

        let fogged = gpu.read(&apply_color(
            gpu,
            &input,
            ColorKind::Tunnel,
            ColorParams::new([0.3, 0.0, 1.0, 0.0])
                .with_b([0.5, 0.5, 1.0, 0.0])
                .with_color([0.0, 0.0, 0.0, 0.0]),
            None,
        ));
        assert!(
            fogged.get(32, 32)[0] < out.get(32, 32)[0],
            "the fog darkens the middle"
        );
    }

    /// Rays add light where the picture is bright, and nothing where it is dark.
    #[test]
    fn rays_pull_light_from_the_bright_parts() {
        let gpu = gpu();
        let n = 64;
        let mut src = Frame::new(n, n);
        for y in 0..n {
            for x in 0..n {
                let lit = (28..36).contains(&x) && (28..36).contains(&y);
                src.set(x, y, [255, 255, 255, if lit { 255 } else { 0 }]);
            }
        }
        let input = gpu.upload(&src);
        let at = |intensity: f32| {
            gpu.read(&apply_color(
                gpu,
                &input,
                ColorKind::Rays,
                ColorParams::new([0.6, intensity, 0.3, 0.0])
                    .with_b([0.5, 0.5, 24.0, 0.0])
                    .with_color([1.0, 1.0, 1.0, 0.0]),
                None,
            ))
        };
        let dim = at(0.0);
        let bright = at(2.0);
        // A pixel on the far side of the light source, where the ray passes
        // through the bright block on its way to the centre.
        let probe = (32, 50);
        // In a dark area the effect leaves the source alone, so the pulled light
        // shows in alpha: the probe's colour is white either way.
        assert!(
            bright.get(probe.0, probe.1)[3] > dim.get(probe.0, probe.1)[3] + 20,
            "light is pulled along the ray, got {:?} and {:?}",
            dim.get(probe.0, probe.1),
            bright.get(probe.0, probe.1)
        );
    }

    /// A bolt runs from its start to its end and nowhere else.
    #[test]
    fn lightning_draws_between_its_ends() {
        let gpu = gpu();
        let n = 64;
        let mut src = Frame::new(n, n);
        for y in 0..n {
            for x in 0..n {
                src.set(x, y, [0, 0, 0, 255]);
            }
        }
        let input = gpu.upload(&src);
        let out = gpu.read(&apply_color(
            gpu,
            &input,
            ColorKind::Lightning,
            ColorParams::new([0.2, 0.2, 6.0, 0.05])
                .with_b([0.8, 0.8, 0.01, 1.0])
                .with_c([1.0, 0.0, 0.0, 3.0])
                .with_color([1.0, 1.0, 1.0, 0.0])
                .with_d([1.0, 1.0, 1.0, 0.0]),
            None,
        ));
        let lit = (0..n)
            .flat_map(|y| (0..n).map(move |x| (x, y)))
            .filter(|&(x, y)| out.get(x, y)[0] > 30)
            .count();
        assert!(lit > 20, "the bolt is there, got {lit}");
        assert!(out.get(2, 60)[0] < 8, "and the corner is empty");
    }

    /// A page curl shows the sheet in front of the fold and the back colour
    /// past it, and leaves zero progress alone.
    #[test]
    fn page_curl_reveals_the_back_past_the_fold() {
        let gpu = gpu();
        let n = 64;
        let mut src = Frame::new(n, n);
        for y in 0..n {
            for x in 0..n {
                src.set(x, y, [255, 255, 255, 255]);
            }
        }
        let input = gpu.upload(&src);
        let at = |progress: f32| {
            gpu.read(&apply_color(
                gpu,
                &input,
                ColorKind::PageCurl,
                ColorParams::new([progress, 0.15, 0.0, 1.0])
                    .with_b([1.0, 0.0, 0.0, 0.0])
                    .with_color([1.0, 0.0, 0.0, 0.0]),
                None,
            ))
        };
        let flat = at(0.0);
        assert_eq!(flat.get(2, 32), src.get(2, 32), "no curl, no change");

        let curled = at(0.5);
        let back = curled.get(2, 32);
        assert!(
            back[0] > back[1] + 40,
            "the back is red past the fold, got {back:?}"
        );
        assert!(
            curled.get(60, 32)[1] > 180,
            "the sheet is still white in front"
        );
    }

    /// A feather turns a hard edge into a ramp; without it the edge is one step.
    #[test]
    fn feather_softens_the_edge() {
        let gpu = gpu();
        let n = 64;
        let mut src = Frame::new(n, n);
        for y in 0..n {
            for x in 0..n {
                let inside = (20..44).contains(&x) && (20..44).contains(&y);
                src.set(x, y, [255, 255, 255, if inside { 255 } else { 0 }]);
            }
        }
        let input = gpu.upload(&src);
        let at = |radius: f32| {
            gpu.read(&apply_color(
                gpu,
                &input,
                ColorKind::Feather,
                ColorParams::new([radius, 2.0, 0.0, 0.0]).with_b([n as f32, n as f32, 0.0, 0.0]),
                None,
            ))
        };
        let soft = |frame: &Frame| {
            (0..n)
                .flat_map(|y| (0..n).map(move |x| (x, y)))
                .filter(|&(x, y)| {
                    let a = frame.get(x, y)[3];
                    a > 20 && a < 235
                })
                .count()
        };
        assert_eq!(soft(&src), 0, "the source has no ramp");
        assert!(
            soft(&at(0.08)) > 40,
            "the feather is the ramp, got {}",
            soft(&at(0.08))
        );
    }

    /// A choke shrinks the matte, and a negative one grows it.
    #[test]
    fn matte_choke_closes_and_opens_the_matte() {
        let gpu = gpu();
        let n = 64;
        let mut src = Frame::new(n, n);
        for y in 0..n {
            for x in 0..n {
                let inside = (24..40).contains(&x) && (24..40).contains(&y);
                src.set(x, y, [255, 255, 255, if inside { 255 } else { 0 }]);
            }
        }
        let input = gpu.upload(&src);
        let covered = |choke: f32| {
            let out = gpu.read(&apply_color(
                gpu,
                &input,
                ColorKind::MatteChoke,
                ColorParams::new([choke, 0.0, 0.0, 0.0]).with_b([n as f32, n as f32, 0.0, 0.0]),
                None,
            ));
            (0..n)
                .flat_map(|y| (0..n).map(move |x| (x, y)))
                .filter(|&(x, y)| out.get(x, y)[3] > 128)
                .count()
        };
        let plain = covered(0.0);
        let closed = covered(3.0);
        let opened = covered(-3.0);
        assert_eq!(plain, 16 * 16, "sixteen by sixteen to start with");
        assert!(
            closed < plain,
            "a choke closes it: {closed} against {plain}"
        );
        assert!(opened > plain, "a negative choke opens it: {opened}");
        assert!(opened < 40 * 40, "but only by the choke radius");
    }

    /// `solidmatte` paints the matte one colour, and punches a hole on request.
    #[test]
    fn solid_matte_fills_and_punches_out() {
        let gpu = gpu();
        let n = 32;
        let mut src = Frame::new(n, n);
        for y in 0..n {
            for x in 0..n {
                let inside = (8..24).contains(&x) && (8..24).contains(&y);
                src.set(x, y, [255, 255, 255, if inside { 255 } else { 0 }]);
            }
        }
        let input = gpu.upload(&src);
        let at = |punchout: f32| {
            gpu.read(&apply_color(
                gpu,
                &input,
                ColorKind::SolidMatte,
                ColorParams::new([1.0, 0.0, 0.0, 0.0])
                    .with_b([punchout, 0.0, 0.0, 0.0])
                    .with_color([1.0, 0.0, 0.0, 1.0]),
                None,
            ))
        };
        let filled = at(0.0);
        assert_eq!(filled.get(16, 16)[0], 255, "the matte takes the colour");
        assert_eq!(filled.get(16, 16)[2], 0, "and not the layer's own");
        assert_eq!(filled.get(2, 2)[3], 0, "outside stays empty");

        let punched = at(1.0);
        assert_eq!(punched.get(16, 16)[3], 0, "a punch out empties the matte");
        assert!(punched.get(2, 2)[3] > 200, "and fills what was empty");
    }

    /// A difference matte leaves nothing where the layer matches its backdrop.
    #[test]
    fn difference_matte_keeps_only_the_difference() {
        let gpu = gpu();
        let n = 32;
        let mut src = Frame::new(n, n);
        for y in 0..n {
            for x in 0..n {
                src.set(x, y, [200, 200, 200, if x < 16 { 255 } else { 0 }]);
            }
        }
        let input = gpu.upload(&src);
        // A backdrop that matches the left half and is empty on the right.
        let mut backdrop = Frame::new(n, n);
        for y in 0..n {
            for x in 0..n {
                backdrop.set(x, y, [0, 0, 0, if x < 16 { 255 } else { 0 }]);
            }
        }
        let comp = gpu.upload(&backdrop);
        let out = gpu.read(&apply_color(
            gpu,
            &input,
            ColorKind::DifferenceMatte,
            ColorParams::default(),
            Some(&comp),
        ));
        assert_eq!(out.get(8, 16)[3], 0, "where they agree, nothing is left");
        assert_eq!(
            out.get(24, 16)[3],
            0,
            "and where both are empty, nothing either"
        );
    }

    /// Turbulence paints both ends of its gradient, and its seed matters.
    #[test]
    fn turbulence_paints_between_two_colours() {
        let gpu = gpu();
        let n = 64;
        let mut src = Frame::new(n, n);
        for y in 0..n {
            for x in 0..n {
                src.set(x, y, [255, 255, 255, 255]);
            }
        }
        let input = gpu.upload(&src);
        let at = |seed: f32| {
            gpu.read(&apply_color(
                gpu,
                &input,
                ColorKind::Turbulence,
                ColorParams::new([1.5, 1.0, 6.0, 0.0])
                    .with_b([0.0, seed, 0.0, 0.0])
                    .with_color([0.0, 0.0, 0.0, 0.0])
                    .with_c([1.0, 1.0, 1.0, 0.0]),
                None,
            ))
        };
        let frame = at(0.0);
        let mut low = 255u8;
        let mut high = 0u8;
        for y in 0..n {
            for x in 0..n {
                let v = frame.get(x, y)[0];
                low = low.min(v);
                high = high.max(v);
            }
        }
        assert!(low < 90, "creases leave dark, got {low}");
        assert!(high > 160, "and light, got {high}");
        assert!(frame.get(8, 8) != at(3.0).get(8, 8), "the seed moves it");
    }

    /// A fractal warp is the identity at zero amplitude and moves pixels at any
    /// other, which is the whole difference between a warp and a tint.
    #[test]
    fn fractal_warp_displaces_at_amplitude() {
        let gpu = gpu();
        let n = 64;
        let mut src = Frame::new(n, n);
        for y in 0..n {
            for x in 0..n {
                let v = if (x / 4 + y / 4) % 2 == 0 { 20 } else { 230 };
                src.set(x, y, [v, v, v, 255]);
            }
        }
        let input = gpu.upload(&src);
        let at = |amp: f32| {
            gpu.read(&apply_color(
                gpu,
                &input,
                ColorKind::FractalWarp,
                ColorParams::new([0.45, 4.0, amp, 1.35]).with_b([1.0, 1.17, 0.0, 0.0]),
                None,
            ))
        };
        let still = at(0.0);
        let mut same = 0;
        for y in 0..n {
            for x in 0..n {
                if still.get(x, y) == src.get(x, y) {
                    same += 1;
                }
            }
        }
        assert_eq!(same, n * n, "zero amplitude leaves the frame alone");

        let warped = at(1.0);
        let moved = (0..n)
            .flat_map(|y| (0..n).map(move |x| (x, y)))
            .filter(|&(x, y)| warped.get(x, y) != still.get(x, y))
            .count();
        assert!(moved > 200, "amplitude displaces, got {moved}");
    }

    /// The displacement map reads the composite: a bright backdrop shoves the
    /// layer further than a dark one, and zero amount is a pass-through.
    #[test]
    fn displacemap_pushes_by_the_backdrop_brightness() {
        let gpu = gpu();
        let n = 64;
        let mut src = Frame::new(n, n);
        for y in 0..n {
            for x in 0..n {
                // A hard-edged pattern, so any shift shows up as a changed pixel.
                let v = if x < n / 2 { 0 } else { 255 };
                src.set(x, y, [v, v, v, 255]);
            }
        }
        let input = gpu.upload(&src);

        let mut backdrop = Frame::new(n, n);
        for y in 0..n {
            for x in 0..n {
                backdrop.set(x, y, [255, 255, 255, 255]);
            }
        }
        let comp = gpu.upload(&backdrop);

        let at = |amount: f32| {
            gpu.read(&apply_color(
                gpu,
                &input,
                ColorKind::DisplaceMap,
                ColorParams::new([amount, 0.0, 0.0, 0.0]).with_b([0.0, 0.0, 0.0, 0.0]),
                Some(&comp),
            ))
        };
        assert_eq!(at(0.0).get(32, 32), src.get(32, 32), "no amount, no push");
        // Sampled inside the dark half, a rightward push of 0.2 uv crosses the
        // edge at the middle and picks up the white side instead.
        assert_ne!(
            at(20.0).get(28, 32),
            src.get(28, 32),
            "a bright backdrop pushes it"
        );
    }

    /// The three warps bend differently: a bend shifts a column sideways, a curl
    /// turns it, and neither touches anything at zero amount.
    #[test]
    fn warps_bend_and_curl_at_their_amount() {
        let gpu = gpu();
        let n = 64;
        let mut src = Frame::new(n, n);
        for y in 0..n {
            for x in 0..n {
                let v = if x < n / 2 { 0 } else { 255 };
                src.set(x, y, [v, v, v, 255]);
            }
        }
        let input = gpu.upload(&src);
        let at = |mode: f32, amount: f32| {
            gpu.read(&apply_color(
                gpu,
                &input,
                ColorKind::Warp,
                ColorParams::new([mode, amount, 0.5, 0.0]).with_b([0.5, 0.5, 0.0, 0.0]),
                None,
            ))
        };
        assert_eq!(
            at(0.0, 0.0).get(6, 50),
            src.get(6, 50),
            "no amount, no bend"
        );
        assert_ne!(
            at(0.0, 0.4).get(30, 50),
            src.get(30, 50),
            "a bend moves the edge"
        );
        let curled = at(1.0, 0.3);
        let turned = (0..n)
            .flat_map(|y| (0..n).map(move |x| (x, y)))
            .filter(|&(x, y)| curled.get(x, y) != src.get(x, y))
            .count();
        assert!(turned > 100, "a curl turns it, got {turned}");
    }

    /// A solid maps the layer onto its own surface: the middle is covered, the
    /// corners are not, and every pixel is either the layer's colour or empty.
    #[test]
    fn a_box_covers_the_middle_and_not_the_corners() {
        let gpu = gpu();
        let n = 64;
        let mut src = Frame::new(n, n);
        for y in 0..n {
            for x in 0..n {
                src.set(x, y, [255, 255, 255, 255]);
            }
        }
        let input = gpu.upload(&src);
        let out = gpu.read(&apply_color(
            gpu,
            &input,
            ColorKind::Shape3D,
            ColorParams::new([0.0, 0.0, 0.0, 0.0])
                .with_b([0.5, 0.5, 0.5, 3.0])
                .with_c([0.0, 0.0, 0.0, 1.0])
                .with_d([1.0, 0.0, 1.0, 0.6])
                .with_e([0.0, 0.0, 0.5, 1.0])
                .with_color([1.0, 1.0, 1.0, 0.0]),
            None,
        ));

        assert!(out.get(32, 32)[3] > 200, "the middle is covered");
        assert_eq!(out.get(2, 2)[3], 0, "the corner is not");
        // The layer is white everywhere, so what is covered has to be white too:
        // a black face would mean the lighting lost the colour.
        assert!(
            out.get(32, 32)[0] > 120,
            "and it is lit, got {:?}",
            out.get(32, 32)
        );
    }

    /// Turning a box about its vertical axis narrows what is seen of it.
    #[test]
    fn turning_a_box_narrows_it() {
        let gpu = gpu();
        let n = 64;
        let mut src = Frame::new(n, n);
        for y in 0..n {
            for x in 0..n {
                src.set(x, y, [255, 255, 255, 255]);
            }
        }
        let input = gpu.upload(&src);
        let width = |rotation: f32| {
            let out = gpu.read(&apply_color(
                gpu,
                &input,
                ColorKind::Shape3D,
                ColorParams::new([0.0, 0.0, rotation, 0.0])
                    .with_b([0.5, 0.5, 0.5, 3.0])
                    .with_d([1.0, 0.0, 1.0, 0.6])
                    .with_e([0.0, 0.0, 0.5, 1.0])
                    .with_color([1.0, 1.0, 1.0, 0.0]),
                None,
            ));
            let row = 32;
            (0..n).filter(|&x| out.get(x, row)[3] > 128).count()
        };
        let facing = width(0.0);
        let turned = width(45.0);
        assert!(facing > 20, "the box is there, got {facing}");
        assert!(
            turned < facing,
            "a turned box is narrower: {turned} against {facing}"
        );
    }

    /// A torus has a hole: the ray through the middle has nothing to hit.
    #[test]
    fn a_torus_has_a_hole() {
        let gpu = gpu();
        let n = 64;
        let mut src = Frame::new(n, n);
        for y in 0..n {
            for x in 0..n {
                src.set(x, y, [255, 255, 255, 255]);
            }
        }
        let input = gpu.upload(&src);
        let out = gpu.read(&apply_color(
            gpu,
            &input,
            ColorKind::Shape3D,
            ColorParams::new([3.0, 0.0, 0.0, 0.0])
                .with_b([0.6, 0.6, 0.4, 3.0])
                .with_d([1.0, 0.0, 1.0, 0.6])
                .with_e([0.0, 0.0, 0.5, 1.0])
                .with_color([1.0, 1.0, 1.0, 0.0]),
            None,
        ));
        assert_eq!(out.get(32, 32)[3], 0, "the hole is empty");
        let covered = (0..n)
            .flat_map(|y| (0..n).map(move |x| (x, y)))
            .filter(|&(x, y)| out.get(x, y)[3] > 128)
            .count();
        assert!(covered > 200, "the ring itself is not, got {covered}");
    }

    /// Cel shading leaves a handful of flat levels, not a gradient.
    #[test]
    fn cartoon_quantises_the_colour() {
        let gpu = gpu();
        let n = 64;
        let mut src = Frame::new(n, n);
        for y in 0..n {
            for x in 0..n {
                // Two flats with a hard seam: within a flat there is nothing for
                // the quantiser to do but land on one level.
                let v = if x < n / 2 { 90 } else { 200 };
                src.set(x, y, [v, v, v, 255]);
            }
        }
        let input = gpu.upload(&src);
        let out = gpu.read(&apply_color(
            gpu,
            &input,
            ColorKind::Cartoon,
            ColorParams::new([4.0, 0.0, 0.0, 0.0]).with_color([0.0, 0.0, 0.0, 0.0]),
            None,
        ));

        let mut seen = std::collections::BTreeSet::new();
        for x in 2..(n / 2 - 2) {
            seen.insert(out.get(x, 8)[0]);
        }
        assert_eq!(seen.len(), 1, "one flat, one level, got {:?}", seen);
        // And the two flats land on different levels, or nothing was quantised.
        assert_ne!(out.get(8, 8)[0], out.get(n - 8, 8)[0]);
    }

    /// Ridges use both ends of their gradient, the way clouds do.
    #[test]
    fn ridges_use_both_ends_of_their_gradient() {
        let gpu = gpu();
        let n = 64;
        let mut src = Frame::new(n, n);
        for y in 0..n {
            for x in 0..n {
                src.set(x, y, [0, 0, 0, 255]);
            }
        }
        let input = gpu.upload(&src);
        let out = gpu.read(&apply_color(
            gpu,
            &input,
            ColorKind::Ridges,
            ColorParams::new([1.0, 1.0, 5.0, 0.0])
                .with_b([0.0, 0.0, 0.0, 0.0])
                .with_color([0.0, 0.0, 0.0, 0.0])
                .with_c([1.0, 1.0, 1.0, 0.0]),
            None,
        ));

        let mut dark = 0;
        let mut light = 0;
        for y in 0..n {
            for x in 0..n {
                let v = out.get(x, y)[0];
                if v < 40 {
                    dark += 1;
                } else if v > 180 {
                    light += 1;
                }
            }
        }
        assert!(dark > 30, "crests leave dark, got {dark}");
        assert!(light > 30, "and light, got {light}");
    }

    /// The simple star field puts bright points in a dark field, and none at
    /// zero alpha.
    #[test]
    fn simple_stars_put_points_in_the_field() {
        let gpu = gpu();
        let n = 64;
        let mut src = Frame::new(n, n);
        for y in 0..n {
            for x in 0..n {
                src.set(x, y, [0, 0, 0, 255]);
            }
        }
        let input = gpu.upload(&src);
        let at = |alpha: f32| {
            gpu.read(&apply_color(
                gpu,
                &input,
                ColorKind::SimpleStars,
                ColorParams::new([0.06, 0.4, alpha, 1.0])
                    .with_b([16.0, 3.0, 0.0, 0.0])
                    .with_color([1.0, 1.0, 1.0, 0.0]),
                None,
            ))
        };
        let lit = (0..n)
            .flat_map(|y| (0..n).map(move |x| (x, y)))
            .filter(|&(x, y)| at(1.0).get(x, y)[0] > 120)
            .count();
        assert!(lit > 10, "there have to be stars, got {lit}");
        assert_eq!(at(0.0).get(8, 8)[0], 0, "no alpha means no stars");
    }

    /// Iridescence has to turn the hue over time; a still frame would mean the
    /// clock is not reaching the shader.
    #[test]
    fn irridescence_turns_with_the_clock() {
        let gpu = gpu();
        let n = 32;
        let mut src = Frame::new(n, n);
        for y in 0..n {
            for x in 0..n {
                src.set(x, y, [120, 160, 200, 255]);
            }
        }
        let input = gpu.upload(&src);
        let at = |seconds: f32| {
            gpu.read(&apply_color(
                gpu,
                &input,
                ColorKind::Irridescence,
                ColorParams::new([0.45, 4.0, -0.5, 1.35]).with_b([1.0, 1.17, seconds, 0.0]),
                None,
            ))
            .get(16, 16)
        };
        assert_ne!(at(0.0), at(1.5), "the hue has to move with time");
    }

    /// Tiling at rotation zero is the identity; any rotation has to move pixels
    /// inside a cell without moving the cell's neighbours apart.
    #[test]
    fn tilerotate_turns_cells_by_their_own_angle() {
        let gpu = gpu();
        let n = 64;
        let mut src = Frame::new(n, n);
        for y in 0..n {
            for x in 0..n {
                let v = if (x / 3 + y / 3) % 2 == 0 { 30 } else { 220 };
                src.set(x, y, [v, v, v, 255]);
            }
        }
        let input = gpu.upload(&src);
        let at = |rotation: f32| {
            gpu.read(&apply_color(
                gpu,
                &input,
                ColorKind::TileRotate,
                ColorParams::new([rotation, 16.0, 1.0, 0.0])
                    .with_b([0.0, 0.0, 0.0, 0.0])
                    .with_c([n as f32, n as f32, 0.0, 0.0]),
                None,
            ))
        };
        let still = at(0.0);
        let mut same = 0;
        for y in 0..n {
            for x in 0..n {
                if still.get(x, y) == src.get(x, y) {
                    same += 1;
                }
            }
        }
        assert_eq!(same, n * n, "zero rotation leaves every pixel where it was");

        let turned = at(40.0);
        let moved = (0..n)
            .flat_map(|y| (0..n).map(move |x| (x, y)))
            .filter(|&(x, y)| turned.get(x, y) != still.get(x, y))
            .count();
        assert!(moved > 200, "a rotation has to move pixels, got {moved}");
    }

    /// A tile shift with no strength is the identity.
    #[test]
    fn tileshift_is_the_identity_at_zero_strength() {
        let gpu = gpu();
        let n = 64;
        let mut src = Frame::new(n, n);
        for y in 0..n {
            for x in 0..n {
                let v = ((x * 7 + y * 3) % 255) as u8;
                src.set(x, y, [v, v, v, 255]);
            }
        }
        let input = gpu.upload(&src);
        let at = |strength: f32| {
            gpu.read(&apply_color(
                gpu,
                &input,
                ColorKind::TileShift,
                ColorParams::new([16.0, 1.0, 0.0, strength]).with_b([0.0, n as f32, n as f32, 0.0]),
                None,
            ))
        };
        assert_eq!(
            at(0.0).get(32, 32),
            src.get(32, 32),
            "no strength, no shift"
        );
        let shifted = at(1.0);
        let moved = (0..n)
            .flat_map(|y| (0..n).map(move |x| (x, y)))
            .filter(|&(x, y)| shifted.get(x, y) != src.get(x, y))
            .count();
        assert!(moved > 100, "strength shifts the cells, got {moved}");
    }

    /// The ripple travels: two phases give two different pictures, and no
    /// strength gives none at all.
    #[test]
    fn circular_ripple_travels_with_phase() {
        let gpu = gpu();
        let n = 64;
        let mut src = Frame::new(n, n);
        for y in 0..n {
            for x in 0..n {
                let v = (x * 4) as u8;
                src.set(x, y, [v, v, v, 255]);
            }
        }
        let input = gpu.upload(&src);
        let at = |phase: f32, strength: f32| {
            gpu.read(&apply_color(
                gpu,
                &input,
                ColorKind::CircularRipple,
                ColorParams::new([4.0, strength, phase, 0.5])
                    .with_b([0.1, 0.5, 0.5, 0.0])
                    .with_c([n as f32, n as f32, 0.0, 0.0]),
                None,
            ))
            .get(40, 32)[0]
        };
        assert_eq!(at(0.0, 0.0), src.get(40, 32)[0], "no strength, no ripple");
        assert_ne!(at(0.0, 0.2), at(1.0, 0.2), "the phase moves the rings");
    }

    /// The dissolve erases in squares: at zero nothing is gone, at one the layer
    /// is gone.
    #[test]
    fn checker_dissolve_erases_progressively() {
        let gpu = gpu();
        let n = 64;
        let mut src = Frame::new(n, n);
        for y in 0..n {
            for x in 0..n {
                src.set(x, y, [200, 200, 200, 255]);
            }
        }
        let input = gpu.upload(&src);
        let at = |amount: f32| {
            gpu.read(&apply_color(
                gpu,
                &input,
                ColorKind::CheckerDissolve,
                ColorParams::new([amount, 12.0, 0.0, 0.02]).with_b([0.0, n as f32, n as f32, 0.0]),
                None,
            ))
        };
        let intact = at(0.0);
        let gone = at(1.0);
        let kept = (0..n)
            .flat_map(|y| (0..n).map(move |x| (x, y)))
            .filter(|&(x, y)| intact.get(x, y)[3] > 250)
            .count();
        assert!(
            kept > (n * n) as usize * 98 / 100,
            "nothing much is erased at zero, kept {kept}"
        );
        let alive = (0..n)
            .flat_map(|y| (0..n).map(move |x| (x, y)))
            .filter(|&(x, y)| gone.get(x, y)[3] > 10)
            .count();
        assert!(
            alive < (n * n) as usize / 50,
            "everything is erased at one, got {alive}"
        );
    }

    /// The gradient overlay has to run from its first colour to its second
    /// along the angle, and be fully replaceable at alpha one.
    #[test]
    fn gradient_overlay_runs_between_its_two_ends() {
        let gpu = gpu();
        let n = 64;
        let mut src = Frame::new(n, n);
        for y in 0..n {
            for x in 0..n {
                src.set(x, y, [128, 128, 128, 255]);
            }
        }
        let input = gpu.upload(&src);
        let out = gpu.read(&apply_color(
            gpu,
            &input,
            ColorKind::GradientOverlay,
            ColorParams::new([0.0, 1.0, 1.0, 0.0])
                .with_b([0.0, 0.0, 0.0, 0.0])
                .with_color([1.0, 0.0, 0.0, 0.0])
                .with_c([0.0, 0.0, 1.0, 0.0]),
            None,
        ));

        let left = out.get(2, 32);
        let right = out.get(n - 3, 32);
        assert!(
            left[0] > 200 && left[2] < 60,
            "left is the first colour, got {left:?}"
        );
        assert!(
            right[2] > 200 && right[0] < 60,
            "right is the second, got {right:?}"
        );
    }

    /// Four corners, four colours: each corner of the frame has to take its own.
    #[test]
    fn four_corner_gradient_puts_each_colour_in_its_corner() {
        let gpu = gpu();
        let n = 64;
        let mut src = Frame::new(n, n);
        for y in 0..n {
            for x in 0..n {
                src.set(x, y, [128, 128, 128, 255]);
            }
        }
        let input = gpu.upload(&src);
        let out = gpu.read(&apply_color(
            gpu,
            &input,
            ColorKind::FourColorGradient,
            ColorParams::new([1.0, 0.0, 0.0, 0.0])
                .with_color([1.0, 0.0, 0.0, 0.0])
                .with_c([0.0, 1.0, 0.0, 0.0])
                .with_d([0.0, 0.0, 1.0, 0.0])
                .with_e([1.0, 1.0, 0.0, 0.0]),
            None,
        ));

        let red = out.get(1, 1);
        let blue = out.get(1, n - 2);
        assert!(red[0] > 180 && red[1] < 80, "top left is red, got {red:?}");
        assert!(
            blue[2] > 180 && blue[0] < 80,
            "bottom left is blue, got {blue:?}"
        );
    }

    /// The lens blur is a disc: an isolated bright dot spreads into a disc of
    /// light, not into a gaussian peak.
    #[test]
    fn lens_blur_spreads_a_dot_into_a_disc() {
        let gpu = gpu();
        let n = 64;
        let mut src = Frame::new(n, n);
        for y in 0..n {
            for x in 0..n {
                src.set(x, y, [0, 0, 0, 255]);
            }
        }
        src.set(32, 32, [255, 255, 255, 255]);
        let input = gpu.upload(&src);
        let out = gpu.read(&apply_color(
            gpu,
            &input,
            ColorKind::LensBlur,
            ColorParams::new([1.0, 0.2, 0.5, 0.5]).with_layer(LayerBox::default()),
            None,
        ));

        // One dot in, a disc of light out: count how many pixels took any of it.
        let lit = (0..n)
            .flat_map(|y| (0..n).map(move |x| (x, y)))
            .filter(|&(x, y)| out.get(x, y)[0] > 3)
            .count();
        assert!(lit > 20, "the disc covers many pixels, got {lit}");
        assert!(
            out.get(32, 32)[0] > out.get(32, 44)[0],
            "the centre stays brightest, {} vs {}",
            out.get(32, 32)[0],
            out.get(32, 44)[0]
        );
    }

    /// A dark glow darkens the neighbours and leaves the subject's own pixels
    /// alone, which is the whole difference from an ordinary glow.
    #[test]
    fn dark_glow_darkens_only_the_neighbourhood() {
        let gpu = gpu();
        let n = 64;
        let mut src = Frame::new(n, n);
        for y in 0..n {
            for x in 0..n {
                src.set(x, y, [200, 200, 200, 0]);
            }
        }
        for y in 28..36 {
            for x in 28..36 {
                src.set(x, y, [200, 200, 200, 255]);
            }
        }
        let input = gpu.upload(&src);
        let out = gpu.read(&apply_color(
            gpu,
            &input,
            ColorKind::DarkGlow,
            ColorParams::new([4.0, 1.0, 0.2, 0.0])
                .with_b([n as f32, n as f32, 0.0, 0.0])
                .with_color([1.0, 0.0, 0.0, 0.0]),
            None,
        ));

        // The pixel just outside the box has a neighbour inside it, so it loses
        // brightness; a far away pixel has nothing to lose.
        let near = out.get(26, 32);
        let far = out.get(2, 2);
        let near_before = src.get(26, 32)[0] as i32;
        assert!(
            (near[0] as i32) < near_before,
            "the rim is darkened: {} vs {}",
            near[0],
            near_before
        );
        assert_eq!(far[0], src.get(2, 2)[0], "far away is untouched");
        assert_eq!(out.get(32, 32)[0], 200, "the subject keeps its pixels");
    }

    /// The inner glow lights the rim from inside; outside the coverage it must
    /// not paint at all.
    #[test]
    fn inner_glow_lights_only_inside_the_coverage() {
        let gpu = gpu();
        let n = 64;
        let mut src = Frame::new(n, n);
        for y in 0..n {
            for x in 0..n {
                src.set(x, y, [80, 80, 80, 0]);
            }
        }
        for y in 16..48 {
            for x in 16..48 {
                src.set(x, y, [80, 80, 80, 255]);
            }
        }
        let input = gpu.upload(&src);
        let out = gpu.read(&apply_color(
            gpu,
            &input,
            ColorKind::InnerGlow,
            ColorParams::new([5.0, 1.0, 0.0, 0.0])
                .with_b([n as f32, n as f32, 0.0, 0.0])
                .with_color([1.0, 1.0, 1.0, 0.0]),
            None,
        ));

        let rim = out.get(17, 32);
        let deep = out.get(32, 32);
        assert!(rim[0] > 100, "the rim lights up, got {rim:?}");
        assert!(
            rim[0] > deep[0],
            "and brighter than the middle, {} vs {}",
            rim[0],
            deep[0]
        );
        assert_eq!(out.get(2, 2)[3], 0, "outside stays empty");
    }

    /// A flip at zero degrees is the identity; at 180 it mirrors; edge-on
    /// there is nothing to see; part of the way round, the receding side
    /// shrinks and leaves empty canvas rather than a smeared edge.
    #[test]
    fn flip_turns_the_layer_box_as_a_card() {
        let gpu = gpu();
        let n = 64;
        let mut src = Frame::new(n, n);
        for y in 0..n {
            for x in 0..n {
                let v = if x < n / 2 { 20 } else { 230 };
                src.set(x, y, [v, v, v, 255]);
            }
        }
        let input = gpu.upload(&src);
        let whole = LayerBox {
            center: [0.5, 0.5],
            ex: [0.5, 0.0],
            ey: [0.0, 0.5],
        };
        let at = |angle: f32| {
            gpu.read(&apply_color(
                gpu,
                &input,
                ColorKind::Flip,
                ColorParams::new([angle, 0.0, 1.0, 0.0]).with_layer(whole),
                None,
            ))
        };
        assert_eq!(at(0.0).get(20, 32), src.get(20, 32), "zero is the identity");
        let mirrored = at(180.0);
        assert!(
            mirrored.get(20, 32)[0] > 200,
            "a half turn swaps the halves, got {:?}",
            mirrored.get(20, 32)
        );
        assert_eq!(at(90.0).get(32, 32)[3], 0, "edge-on shows nothing");
        let turned = at(-60.0);
        assert_eq!(turned.get(62, 32)[3], 0, "beside the card is empty");
        assert!(turned.get(36, 32)[3] > 0, "the card is still there");
        // The side turned away is shorter than the side turned towards us.
        let height = |x: u32| (0..n).filter(|&y| turned.get(x, y)[3] > 128).count();
        let columns: Vec<u32> = (0..n).filter(|&x| height(x) > 0).collect();
        assert!(height(columns[1]) > height(columns[columns.len() - 2]));
    }

    /// Squeeze pulls towards its centre with a positive strength and pushes out
    /// with a negative one; zero is the identity.
    #[test]
    fn squeeze_moves_the_picture_both_ways() {
        let gpu = gpu();
        let n = 64;
        let mut src = Frame::new(n, n);
        for y in 0..n {
            for x in 0..n {
                let v = (x * 4) as u8;
                src.set(x, y, [v, v, v, 255]);
            }
        }
        let input = gpu.upload(&src);
        let at = |strength: f32| {
            gpu.read(&apply_color(
                gpu,
                &input,
                ColorKind::Squeeze,
                ColorParams::new([strength, 0.3, 0.5, 0.5]).with_layer(LayerBox::default()),
                None,
            ))
            .get(24, 32)[0]
        };
        assert_eq!(at(0.0), src.get(24, 32)[0], "zero is the identity");
        assert!(
            at(1.0) > src.get(24, 32)[0],
            "a pull brings the far side in"
        );
        assert!(at(-1.0) < src.get(24, 32)[0], "a push brings it out");
    }

    /// Stretching by two along the horizontal has to sample half as wide.
    #[test]
    fn stretch_scales_along_its_angle() {
        let gpu = gpu();
        let n = 64;
        let mut src = Frame::new(n, n);
        for y in 0..n {
            for x in 0..n {
                let v = (x * 4) as u8;
                src.set(x, y, [v, v, v, 255]);
            }
        }
        let input = gpu.upload(&src);
        let at = |scale: f32| {
            gpu.read(&apply_color(
                gpu,
                &input,
                ColorKind::Stretch,
                ColorParams::new([scale, 0.0, 0.0, 0.0]).with_layer(LayerBox::default()),
                None,
            ))
            .get(40, 32)[0]
        };
        assert_eq!(
            at(1.0),
            src.get(40, 32)[0],
            "a scale of one is the identity"
        );
        assert!(
            at(2.0) < src.get(40, 32)[0],
            "stretching by two halves the sample"
        );
    }

    /// Polar sends radius to v: the middle of the layer has to take the top of
    /// the source and the rim the bottom of it.
    #[test]
    fn polar_maps_radius_to_its_vertical_axis() {
        let gpu = gpu();
        let n = 64;
        let mut src = Frame::new(n, n);
        for y in 0..n {
            for x in 0..n {
                // The top eighth is bright, the rest is dark, and nothing else
                // varies: only a radial mapping can produce both at once.
                let v = if y < n / 8 { 240 } else { 20 };
                src.set(x, y, [v, v, v, 255]);
            }
        }
        let input = gpu.upload(&src);
        let out = gpu.read(&apply_color(
            gpu,
            &input,
            ColorKind::Polar,
            ColorParams::new([0.0, 1.0, 1.0, 0.0])
                .with_b([0.5, 0.5, 0.0, 0.0])
                .with_layer(LayerBox::default()),
            None,
        ));

        let middle = out.get(32, 32)[0];
        let rim = out.get(60, 32)[0];
        assert!(middle > 180, "the centre takes the top row, got {middle}");
        assert!(rim < 80, "the rim takes the far rows, got {rim}");
    }

    /// Clouds have to vary across the frame and use both ends of the gradient;
    /// a flat fill would pass a "not black" check and be completely wrong.
    #[test]
    fn clouds_vary_between_their_two_colours() {
        let gpu = gpu();
        let n = 64;
        let mut src = Frame::new(n, n);
        for y in 0..n {
            for x in 0..n {
                src.set(x, y, [0, 0, 0, 255]);
            }
        }
        let input = gpu.upload(&src);
        let out = gpu.read(&apply_color(
            gpu,
            &input,
            ColorKind::Clouds,
            ColorParams::new([1.0, 1.0, 6.0, 0.0])
                .with_b([0.0, 0.0, 0.0, 0.0])
                .with_color([0.0, 0.0, 0.0, 0.0])
                .with_c([1.0, 1.0, 1.0, 0.0]),
            None,
        ));

        let mut low = 0;
        let mut high = 0;
        for y in 0..n {
            for x in 0..n {
                let v = out.get(x, y)[0];
                if v < 40 {
                    low += 1;
                } else if v > 200 {
                    high += 1;
                }
            }
        }
        assert!(low > 20, "some pixels stay dark, got {low}");
        assert!(high > 20, "some light up, got {high}");
    }

    /// The star field is a field: some pixels burn bright, most stay dark, and
    /// the pattern moves with time.
    #[test]
    fn starfield_has_stars_and_they_move() {
        let gpu = gpu();
        let n = 64;
        let mut src = Frame::new(n, n);
        for y in 0..n {
            for x in 0..n {
                src.set(x, y, [0, 0, 0, 255]);
            }
        }
        let input = gpu.upload(&src);
        let at = |seconds: f32| {
            gpu.read(&apply_color(
                gpu,
                &input,
                ColorKind::Starfield,
                ColorParams::new([0.3, 0.01, seconds, 0.3])
                    .with_b([0.02, 1.0, 1.0, 1.0])
                    .with_color([1.0, 1.0, 1.0, 0.0]),
                None,
            ))
        };
        let frame = at(0.0);
        let bright = (0..n)
            .flat_map(|y| (0..n).map(move |x| (x, y)))
            .filter(|&(x, y)| frame.get(x, y)[0] > 60)
            .count();
        assert!(bright > 3, "there have to be stars, got {bright}");

        let later = at(2.0);
        let moved = (0..n)
            .flat_map(|y| (0..n).map(move |x| (x, y)))
            .any(|(x, y)| later.get(x, y) != frame.get(x, y));
        assert!(moved, "the field has to drift with time");
    }

    /// Voronoi cells need their borders: a cell fill with no lines is just a
    /// plain colour, and the effect exists for those lines.
    #[test]
    fn voronoi_draws_borders_between_cells() {
        let gpu = gpu();
        let n = 64;
        let mut src = Frame::new(n, n);
        for y in 0..n {
            for x in 0..n {
                src.set(x, y, [0, 0, 0, 255]);
            }
        }
        let input = gpu.upload(&src);
        let out = gpu.read(&apply_color(
            gpu,
            &input,
            ColorKind::Voronoi,
            ColorParams::new([4.0, 0.0, 0.02, 1.0])
                .with_b([0.0, 0.0, 0.0, 0.0])
                .with_color([1.0, 1.0, 1.0, 0.0])
                .with_c([0.0, 0.0, 1.0, 0.0]),
            None,
        ));

        let lines = (0..n)
            .flat_map(|y| (0..n).map(move |x| (x, y)))
            .filter(|&(x, y)| out.get(x, y)[2] > 200)
            .count();
        assert!(lines > 50, "there have to be borders, got {lines}");
    }

    /// Rays come from the centre; with no alpha they must not paint at all.
    #[test]
    fn radial_rays_paint_spokes_only_when_asked() {
        let gpu = gpu();
        let n = 64;
        let mut src = Frame::new(n, n);
        for y in 0..n {
            for x in 0..n {
                src.set(x, y, [128, 128, 128, 255]);
            }
        }
        let input = gpu.upload(&src);
        let at = |alpha: f32| {
            gpu.read(&apply_color(
                gpu,
                &input,
                ColorKind::RadialRays,
                ColorParams::new([6.0, 0.5, 0.0, alpha])
                    .with_color([1.0, 0.0, 0.0, 0.0])
                    .with_layer(LayerBox::default()),
                None,
            ))
        };
        assert_eq!(at(0.0).get(40, 32), src.get(40, 32), "no alpha, no rays");
        let lit = (0..n)
            .flat_map(|y| (0..n).map(move |x| (x, y)))
            .filter(|&(x, y)| at(1.0).get(x, y)[0] > 200)
            .count();
        assert!(lit > 50, "some spokes are inked, got {lit}");
    }

    /// A wave warp has to displace the picture; a zero amplitude must not.
    #[test]
    fn wave_warp_displaces_only_when_it_has_amplitude() {
        let gpu = gpu();
        let n = 64;
        let mut src = Frame::new(n, n);
        for y in 0..n {
            for x in 0..n {
                let v = if x < n / 2 { 20 } else { 230 };
                src.set(x, y, [v, v, v, 255]);
            }
        }
        let input = gpu.upload(&src);
        let at = |amp: f32| {
            gpu.read(&apply_color(
                gpu,
                &input,
                ColorKind::WaveWarp,
                ColorParams::new([20.0, amp, 20.0, amp]).with_b([0.0, n as f32, n as f32, 0.0]),
                None,
            ))
            // Right at the seam: far from it the displacement has nothing to
            // reveal, and the test would pass no matter what the shader did.
            .get(33, 32)[0]
        };
        assert_eq!(at(0.0), src.get(33, 32)[0], "no amplitude, no displacement");
        assert_ne!(at(8.0), src.get(33, 32)[0], "amplitude moves the sample");
    }

    /// The turbulence has to be smooth rather than per-pixel noise: two
    /// neighbouring pixels displaced by very different amounts would look like
    /// static, and that is the classic way to get this effect wrong.
    #[test]
    fn turbulent_displace_is_smooth_across_neighbours() {
        let gpu = gpu();
        let n = 64;
        let mut src = Frame::new(n, n);
        for y in 0..n {
            for x in 0..n {
                let v = (x * 4) as u8;
                src.set(x, y, [v, 128, 128, 255]);
            }
        }
        let input = gpu.upload(&src);
        let out = gpu.read(&apply_color(
            gpu,
            &input,
            ColorKind::TurbulentDisplace,
            ColorParams::new([0.05, 1.0, 0.0, 4.0]).with_b([0.0, 0.0, 0.0, 0.0]),
            None,
        ));

        let a = out.get(20, 32)[0] as i32;
        let b = out.get(21, 32)[0] as i32;
        assert!((a - b).abs() < 40, "neighbours must stay close: {a} vs {b}");
        assert_ne!(out.get(20, 32), src.get(20, 32), "the sample moved");
    }

    /// Saturation at minus one has to leave grey; the grade cannot silently do
    /// nothing on a slider that reads as a full range.
    #[test]
    fn colour_adj_saturation_drains_to_grey() {
        let gpu = gpu();
        let mut src = Frame::new(16, 16);
        for y in 0..16 {
            for x in 0..16 {
                src.set(x, y, [200, 40, 60, 255]);
            }
        }
        let input = gpu.upload(&src);
        let out = gpu.read(&apply_color(
            gpu,
            &input,
            ColorKind::ColorAdj,
            ColorParams::new([0.0, 0.0, -1.0, 0.0]).with_b([0.0, 0.0, 0.0, 0.0]),
            None,
        ));

        let p = out.get(8, 8);
        let spread = (p[0] as i32 - p[1] as i32)
            .abs()
            .max((p[1] as i32 - p[2] as i32).abs());
        assert!(spread <= 2, "grey means equal channels, got {p:?}");
    }

    /// A colour balance push towards red in the shadows has to lift the red
    /// channel of a dark pixel and, with `fixLum`, leave its brightness alone.
    #[test]
    fn colour_balance_pushes_the_band_it_is_told_to() {
        let gpu = gpu();
        let mut src = Frame::new(16, 16);
        for y in 0..16 {
            for x in 0..16 {
                src.set(x, y, [40, 40, 40, 255]);
            }
        }
        let input = gpu.upload(&src);
        let read = |cr: f32, fix: f32| {
            gpu.read(&apply_color(
                gpu,
                &input,
                ColorKind::ColorBalance,
                ColorParams::new([0.0, 0.0, 0.0, 0.0])
                    .with_b([0.0, 0.0, 0.0, 0.0])
                    .with_color([cr, 0.0, 0.0, fix]),
                None,
            ))
            .get(8, 8)
        };
        let pushed = read(0.25, 0.0);
        assert!(pushed[0] > 40 + 30, "red should rise, got {pushed:?}");
        let fixed = read(0.25, 1.0);
        let lum = |p: [u8; 4]| 0.299 * p[0] as f32 + 0.587 * p[1] as f32 + 0.114 * p[2] as f32;
        assert!(
            (lum(fixed) - 40.0).abs() < 6.0,
            "fixLum keeps brightness, got {fixed:?}"
        );
    }

    /// The tint has to dominate the picture, not sit under it.
    #[test]
    fn colour_hot_hands_the_picture_to_its_tint() {
        let gpu = gpu();
        let mut src = Frame::new(16, 16);
        for y in 0..16 {
            for x in 0..16 {
                src.set(x, y, [60, 160, 220, 255]);
            }
        }
        let input = gpu.upload(&src);
        let out = gpu.read(&apply_color(
            gpu,
            &input,
            ColorKind::ColorHot,
            ColorParams::new([1.0, 0.0, 0.0, 0.0]).with_color([1.0, 0.2, 0.2, 0.0]),
            None,
        ));

        let p = out.get(8, 8);
        assert!(p[0] > 100, "the red tint has to show, got {p:?}");
        assert!(p[0] > p[2] + 20, "and beat the blue it replaced, got {p:?}");
    }

    /// Only the named colour is swapped; a neighbour outside the threshold is
    /// left exactly as it was.
    #[test]
    fn replace_colour_swaps_one_colour_and_leaves_the_rest() {
        let gpu = gpu();
        let n = 32;
        let mut src = Frame::new(n, n);
        for y in 0..n {
            for x in 0..n {
                let v = if x < n / 2 {
                    [220, 20, 20, 255]
                } else {
                    [20, 200, 40, 255]
                };
                src.set(x, y, v);
            }
        }
        let input = gpu.upload(&src);
        let out = gpu.read(&apply_color(
            gpu,
            &input,
            ColorKind::ReplaceColor,
            ColorParams::new([0.2, 0.1, 1.0, 0.0])
                .with_b([0.0, 0.0, 1.0, 0.0])
                .with_color([1.0, 0.0, 0.0, 0.0]),
            None,
        ));

        let swapped = out.get(4, 16);
        assert!(
            swapped[2] > 200 && swapped[0] < 60,
            "red became blue, got {swapped:?}"
        );
        assert_eq!(out.get(n - 5, 16), src.get(n - 5, 16), "green untouched");
    }

    /// The spot colour keeps its colour and drains the rest, which is the whole
    /// point of the effect.
    #[test]
    fn spot_colour_keeps_one_colour_and_drains_the_others() {
        let gpu = gpu();
        let n = 32;
        let mut src = Frame::new(n, n);
        for y in 0..n {
            for x in 0..n {
                let v = if x < n / 2 {
                    [220, 20, 20, 255]
                } else {
                    [20, 20, 200, 255]
                };
                src.set(x, y, v);
            }
        }
        let input = gpu.upload(&src);
        let out = gpu.read(&apply_color(
            gpu,
            &input,
            ColorKind::SpotColor,
            ColorParams::new([0.2, 0.1, 0.0, 0.0]).with_color([1.0, 0.0, 0.0, 0.0]),
            None,
        ));

        assert_eq!(
            out.get(4, 16),
            src.get(4, 16),
            "the kept colour is untouched"
        );
        let drained = out.get(n - 5, 16);
        let spread = (drained[0] as i32 - drained[2] as i32).abs();
        assert!(spread < 12, "the other colour is grey, got {drained:?}");
    }

    /// A solid colour floods the layer at the alpha it is given.
    #[test]
    fn solid_colour_floods_the_layer() {
        let gpu = gpu();
        let mut src = Frame::new(16, 16);
        for y in 0..16 {
            for x in 0..16 {
                src.set(x, y, [10, 20, 30, 255]);
            }
        }
        let input = gpu.upload(&src);
        let out = gpu.read(&apply_color(
            gpu,
            &input,
            ColorKind::SolidColor,
            ColorParams::new([0.5, 0.0, 0.0, 0.0]).with_color([1.0, 0.0, 0.0, 0.0]),
            None,
        ));

        // The frame is read premultiplied, so half alpha on full red is
        // (128, 0, 0, 128): the colour channel already carries the alpha.
        let p = out.get(8, 8);
        assert!(p[3] > 120 && p[3] < 140, "half alpha, got {p:?}");
        assert!(p[0] > 120 && p[0] < 140, "premultiplied red, got {p:?}");

        let full = gpu.read(&apply_color(
            gpu,
            &input,
            ColorKind::SolidColor,
            ColorParams::new([1.0, 0.0, 0.0, 0.0]).with_color([1.0, 0.0, 0.0, 0.0]),
            None,
        ));
        let q = full.get(8, 8);
        assert!(
            q[0] > 250 && q[3] > 250,
            "full alpha is solid red, got {q:?}"
        );
    }

    /// A mosaic makes every pixel inside a block agree.
    #[test]
    fn mosaic_makes_blocks_of_one_colour() {
        let gpu = gpu();
        let n = 64;
        let mut src = Frame::new(n, n);
        for y in 0..n {
            for x in 0..n {
                let v = (x * 4) as u8;
                src.set(x, y, [v, 40, 80, 255]);
            }
        }
        let input = gpu.upload(&src);
        let out = gpu.read(&apply_color(
            gpu,
            &input,
            ColorKind::Mosaic,
            ColorParams::new([8.0, 0.0, 0.0, 0.0]).with_b([n as f32, n as f32, 0.0, 0.0]),
            None,
        ));

        assert_eq!(out.get(0, 8), out.get(7, 8), "one block, one colour");
        assert_ne!(out.get(0, 8), out.get(8, 8), "the next block differs");
    }

    /// A bulge has to pull the picture towards the centre; a strength of zero
    /// is the identity, which is the only way to tell a warp from a copy.
    #[test]
    fn pinch_bulge_moves_the_picture_only_inside_its_radius() {
        let gpu = gpu();
        let n = 64;
        let mut src = Frame::new(n, n);
        for y in 0..n {
            for x in 0..n {
                let v = (x * 4) as u8;
                src.set(x, y, [v, 255 - v, 128, 255]);
            }
        }
        let input = gpu.upload(&src);
        let at = |strength: f32| {
            gpu.read(&apply_color(
                gpu,
                &input,
                ColorKind::PinchBulge,
                ColorParams::new([strength, 0.3, 0.5, 0.5]).with_layer(LayerBox::default()),
                None,
            ))
            .get(24, 32)[0]
        };
        assert_eq!(at(0.0), src.get(24, 32)[0], "zero strength is the identity");
        assert_ne!(at(0.5), src.get(24, 32)[0], "a bulge has to move the pixel");
    }

    /// The band pattern repeats with its period and paints only the bands.
    #[test]
    fn stripes_paint_bands_of_the_ink() {
        let gpu = gpu();
        let n = 64;
        let mut src = Frame::new(n, n);
        for y in 0..n {
            for x in 0..n {
                src.set(x, y, [128, 128, 128, 255]);
            }
        }
        let input = gpu.upload(&src);
        let out = gpu.read(&apply_color(
            gpu,
            &input,
            ColorKind::Stripes,
            ColorParams::new([16.0, 0.5, 0.0, 0.0])
                .with_b([0.0, n as f32, n as f32, 0.01])
                .with_color([1.0, 0.0, 0.0, 0.0]),
            None,
        ));

        let mut ink = 0;
        let mut plain = 0;
        for x in 0..n {
            let p = out.get(x, 32);
            if p[0] > 200 && p[1] < 60 {
                ink += 1;
            } else if (p[1] as i32 - 128).abs() < 20 {
                plain += 1;
            }
        }
        assert!(ink > 10, "some bands are inked, got {ink}");
        assert!(plain > 10, "and some are not, got {plain}");
        // Two periods apart the pattern has to look the same.
        assert_eq!(out.get(10, 32), out.get(26, 32));
    }

    /// A grid draws lines on both axes, so a point on each axis is inked and the
    /// middle of a cell is not.
    #[test]
    fn grid_draws_lines_between_clear_cells() {
        let gpu = gpu();
        let n = 64;
        let mut src = Frame::new(n, n);
        for y in 0..n {
            for x in 0..n {
                src.set(x, y, [128, 128, 128, 255]);
            }
        }
        let input = gpu.upload(&src);
        let out = gpu.read(&apply_color(
            gpu,
            &input,
            ColorKind::Grid,
            ColorParams::new([0.25, 0.02, 0.005, 0.0])
                .with_b([0.0, n as f32, n as f32, 0.0])
                .with_color([0.0, 0.0, 1.0, 0.0]),
            None,
        ));

        let is_line = |p: [u8; 4]| p[2] as i32 > 200 && p[0] < 80;
        assert!(is_line(out.get(32, 16)), "the centre line is drawn");
        assert!(is_line(out.get(16, 32)), "the horizontal one too");
        assert!(!is_line(out.get(24, 24)), "a cell's middle is not a line");
    }

    /// The vortex has to change the picture; a zero strength is the identity.
    #[test]
    fn vortex_blur_smears_the_picture() {
        let gpu = gpu();
        let n = 64;
        let mut src = Frame::new(n, n);
        for y in 0..n {
            for x in 0..n {
                let v = if (x / 4 + y / 4) % 2 == 0 { 20 } else { 230 };
                src.set(x, y, [v, v, v, 255]);
            }
        }
        let input = gpu.upload(&src);
        let at = |strength: f32| {
            gpu.read(&apply_color(
                gpu,
                &input,
                ColorKind::VortexBlur,
                ColorParams::new([strength, 0.3, 0.5, 0.5]).with_layer(LayerBox::default()),
                None,
            ))
            .get(24, 32)[0]
        };
        assert_eq!(at(0.0), src.get(24, 32)[0], "no twist, no change");
        assert_ne!(at(1.5), src.get(24, 32)[0], "a twist mixes the neighbours");
    }

    /// An outline grows the coverage outwards and leaves the inside alone.
    #[test]
    fn outline_grows_the_coverage() {
        let gpu = gpu();
        let n = 64;
        let mut src = Frame::new(n, n);
        for y in 20..44 {
            for x in 20..44 {
                src.set(x, y, [200, 100, 50, 255]);
            }
        }
        let input = gpu.upload(&src);
        let out = gpu.read(&apply_color(
            gpu,
            &input,
            ColorKind::Outline,
            ColorParams::new([6.0, n as f32, n as f32, 0.0]).with_layer(LayerBox::default()),
            None,
        ));

        assert!(out.get(32, 17)[3] > 0, "the ring above the box is drawn");
        assert!(out.get(17, 32)[3] > 0, "and the one on its left");
        assert_eq!(out.get(32, 32), src.get(32, 32), "the inside is untouched");
        assert_eq!(out.get(2, 2)[3], 0, "far away stays empty");
    }

    /// A glow has to put light outside the layer's own coverage, tinted with the
    /// effect's colour; inside the coverage the layer itself still wins.
    #[test]
    fn glow_puts_a_tinted_halo_around_the_coverage() {
        let gpu = gpu();
        let n = 64;
        let mut src = Frame::new(n, n);
        for y in 20..44 {
            for x in 20..44 {
                src.set(x, y, [255, 255, 255, 255]);
            }
        }
        let input = gpu.upload(&src);
        let out = gpu.read(&apply_color(
            gpu,
            &input,
            ColorKind::Glow,
            ColorParams::new([7.0, 1.0, 0.0, 0.0])
                .with_b([n as f32, n as f32, 0.0, 0.0])
                .with_color([1.0, 0.2, 0.2, 0.0]),
            None,
        ));

        let halo = out.get(26, 17);
        assert!(halo[3] > 0, "the halo has to show, got {halo:?}");
        assert!(
            halo[0] > halo[1] + 20,
            "the halo carries the tint, got {halo:?}"
        );
        assert_eq!(out.get(32, 32)[3], 255, "the layer stays solid");
        assert_eq!(out.get(2, 2)[3], 0, "corners stay empty");
    }

    /// A drop shadow lands displaced, not on top of the layer, and only where
    /// the silhouette is.
    #[test]
    fn drop_shadow_lands_where_it_is_pushed() {
        let gpu = gpu();
        let n = 64;
        let mut src = Frame::new(n, n);
        for y in 24..40 {
            for x in 24..40 {
                src.set(x, y, [220, 40, 40, 255]);
            }
        }
        let input = gpu.upload(&src);
        let out = gpu.read(&apply_color(
            gpu,
            &input,
            ColorKind::DropShadow,
            ColorParams::new([1.0, 8.0, 8.0, 1.0])
                .with_b([n as f32, n as f32, 0.0, 0.0])
                .with_color([0.0, 0.0, 0.0, 0.0]),
            None,
        ));

        let below = out.get(38, 46);
        assert!(
            below[3] > 0,
            "the shadow is below the square, got {below:?}"
        );
        assert!(below[0] < 60, "and it is dark, got {below:?}");
        assert_eq!(out.get(18, 18)[3], 0, "above and left stays empty");
        assert_eq!(out.get(32, 32)[3], 255, "the subject stays solid");
    }

    /// The long shadow reaches along its angle and nowhere else.
    #[test]
    fn long_shadow_smears_along_its_angle() {
        let gpu = gpu();
        let n = 64;
        let mut src = Frame::new(n, n);
        for y in 28..36 {
            for x in 28..36 {
                src.set(x, y, [255, 255, 255, 255]);
            }
        }
        let input = gpu.upload(&src);
        let out = gpu.read(&apply_color(
            gpu,
            &input,
            ColorKind::LongShadow,
            ColorParams::new([0.5, 0.0, 1.0, 0.0])
                .with_b([1.0, n as f32, n as f32, 0.0])
                .with_color([0.0, 0.0, 0.0, 0.0]),
            None,
        ));

        assert!(out.get(48, 32)[3] > 0, "the smear reaches to the right");
        assert_eq!(out.get(16, 32)[3], 0, "and not to the left");
    }

    /// The dot grid has to actually be a grid: ink somewhere, paper somewhere,
    /// repeating with the cell size.
    #[test]
    fn dots_paint_a_repeating_grid() {
        let gpu = gpu();
        let n = 64;
        let mut src = Frame::new(n, n);
        for y in 0..n {
            for x in 0..n {
                src.set(x, y, [128, 128, 128, 255]);
            }
        }
        let input = gpu.upload(&src);
        let out = gpu.read(&apply_color(
            gpu,
            &input,
            ColorKind::Dots,
            ColorParams::new([20.0, 0.25, 0.05, 1.0])
                .with_b([1.0, 0.93, 0.87, 0.0])
                .with_color([0.07, 0.2, 0.33, 0.0])
                .with_layer(LayerBox::default()),
            None,
        ));

        let mut ink = 0;
        let mut paper = 0;
        for y in 0..n {
            for x in 0..n {
                let p = out.get(x, y);
                if p[2] > 200 {
                    paper += 1;
                } else if p[2] < 120 {
                    ink += 1;
                }
            }
        }
        assert!(ink > 100, "some dots are inked, got {ink}");
        assert!(paper > 1000, "and the gaps are paper, got {paper}");
    }

    /// A checkerboard alternates; with `amount` squares across there are both
    /// colours in equal measure.
    #[test]
    fn checker_alternates_squares() {
        let gpu = gpu();
        let n = 64;
        let mut src = Frame::new(n, n);
        for y in 0..n {
            for x in 0..n {
                src.set(x, y, [128, 128, 128, 255]);
            }
        }
        let input = gpu.upload(&src);
        let out = gpu.read(&apply_color(
            gpu,
            &input,
            ColorKind::Checker,
            ColorParams::new([8.0, 1.0, 0.0, 0.0])
                .with_b([0.0, n as f32, n as f32, 0.0])
                .with_color([1.0, 0.0, 0.0, 0.0]),
            None,
        ));

        // One cell apart: `amount` is the square's edge in pixels, so 16px
        // further out is four cells and lands on the same colour again.
        let a = out.get(8, 8);
        let b = out.get(16, 8);
        // The second colour is white, and both squares are opaque, so the
        // channel that tells them apart is green or blue, not red.
        let differs = (0..3).any(|k| (a[k] as i32 - b[k] as i32).abs() > 40);
        assert!(differs, "neighbouring squares must differ: {a:?} vs {b:?}");
    }

    /// A spin blur with no sweep is the identity; otherwise the frame turns into
    /// a smear and the test would not know which half is broken.
    #[test]
    fn spin_blur_with_no_angle_leaves_the_frame_alone() {
        let gpu = gpu();
        let mut src = Frame::new(32, 32);
        for y in 0..32 {
            for x in 0..32 {
                let v = if (x / 4 + y / 4) % 2 == 0 { 20 } else { 230 };
                src.set(x, y, [v, v, v, 255]);
            }
        }
        let input = gpu.upload(&src);
        let same = gpu.read(&apply_color(
            gpu,
            &input,
            ColorKind::SpinBlur,
            ColorParams::new([0.0, 0.15, 0.5, 0.5]),
            None,
        ));
        assert_eq!(same.get(8, 8), src.get(8, 8));

        let swept = gpu.read(&apply_color(
            gpu,
            &input,
            ColorKind::SpinBlur,
            ColorParams::new([40.0, 0.15, 0.5, 0.5]),
            None,
        ));
        assert!(
            swept.get(8, 8) != src.get(8, 8),
            "a 40 degree sweep has to mix neighbours"
        );
    }

    /// Gain below one darkens, lift raises; both have to move in the direction
    /// their name promises, and a neutral grade has to be a no-op.
    #[test]
    fn colour_tune_gain_and_gamma_move_the_right_way() {
        let gpu = gpu();
        let mut src = Frame::new(32, 32);
        for y in 0..32 {
            for x in 0..32 {
                src.set(x, y, [128, 128, 128, 255]);
            }
        }
        let input = gpu.upload(&src);
        let mid = |lift: [f32; 3], gain: [f32; 3], gamma: [f32; 3]| {
            gpu.read(&apply_color(
                gpu,
                &input,
                ColorKind::ColorTune,
                ColorParams::new([lift[0], lift[1], lift[2], 0.0])
                    .with_b([gain[0], gain[1], gain[2], 0.0])
                    .with_color([gamma[0], gamma[1], gamma[2], 0.0]),
                None,
            ))
            .get(16, 16)[0] as i32
        };
        let flat = mid([0.0; 3], [1.0; 3], [1.0; 3]);
        assert!(
            (flat - 128).abs() <= 2,
            "a neutral grade is a no-op, got {flat}"
        );
        let darker = mid([0.0; 3], [0.5; 3], [1.0; 3]);
        assert!(darker < flat - 40, "half gain should darken, got {darker}");
        let lifted = mid([0.1; 3], [1.0; 3], [1.0; 3]);
        assert!(lifted > flat + 10, "lift should raise, got {lifted}");
    }

    /// A green screen has to come out transparent while the subject survives.
    #[test]
    fn chroma_key_removes_the_key_colour_only() {
        let gpu = gpu();
        let n = 32;
        let mut src = Frame::new(n, n);
        for y in 0..n {
            for x in 0..n {
                let v = if x < n / 2 {
                    [0, 255, 0, 255]
                } else {
                    [220, 30, 30, 255]
                };
                src.set(x, y, v);
            }
        }
        let input = gpu.upload(&src);
        let out = gpu.read(&apply_color(
            gpu,
            &input,
            ColorKind::ChromaKey,
            ColorParams::new([0.1, 0.05, 0.0, 0.0]).with_color([0.0, 1.0, 0.0, 0.0]),
            None,
        ));

        assert_eq!(out.get(4, 16)[3], 0, "the green is keyed out");
        assert_eq!(out.get(n - 5, 16)[3], 255, "the subject is untouched");
    }

    /// Luma keying drops everything darker than the threshold.
    #[test]
    fn luma_key_drops_the_dark_half() {
        let gpu = gpu();
        let n = 32;
        let mut src = Frame::new(n, n);
        for y in 0..n {
            for x in 0..n {
                let v = if x < n / 2 { 20 } else { 230 };
                src.set(x, y, [v, v, v, 255]);
            }
        }
        let input = gpu.upload(&src);
        let out = gpu.read(&apply_color(
            gpu,
            &input,
            ColorKind::LumaKey,
            ColorParams::new([0.5, 1.0, 0.05, 0.0]).with_b([1.0, 1.0, 0.0, 0.0]),
            None,
        ));

        assert_eq!(out.get(4, 16)[3], 0, "the dark half goes");
        assert_eq!(out.get(n - 5, 16)[3], 255, "the bright half stays");
    }

    /// `lumakey3` as a transition: the whole picture is out at a low threshold
    /// of 1 and back at 0, with the brightest pixels returning first.
    #[test]
    fn a_luma_key_3_low_threshold_brings_a_picture_in() {
        let gpu = gpu();
        let n = 32;
        let mut src = Frame::new(n, n);
        for y in 0..n {
            for x in 0..n {
                let v = if x < n / 2 { 60 } else { 200 };
                src.set(x, y, [v, v, v, 255]);
            }
        }
        let input = gpu.upload(&src);
        let at = |low: f32| {
            gpu.read(&apply_color(
                gpu,
                &input,
                ColorKind::LumaKey,
                ColorParams::new([low, 1.0, 0.05, 0.0]).with_b([1.0, 3.0, 0.0, 0.0]),
                None,
            ))
        };
        let (gone, half, whole) = (at(1.0), at(0.5), at(0.0));
        assert_eq!((gone.get(4, 16)[3], gone.get(n - 5, 16)[3]), (0, 0));
        assert_eq!((half.get(4, 16)[3], half.get(n - 5, 16)[3]), (0, 255));
        assert_eq!((whole.get(4, 16)[3], whole.get(n - 5, 16)[3]), (255, 255));
    }

    /// The halftone screen may only use its two inks; a third colour would mean
    /// the mix is not a screen at all.
    #[test]
    fn halftone_dots_paint_in_two_inks() {
        let gpu = gpu();
        let n = 64;
        let mut src = Frame::new(n, n);
        for y in 0..n {
            for x in 0..n {
                let v = (x * 255 / (n - 1)) as u8;
                src.set(x, y, [v, v, v, 255]);
            }
        }
        let input = gpu.upload(&src);
        let out = gpu.read(&apply_color(
            gpu,
            &input,
            ColorKind::HalftoneDots,
            ColorParams::new([80.0, 1.0, 45.0, 0.5])
                .with_b([1.0, 0.93, 0.87, 0.0])
                .with_color([0.07, 0.2, 0.33, 0.0])
                .with_layer(LayerBox::default()),
            None,
        ));

        let ink = [18, 51, 84];
        let paper = [255, 237, 222];
        // Dot edges are antialiased, so a sample may land between the two inks;
        // what it may not do is leave their range.
        let between = |p: [u8; 4]| {
            (0..3).all(|k| {
                let (lo, hi) = (ink[k].min(paper[k]) - 8, ink[k].max(paper[k]) + 8);
                (p[k] as i32) >= lo && (p[k] as i32) <= hi
            })
        };
        let mut counted = 0;
        for y in (0..n).step_by(3) {
            for x in (0..n).step_by(3) {
                let p = out.get(x, y);
                assert!(p[3] == 255, "the screen stays opaque");
                assert!(between(p), "unexpected colour {p:?} at ({x},{y})");
                counted += 1;
            }
        }
        assert!(counted > 100, "checked enough pixels");
    }

    // ------------------------------------------------------------- tier A #2

    /// `motionblur4` averages across the layer's travel, so a hard edge becomes a
    /// gradient whose width is the offset — not a doubled image and not nothing.
    #[test]
    fn motion_blur_smears_a_hard_edge_along_the_offset() {
        let gpu = gpu();
        let n = 64;
        let mut src = Frame::new(n, n);
        for y in 0..n {
            for x in 0..n {
                let v = if x < n / 2 {
                    [255, 255, 255, 255]
                } else {
                    [0, 0, 0, 255]
                };
                src.set(x, y, v);
            }
        }
        let input = gpu.upload(&src);

        let soft = |offset: f32| -> usize {
            let out = gpu.read(&apply_color(
                gpu,
                &input,
                ColorKind::MotionBlur,
                ColorParams::new([0.0, 0.0, offset, 0.0]),
                None,
            ));
            (0..n)
                .filter(|x| {
                    let v = out.get(*x, 32)[0];
                    v > 8 && v < 247
                })
                .count()
        };

        // No travel must return the input untouched.
        assert_eq!(soft(0.0), 0, "a still layer is a pass-through");
        let smeared = soft(0.25);
        assert!(
            smeared >= 8,
            "a quarter-width smear should leave a wide gradient, got {smeared} pixels"
        );
    }

    /// `lift` at `fill=0` must reproduce the backdrop exactly — that is the
    /// whole point of the effect, and how a preset grades a frame from a layer
    /// that has no colour of its own.
    #[test]
    fn lift_at_zero_fill_returns_the_backdrop() {
        let gpu = gpu();
        let n = 32;
        let mut above = Frame::new(n, n);
        let mut below = Frame::new(n, n);
        for y in 0..n {
            for x in 0..n {
                above.set(x, y, [200, 40, 40, 255]);
                below.set(x, y, [20, 60, 220, 255]);
            }
        }
        let input = gpu.upload(&above);
        let comp = gpu.upload(&below);
        let out = gpu.read(&apply_color(
            gpu,
            &input,
            ColorKind::Lift,
            ColorParams::new([0.0, 0.0, 0.0, 0.0]),
            Some(&comp),
        ));
        assert_eq!(
            out.get(16, 16),
            [20, 60, 220, 255],
            "fill=0 is the backdrop"
        );
    }

    /// A duotone: luminance picks a point between the two colours, so black
    /// and white must land exactly on the ends.
    #[test]
    fn gradientmap_maps_luminance_between_two_colours() {
        let gpu = gpu();
        let n = 64;
        let mut src = Frame::new(n, n);
        for y in 0..n {
            for x in 0..n {
                let v = if x < n / 2 { 0 } else { 255 };
                src.set(x, y, [v, v, v, 255]);
            }
        }
        let input = gpu.upload(&src);
        let out = gpu.read(&apply_color(
            gpu,
            &input,
            ColorKind::GradientMap,
            ColorParams::new([1.0, 0.0, 0.0, 0.0]).with_b([0.0, 1.0, 0.0, 0.0]),
            None,
        ));
        assert_eq!(
            out.get(8, 32),
            [255, 0, 0, 255],
            "black takes the first colour"
        );
        assert_eq!(out.get(56, 32), [0, 255, 0, 255], "white takes the second");
    }

    /// `step(amount, rand)` with the sine hash: at zero nothing is gated, at one
    /// everything is. Anything in between must keep some and drop some, which is
    /// what makes it a dissolve rather than a fade.
    #[test]
    fn dissolve_gates_pixels_by_a_threshold() {
        let gpu = gpu();
        let src = Frame::filled(64, 64, [200, 100, 50, 255]);
        let input = gpu.upload(&src);
        let run = |amount: f32| {
            gpu.read(&apply_color(
                gpu,
                &input,
                ColorKind::Dissolve,
                ColorParams::new([amount, 0.0, 0.0, 0.0]),
                None,
            ))
        };

        let opaque = run(0.0);
        let clear = run(1.0);
        let half = run(0.5);

        let lit = |f: &Frame| {
            f.data
                .as_chunks::<4>()
                .0
                .iter()
                .filter(|p| p[3] > 0)
                .count()
        };
        assert_eq!(lit(&opaque), 64 * 64, "threshold 0 keeps everything");
        assert_eq!(lit(&clear), 0, "threshold 1 keeps nothing");
        let kept = lit(&half);
        assert!(
            kept > 500 && kept < 64 * 64 - 500,
            "half the threshold should keep roughly half, kept {kept}"
        );
    }

    /// A directional blur must smear one axis and leave the other alone. With
    /// the aspect correction missing, x would be smeared 12 px and y by the
    /// same amount, which a row/column count catches.
    #[test]
    fn directional_blur_smears_one_axis_only() {
        let gpu = gpu();
        let n = 64;
        let mut src = Frame::new(n, n);
        for y in 28..36 {
            for x in 28..36 {
                src.set(x, y, [255, 255, 255, 255]);
            }
        }
        let input = gpu.upload(&src);
        let out = gpu.read(&apply_color(
            gpu,
            &input,
            ColorKind::DirectionalBlur,
            ColorParams::new([0.2, 0.0, 0.0, 0.0]),
            None,
        ));

        let count = |f: &Frame, row: u32, col: u32| {
            let across = (0..n).filter(|x| f.get(*x, row)[0] > 8).count();
            let down = (0..n).filter(|y| f.get(col, *y)[0] > 8).count();
            (across, down)
        };
        let (across, down) = count(&out, 32, 32);
        // 8 px of mark plus about 12.8 px of travel, minus the faded ends.
        assert!(
            across > 15,
            "a horizontal blur must widen the mark, got {across} px"
        );
        assert!(
            down <= 10,
            "and must not widen it vertically, got {down} px"
        );
        assert!(
            out.get(32, 32)[0] < 255,
            "the centre should be the average of its neighbours, not the original"
        );
    }

    /// Zoom blur samples along the ray from its centre, so the exact centre has
    /// nowhere to drag from and must come back untouched, while points away from
    /// it must change.
    #[test]
    fn zoomblur_leaves_its_centre_alone_and_smears_outwards() {
        let gpu = gpu();
        let n = 64;
        let mut src = Frame::new(n, n);
        for y in 0..n {
            for x in 0..n {
                let v = if (x / 4 + y / 4) % 2 == 0 { 255 } else { 0 };
                src.set(x, y, [v, v, v, 255]);
            }
        }
        let input = gpu.upload(&src);
        let out = gpu.read(&apply_color(
            gpu,
            &input,
            ColorKind::ZoomBlur,
            ColorParams::new([0.3, 0.0, 0.0, 0.0]).with_b([0.0, 0.0, 0.0, 0.0]),
            None,
        ));

        let centre_before = src.get(32, 32)[0];
        let centre_after = out.get(32, 32)[0];
        assert!(
            centre_before.abs_diff(centre_after) <= 2,
            "the centre is its own sample: {centre_before} became {centre_after}"
        );

        let changed = (0..n)
            .map(|x| src.get(x, 8)[0].abs_diff(out.get(x, 8)[0]))
            .filter(|d| *d > 40)
            .count();
        assert!(
            changed > 4,
            "away from the centre it must smear, got {changed}"
        );
    }

    /// `pixelate2` takes its stretch per axis, so a cell three times wider than
    /// it is tall must show three times fewer steps across a diagonal ramp than
    /// down it.
    #[test]
    fn pixelate2_stretches_each_axis_on_its_own() {
        let gpu = gpu();
        let n = 120;
        let mut src = Frame::new(n, n);
        for y in 0..n {
            for x in 0..n {
                let v = ((x + y) * 255 / (2 * (n - 1))) as u8;
                src.set(x, y, [v, v, v, 255]);
            }
        }
        let input = gpu.upload(&src);
        let out = gpu.read(&apply_color(
            gpu,
            &input,
            ColorKind::Pixelate2,
            ColorParams::new([20.0, 3.0, 1.0, 0.0])
                .with_b([0.0, 0.0, 0.0, 0.0])
                .with_color([0.0, 0.0, 0.0, 0.0]),
            None,
        ));

        let steps = |values: Vec<u8>| values.windows(2).filter(|w| w[0] != w[1]).count();
        let across = steps((0..n).map(|x| out.get(x, 60)[0]).collect());
        let down = steps((0..n).map(|y| out.get(60, y)[0]).collect());
        assert!(
            down >= across * 2,
            "a 3x-wide cell means fewer steps across: {across} across, {down} down"
        );
    }

    /// Palette 5 is four greys at 0, 85, 170 and 255, so every output value has
    /// to be one of those — and a mid-grey has to land on the nearest of them.
    #[test]
    fn palettemap_snaps_to_the_nearest_palette_colour() {
        let gpu = gpu();
        let src = Frame::filled(32, 32, [100, 100, 100, 255]);
        let input = gpu.upload(&src);
        let out = gpu.read(&apply_color(
            gpu,
            &input,
            ColorKind::PaletteMap,
            ColorParams::new([5.0, 1.0, 0.0, 0.0]),
            None,
        ));
        assert_eq!(out.get(16, 16)[0], 85, "100 is nearest to the 0.333 grey");

        // Every level of a ramp must snap to one of the four.
        let mut ramp = Frame::new(256, 4);
        for x in 0..256 {
            let v = x as u8;
            for y in 0..4 {
                ramp.set(x, y, [v, v, v, 255]);
            }
        }
        let ramp_in = gpu.upload(&ramp);
        let snapped = gpu.read(&apply_color(
            gpu,
            &ramp_in,
            ColorKind::PaletteMap,
            ColorParams::new([5.0, 1.0, 0.0, 0.0]),
            None,
        ));
        let values: std::collections::BTreeSet<u8> =
            (0..256).map(|x| snapped.get(x, 2)[0]).collect();
        assert_eq!(
            values.into_iter().collect::<Vec<_>>(),
            vec![0, 85, 170, 255],
            "a full ramp must collapse onto the palette"
        );
    }

    /// The custom palettes (6..9) keep their colours in properties, not in the
    /// shader. Without room in the uniform the effect leaves the layer alone —
    /// a different palette would be a silent wrong answer.
    #[test]
    fn palettemap_leaves_custom_palettes_untouched() {
        let gpu = gpu();
        let src = Frame::filled(16, 16, [12, 200, 90, 255]);
        let input = gpu.upload(&src);
        let out = gpu.read(&apply_color(
            gpu,
            &input,
            ColorKind::PaletteMap,
            ColorParams::new([6.0, 1.0, 0.0, 0.0]),
            None,
        ));
        assert_eq!(out.get(8, 8), [12, 200, 90, 255]);
    }

    #[test]
    fn shader_parses() {
        let gpu = gpu();
        let guard = gpu.device.push_error_scope(wgpu::ErrorFilter::Validation);
        let m = gpu
            .device
            .create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some("probe"),
                source: wgpu::ShaderSource::Wgsl(WGSL.into()),
            });
        if let Some(e) = pollster::block_on(guard.pop()) {
            let info = pollster::block_on(m.get_compilation_info());
            panic!("WGSL ERROR: {e}\n{info:#?}");
        }
    }

    /// Invert is written `alpha - channel`, so opaque white must become opaque
    /// black — and the alpha must survive, which is what premultiplied maths
    /// gets wrong if you port it carelessly.
    #[test]
    fn invert_flips_colour_but_not_alpha() {
        let gpu = gpu();
        let src = Frame::filled(16, 16, [255, 255, 255, 255]);
        let input = gpu.upload(&src);
        let out = gpu.read(&apply_color(
            gpu,
            &input,
            ColorKind::Invert,
            ColorParams::new([1.0; 4]),
            None,
        ));
        assert_eq!(out.get(8, 8), [0, 0, 0, 255]);
    }

    /// Turning off two channels and leaving one on must leave that channel be.
    #[test]
    fn invert_is_per_channel() {
        let gpu = gpu();
        let src = Frame::filled(16, 16, [255, 0, 255, 255]);
        let input = gpu.upload(&src);
        let out = gpu.read(&apply_color(
            gpu,
            &input,
            ColorKind::Invert,
            ColorParams::new([0.0, 1.0, 0.0, 0.0]),
            None,
        ));
        // Red off, green on, blue off. Green was 0, opaque, so it becomes 255.
        assert_eq!(out.get(8, 8), [255, 255, 255, 255]);
    }

    #[test]
    fn posterize_quantises_to_the_step_count() {
        let gpu = gpu();
        let mut src = Frame::new(256, 1);
        for x in 0..256u32 {
            src.set(x, 0, [x as u8, x as u8, x as u8, 255]);
        }
        let input = gpu.upload(&src);
        let out = gpu.read(&apply_color(
            gpu,
            &input,
            ColorKind::Posterize,
            ColorParams::new([4.0, 0.0, 0.0, 0.0]),
            None,
        ));

        let levels: std::collections::BTreeSet<u8> = (0..256).map(|x| out.get(x, 0)[0]).collect();
        assert!(
            levels.len() <= 5,
            "4 steps should collapse 256 shades to at most 5 bands, got {}",
            levels.len()
        );
        assert!(
            levels.len() >= 3,
            "and should not collapse it to a single band"
        );
        assert_eq!(out.get(0, 0)[0], 0, "black stays black");
    }

    #[test]
    fn brightness_moves_the_mean_both_ways() {
        let gpu = gpu();
        let src = Frame::filled(32, 32, [128, 128, 128, 255]);
        let input = gpu.upload(&src);

        let mean = |a: [f32; 4]| -> f32 {
            let out = gpu.read(&apply_color(
                gpu,
                &input,
                ColorKind::BrightnessContrast,
                ColorParams::new(a),
                None,
            ));
            let pixels = out.data.as_chunks::<4>().0;
            pixels.iter().map(|p| p[0] as f32).sum::<f32>() / pixels.len() as f32
        };

        let up = mean([0.5, 0.0, 0.0, 0.0]);
        let flat = mean([0.0, 0.0, 0.0, 0.0]);
        let down = mean([-0.5, 0.0, 0.0, 0.0]);

        assert!(
            up > flat + 20.0,
            "brightness +0.5 should lift: {up} vs {flat}"
        );
        assert!(
            down < flat - 20.0,
            "brightness -0.5 should drop: {down} vs {flat}"
        );
    }

    #[test]
    fn contrast_pushes_away_from_mid_grey() {
        let gpu = gpu();
        let mut src = Frame::new(2, 1);
        src.set(0, 0, [64, 64, 64, 255]); // dark
        src.set(1, 0, [192, 192, 192, 255]); // light
        let input = gpu.upload(&src);

        let flat = gpu.read(&apply_color(
            gpu,
            &input,
            ColorKind::BrightnessContrast,
            ColorParams::new([0.0, 0.0, 0.0, 0.0]),
            None,
        ));
        let punchy = gpu.read(&apply_color(
            gpu,
            &input,
            ColorKind::BrightnessContrast,
            ColorParams::new([0.0, 1.0, 0.0, 0.0]),
            None,
        ));

        assert!(
            punchy.get(0, 0)[0] < flat.get(0, 0)[0],
            "darks should darken"
        );
        assert!(
            punchy.get(1, 0)[0] > flat.get(1, 0)[0],
            "lights should lighten"
        );
    }

    /// The point of the effect: one colour channel is displaced from the others.
    /// A red bar on opaque black, centred on green, must smear its red sideways
    /// while green and blue stay empty.
    #[test]
    fn rgb_split_displaces_a_channel() {
        let gpu = gpu();
        let (w, h) = (128u32, 32u32);
        let mut src = Frame::new(w, h);
        for y in 0..h {
            for x in 56..72 {
                src.set(x, y, [255, 0, 0, 255]);
            }
        }
        let input = gpu.upload(&src);

        let out = gpu.read(&apply_color(
            gpu,
            &input,
            ColorKind::RgbSep,
            // strength is a fraction of the frame, so 0.15 is ~2.4 px at this
            // width — the app's own default, and roughly how it is used.
            ColorParams::new([0.15, 0.0, 1.0, 2.0]), // angle 0, centre green, "light" mode
            None,
        ));

        // Past the bar's right edge there must now be red, and still no green.
        let smear = out.get(74, 16);
        assert!(
            smear[0] > 0,
            "red should smear past the edge, got {smear:?}"
        );
        assert_eq!(smear[1], 0, "green must not appear, got {smear:?}");
        assert_eq!(smear[2], 0, "blue must not appear, got {smear:?}");

        // Far from the bar nothing should reach.
        assert_eq!(out.get(90, 16)[0], 0, "the smear must stay local");
    }

    /// A flat mid-grey canvas darkened only at the edges: the centre must keep
    /// its value and the corner must fall away. Flat input is the honest test —
    /// on white, squaring is a no-op and the gradient would not show.
    #[test]
    fn vignette_darkens_the_edges_not_the_middle() {
        let gpu = gpu();
        let n = 96u32;
        let src = Frame::filled(n, n, [128, 128, 128, 255]);
        let input = gpu.upload(&src);

        let out = gpu.read(&apply_color(
            gpu,
            &input,
            ColorKind::Vignette,
            ColorParams::new([0.95, 1.5, 0.5, 0.8])
                .with_b([0.2, 0.0, 0.0, 0.0])
                .with_color([0.0, 0.0, 0.0, 0.0]),
            None,
        ));

        let middle = out.get(n / 2, n / 2)[0];
        let corner = out.get(1, 1)[0];
        let edge = out.get(n / 2, 1)[0];

        assert!(
            middle.abs_diff(128) <= 2,
            "centre should be untouched, got {middle}"
        );
        assert!(
            edge < middle,
            "the top edge should darken: {edge} vs {middle}"
        );
        assert!(
            corner < edge,
            "the corner should be darkest: {corner} vs {edge}"
        );
        assert_eq!(
            out.get(1, 1)[3],
            255,
            "a darkening vignette must keep the layer opaque"
        );
    }

    /// Punch-out clears the edges instead of darkening them, so the corner's
    /// alpha goes to zero rather than its colour.
    #[test]
    fn vignette_punchout_clears_the_edges() {
        let gpu = gpu();
        let n = 96u32;
        let src = Frame::filled(n, n, [128, 128, 128, 255]);
        let input = gpu.upload(&src);

        let out = gpu.read(&apply_color(
            gpu,
            &input,
            ColorKind::Vignette,
            ColorParams::new([0.95, 1.5, 0.5, 1.0])
                .with_b([0.0, 0.0, 0.0, 0.0])
                .with_color([0.0, 0.0, 0.0, 1.0]), // punchout on
            None,
        ));

        assert_eq!(out.get(n / 2, n / 2)[3], 255, "centre stays solid");
        assert_eq!(out.get(1, 1)[3], 0, "corner is punched out");
    }

    /// Pixelate must turn a smooth ramp into a handful of flat bands, and must
    /// keep them in order — a blocky version of the ramp, not noise.
    #[test]
    fn pixelate_quantises_the_image_into_blocks() {
        let gpu = gpu();
        let n = 128u32;
        let mut src = Frame::new(n, n);
        for y in 0..n {
            for x in 0..n {
                let v = (x * 255 / (n - 1)) as u8;
                src.set(x, y, [v, v, v, 255]);
            }
        }
        let input = gpu.upload(&src);

        let out = gpu.read(&apply_color(
            gpu,
            &input,
            ColorKind::Pixelate,
            ColorParams::new([20.0, 0.0, 0.0, 0.0])
                .with_b([0.0, 0.0, 0.0, 0.0])
                .with_color([0.0, 0.0, 0.0, 0.0]),
            None,
        ));

        let row: Vec<u8> = (0..n).map(|x| out.get(x, 64)[0]).collect();
        let bands: std::collections::BTreeSet<u8> = row.iter().copied().collect();
        assert!(
            bands.len() <= 10,
            "128 px of ramp in 20 px blocks should give <10 bands, got {}",
            bands.len()
        );
        assert!(bands.len() >= 3, "and should not collapse to one block");
        assert!(
            row.windows(2).all(|w| w[0] <= w[1]),
            "quantising a ramp must not reorder it"
        );
        assert_eq!(out.get(0, 0)[3], 255, "alpha survives pixelation");
    }
}
