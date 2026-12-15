//! The effect renderer: takes a layer's pixels, runs the effect's shader passes
//! on the GPU, and hands back a new image.
//!
//! Built for the desktop player, so it renders headlessly and returns pixels
//! rather than drawing to a window. That also makes it the path an exporter
//! would use.

pub mod blur;
pub mod color;
pub mod frame;
pub mod gpu;

pub use blur::gaussian_blur;
pub use color::{apply_color, ColorKind, ColorParams, LayerBox};
pub use frame::Frame;
pub use gpu::{Gpu, Texture};

/// The `blend-*` modes, in the order the shader's `blend()` switch expects —
/// the two lists are transcribed from the same source and must stay in step.
///
/// `blend-color-multiply` is deliberately absent: it multiplies the whole
/// premultiplied colour by the backdrop rather than blending `top` against
/// `bot`, so it does not fit the common signature.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Blend {
    Subtract,
    Darken,
    Lighten,
    Diff,
    Divide,
    ColorBurn,
    ColorDodge,
    LinearBurn,
    LinearDodge,
    Exclusion,
    Overlay,
    HardLight,
    SoftLight,
    SoftOverlay,
    LinearLight,
    VividLight,
    PinLight,
    DarkerColor,
    LighterColor,
    Color,
    Luminance,
    Hue,
    Saturation,
}

impl Blend {
    fn code(self) -> u32 {
        match self {
            Blend::Subtract => 0,
            Blend::Darken => 1,
            Blend::Lighten => 2,
            Blend::Diff => 3,
            Blend::Divide => 4,
            Blend::ColorBurn => 5,
            Blend::ColorDodge => 6,
            Blend::LinearBurn => 7,
            Blend::LinearDodge => 8,
            Blend::Exclusion => 9,
            Blend::Overlay => 10,
            Blend::HardLight => 11,
            Blend::SoftLight => 12,
            Blend::SoftOverlay => 13,
            Blend::LinearLight => 14,
            Blend::VividLight => 15,
            Blend::PinLight => 16,
            Blend::DarkerColor => 17,
            Blend::LighterColor => 18,
            Blend::Color => 19,
            Blend::Luminance => 20,
            Blend::Hue => 21,
            Blend::Saturation => 22,
        }
    }

    fn from_name(name: &str) -> Option<Blend> {
        Some(match name {
            "subtract" => Blend::Subtract,
            "darken" => Blend::Darken,
            "lighten" => Blend::Lighten,
            "diff" => Blend::Diff,
            "divide" => Blend::Divide,
            "color-burn" => Blend::ColorBurn,
            "color-dodge" => Blend::ColorDodge,
            "linear-burn" => Blend::LinearBurn,
            "linear-dodge" => Blend::LinearDodge,
            "exclusion" => Blend::Exclusion,
            "overlay" => Blend::Overlay,
            "hard-light" => Blend::HardLight,
            "soft-light" => Blend::SoftLight,
            "soft-overlay" => Blend::SoftOverlay,
            "linear-light" => Blend::LinearLight,
            "vivid-light" => Blend::VividLight,
            "pin-light" => Blend::PinLight,
            "darker-color" => Blend::DarkerColor,
            "lighter-color" => Blend::LighterColor,
            "color" => Blend::Color,
            "luminance" => Blend::Luminance,
            "hue" => Blend::Hue,
            "saturation" => Blend::Saturation,
            _ => return None,
        })
    }
}

/// Which effect a layer asks for, resolved from its `com.alightcreative.effects.*` id.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EffectKind {
    GaussianBlur,
    BrightnessContrast,
    Posterize,
    Invert,
    RgbSep,
    Vignette,
    Pixelate,
    Blend(Blend),
    BlendMultiply,
    HueShift,
    ColorTemperature,
    ColorTint,
    Exposure,
    VibranceSaturation,
    RgbGamma,
    HighlightShadow,
    Threshold,
    Sharpen,
    Kaleidoscope,
    Offset,
    /// `com.alightcreative.effects.lift` — copies the backdrop in.
    Lift,
    /// `com.alightcreative.effects.motionblur4` — smears along the layer's own
    /// travel. `offset_uv` is filled in by the renderer, which is the only place
    /// that knows the layer's velocity and the canvas size.
    MotionBlur,
    Pixelate2,
    PaletteMap,
    GradientMap,
    Dissolve,
    DirectionalBlur,
    ZoomBlur,
    /// `noise`, `noise2`, `noise3`: per-pixel grain.
    Noise,
    /// `findedges`: a Sobel pass turned into a mask.
    FindEdges,
    /// `mirror`: folds the layer onto itself across a line.
    Mirror,
    /// `tile`: repeats the layer.
    Tile,
    /// `swirl`: rotates the layer about its centre, fading with radius.
    Swirl,
    /// `unsharpmask`: sharpen, but only where the local contrast clears a
    /// threshold.
    UnsharpMask,
    /// `chromakey`: knock out a colour range.
    ChromaKey,
    /// `lumakey`: knock out a brightness range.
    LumaKey,
    /// `halftonedots`: two-tone dot screen.
    HalftoneDots,
    /// `spinblur`: smears along an arc about a point.
    SpinBlur,
    /// `colortune`: lift/gamma/gain per channel.
    ColorTune,
    /// `glow`: a tinted halo gathered around the layer's coverage.
    Glow,
    /// `internal.shadow`: a blurred, offset silhouette behind the layer.
    DropShadow,
    /// `longshadow`: a silhouette smeared along a direction.
    LongShadow,
    /// `dots`: a procedural dot grid.
    Dots,
    /// `checker`: a procedural checkerboard.
    Checker,
    /// `pinchbulge`: pulls the picture towards or away from a point.
    PinchBulge,
    /// `stripes`: a procedural band pattern.
    Stripes,
    /// `grid`: a procedural line grid.
    Grid,
    /// `vortexblur`: swirls the picture into a smear.
    VortexBlur,
    /// `outline`: grows the layer's coverage by a radius.
    Outline,
    /// `coloradj`: brightness, contrast, saturation, vibrance and a hue turn.
    ColorAdj,
    /// `colorbalance`: shadows, midtones and highlights pushed along cr/mg/yb.
    ColorBalance,
    /// `colorhot2`: a tint the picture is pushed into, with a gamma curve.
    ColorHot,
    /// `replacecolor`: swaps one colour for another.
    ReplaceColor,
    /// `spotcolor`: keeps one colour and drains the rest.
    SpotColor,
    /// `solidcolor`: floods the layer with one colour.
    SolidColor,
    /// `mosaic`: blocky pixelation with a phase offset.
    Mosaic,
    /// `wavewarp`: two sine waves pull the picture sideways.
    WaveWarp,
    /// `turbulentdisplace`: noise pushes each pixel about.
    TurbulentDisplace,
    /// `clouds`: fbm between two colours.
    Clouds,
    /// `starfield`: a procedural field of stars.
    Starfield,
    /// `voronoi`: a cell field with drawn borders.
    Voronoi,
    /// `radialrays`: spokes from the centre.
    RadialRays,
    /// `textspacing`: letter and line spacing. Not a shader: it changes the
    /// layout the text is shaped from.
    TextSpacing,
    /// `textprogress`: reveals the string from its start.
    TextProgress,
    /// `texttransform`: characters arriving one at a time. Not a shader
    /// either — each glyph is moved, turned and faded where it is drawn.
    TextTransform,
    /// `counter`: the string becomes a number on the layer's clock.
    Counter,
    /// `timecode`: the string becomes a time.
    Timecode,
    /// `timequant`: how often a text effect above it updates.
    TimeQuant,
    /// `textrand`: characters scrambled, a step at a time.
    TextRand,
    /// `flip`: turns the picture about an axis.
    Flip,
    /// `squeeze`: pulls the picture about a point, harder than a pinch.
    Squeeze,
    /// `stretch`: scales the picture along one direction.
    Stretch,
    /// `polar`: wraps the picture into a disc.
    Polar,
    /// `lensblur`: a disc-shaped blur, the bokeh kernel rather than a gaussian.
    LensBlur,
    /// `darkglow`: a tinted halo that darkens instead of lighting.
    DarkGlow,
    /// `inner-glow`: a halo that lives inside the coverage.
    InnerGlow,
    /// `gradientoverlay`: two colours blended across the layer.
    GradientOverlay,
    /// `fourcolorgradient`: four corners, interpolated.
    FourColorGradient,
    /// `tilerotate`: every cell of a grid turned by its own angle.
    TileRotate,
    /// `tileshift`: every cell of a grid shoved sideways.
    TileShift,
    /// `circularripple`: rings travelling out from a point.
    CircularRipple,
    /// `checkerdissolve`: erases the layer in squares.
    CheckerDissolve,
    /// `cartoon`: quantised colour with drawn edges.
    Cartoon,
    /// `ridges`: folded noise between two colours.
    Ridges,
    /// `simplestars`: a sparse field of stars.
    SimpleStars,
    /// `irridescence`: noise that turns the hue.
    Irridescence,
    /// `streaks`: smears the layer along a direction.
    Streaks,
    /// `contour`: draws a ring around the layer's own edge.
    Contour,
    /// `turbulence`: folded noise between two colours.
    Turbulence,
    /// `fractalwarp`: the layer pulled sideways by noise.
    FractalWarp,
    /// `displacemap`: the layer pushed by the composite's brightness.
    DisplaceMap,
    /// `bendwarp`, `curl`, `spherize`: the layer bent about a point or axis.
    Warp,
    /// `feather`, `smoothedges`: the matte's edge softened.
    Feather,
    /// `innerblur`: blurred only inside the matte.
    InnerBlur,
    /// `maskblur`: blurred only where the composite is bright.
    MaskBlur,
    /// `mattechoke`: the matte grown (negative) or shrunk (positive).
    MatteChoke,
    /// `solidmatte`: the matte filled with one colour.
    SolidMatte,
    /// `differencematte`: the matte kept where it differs from the backdrop.
    DifferenceMatte,
    /// `tunnel`: the layer wrapped into a tube.
    Tunnel,
    /// `rays`: light pulled towards a point.
    Rays,
    /// `lightning`: a bolt between two points.
    Lightning,
    /// `pagecurl`: the sheet curled from one edge.
    PageCurl,
    /// `hexarray`: a honeycomb painted a colour per cell.
    HexArray,
    /// `hextile`, `hexrotate`, `hexshift`: the layer cut into a honeycomb.
    HexWarp,
    /// `blocknoise`: square blocks of noise over the layer.
    BlockNoise,
    /// `grunge`: grain and burn.
    Grunge,
    /// `lightglow`: the bright parts blurred and added back.
    LightGlow,
    /// `edgeglow`, `findedges-edgeglow`: the edges painted.
    EdgeGlow,
    /// `roughenedges`: the boundary pushed about by noise.
    RoughenEdges,
    /// `mattefringe`: a band grown around the matte.
    MatteFringe,
    /// `wipe`: the layer revealed by a line across it.
    Wipe,
    /// `radialwipe`: revealed by a sweep about a point.
    RadialWipe,
    /// `chromaticzoomblur`: a zoom blur with the channels pulled apart.
    ChromaticZoom,
    /// `chromaticvortexblur`: a swirl with the channels pulled apart.
    ChromaticVortex,
    /// `magnifybg`: the backdrop magnified where the layer is.
    MagnifyBg,
    /// `radialshadow2`: a shadow falling away from a light.
    RadialShadow,
    /// `channelmap`, `channelmaphsv`: which channel feeds which output.
    ChannelMap,
    /// The hsv spelling of the same thing: hue, saturation, value.
    HsvChannelMap,
    /// `lumastamper`: a colour stamped by luminance.
    LumaStamper,
    /// `rgb-mixer`: a channel matrix.
    RgbMixer,
    /// `spectralmap`: three anchors round the hue wheel.
    SpectralMap,
    /// `chromakey-adv`: several keys at once.
    ChromaKeyAdv,
    /// `fillbehind`: the layer's holes filled from the composite.
    FillBehind,
    /// `shadow`: a drop shadow from the layer's own alpha.
    SoftShadow,
    /// `halftonedotscmyk`: four dot screens.
    HalftoneDotsCmyk,
    /// `halftonelines`: a line screen.
    HalftoneLines,
    /// `warpblur`: a blur along a noise gradient.
    WarpBlur,
    /// `contourgrad`: a ramp that follows the layer's edge.
    ContourGrad,
    /// `transform`: the picture through a turned, scaled box.
    Transform,
    /// `vrplayer`: a lens bend towards a sphere.
    VrPlayer,
    /// `vrcombined`: two eyes side by side.
    VrCombined,
    /// `shakeparts`: each child of the group shakes on its own.
    Shakeparts,
    /// `growparts`: each child grows, staggered by depth.
    Growparts,
    /// `morphpath`: needs a second path to morph towards, which a preset does
    /// not carry — it animates the path the app already holds.
    Morphpath,
    /// `facemotion`: driven by a tracked face; there is nothing in the file to
    /// play back.
    Facemotion,
    /// `movealongpath` (+2, +3): the layer rides its own path. Not a pixel
    /// effect either — the layer's matrix is what moves.
    MoveAlongPath,
    /// `bumpmap`: a height field shaded by a light.
    Bumpmap,
    /// `ribbon`: a band following a sine.
    Ribbon,
    /// `contourstrips`: equal steps of brightness, drawn as lines.
    ContourStrips,
    /// `electricedges`: sparks along the edges.
    ElectricEdges,
    /// `volumetricclouds`: a density marched through noise.
    VolumetricClouds,
    /// `ominodiff`: layered noise mapped onto a palette.
    Ominodiff,
    /// `diff`: the difference blend, as a colour effect.
    Diff,
    /// `glass`, `glass2`, `ominoglass`.
    Glass,
    /// `spill-cleanup`: the cast a key leaves on what it did not cut.
    SpillCleanup,
    /// `lensflare`: a disc and its ghosts.
    LensFlare,
    /// `energybeam`: a wobbling line between two points.
    EnergyBeam,
    /// `shapefield`: scattered shapes stacked into a field.
    ShapeField,
    /// `cube`, `ellipsoid`, `torus`…: a solid the layer is mapped onto.
    Shape3D,
    /// Recognised id, but no renderer yet. The layer is drawn unaltered so the
    /// preview stays usable instead of showing nothing.
    Unsupported,
}

pub fn classify(effect_id: &str) -> EffectKind {
    if let Some(name) = effect_id.strip_prefix("com.alightcreative.effects.blend-") {
        return match name {
            "color-multiply" => EffectKind::BlendMultiply,
            other => Blend::from_name(other).map_or(EffectKind::Unsupported, EffectKind::Blend),
        };
    }
    match effect_id {
        "com.alightcreative.effects.gaussianblur" => EffectKind::GaussianBlur,
        "com.alightcreative.effects.brightness-contrast-2" => EffectKind::BrightnessContrast,
        "com.alightcreative.effects.posterize" => EffectKind::Posterize,
        "com.alightcreative.effects.invert" => EffectKind::Invert,
        "com.alightcreative.effects.rgbsep" => EffectKind::RgbSep,
        "com.alightcreative.effects.vignette" => EffectKind::Vignette,
        "com.alightcreative.effects.pixelate" => EffectKind::Pixelate,
        "com.alightcreative.effects.hueshift" => EffectKind::HueShift,
        "com.alightcreative.effects.colortemperature" => EffectKind::ColorTemperature,
        "com.alightcreative.effects.colorize" => EffectKind::ColorTint,
        "com.alightcreative.effects.colortint" => EffectKind::ColorTint,
        "com.alightcreative.effects.exposure" => EffectKind::Exposure,
        "com.alightcreative.effects.vibrance-saturation" => EffectKind::VibranceSaturation,
        // The shipped definition carries both ids; presets use `satvib`.
        "com.alightcreative.effects.satvib" => EffectKind::VibranceSaturation,
        "com.alightcreative.effects.rgb-gamma" => EffectKind::RgbGamma,
        "com.alightcreative.effects.highlight-shadow" => EffectKind::HighlightShadow,
        "com.alightcreative.effects.highlightshadow" => EffectKind::HighlightShadow,
        "com.alightcreative.effects.threshold" => EffectKind::Threshold,
        "com.alightcreative.effects.sharpen" => EffectKind::Sharpen,
        "com.alightcreative.effects.kaleidoscope" => EffectKind::Kaleidoscope,
        "com.alightcreative.effects.offset" => EffectKind::Offset,
        "com.alightcreative.effects.lift" => EffectKind::Lift,
        "com.alightcreative.effects.motionblur4" => EffectKind::MotionBlur,
        "com.alightcreative.gradientmap" => EffectKind::GradientMap,
        "com.alightcreative.effects.gradientmap" => EffectKind::GradientMap,
        "com.alightcreative.effects.dissolve" => EffectKind::Dissolve,
        "com.alightcreative.effects.dblur" => EffectKind::DirectionalBlur,
        "com.alightcreative.effects.zoomblur2" => EffectKind::ZoomBlur,
        "com.alightcreative.effects.pixelate2" => EffectKind::Pixelate2,
        "com.alightcreative.effects.palettemap" => EffectKind::PaletteMap,
        "com.alightcreative.effects.noise"
        | "com.alightcreative.effects.noise2"
        | "com.alightcreative.effects.noise3" => EffectKind::Noise,
        "com.alightcreative.effects.findedges" => EffectKind::FindEdges,
        "com.alightcreative.effects.mirror" => EffectKind::Mirror,
        "com.alightcreative.effects.tile" => EffectKind::Tile,
        "com.alightcreative.effects.brightcont" | "com.alightcreative.effects.brightcont2" => {
            EffectKind::BrightnessContrast
        }
        // `motionblur2` and `motionblur3` read the layer's own velocity the same
        // way `motionblur4` does, so they share its pass.
        "com.alightcreative.effects.motionblur2" | "com.alightcreative.effects.motionblur3" => {
            EffectKind::MotionBlur
        }
        "com.alightcreative.effects.swirl"
        | "com.alightcreative.effects.swirl2"
        | "com.alightcreative.effects.swirl3"
        | "com.alightcreative.effects.swirl4" => EffectKind::Swirl,
        "com.alightcreative.effects.unsharpmask" => EffectKind::UnsharpMask,
        "com.alightcreative.effects.chromakey" => EffectKind::ChromaKey,
        "com.alightcreative.effects.lumakey"
        | "com.alightcreative.effects.lumakey2"
        | "com.alightcreative.effects.lumakey3" => EffectKind::LumaKey,
        "com.alightcreative.effects.halftonedots" => EffectKind::HalftoneDots,
        "com.alightcreative.effects.spinblur" | "com.alightcreative.effects.spinblur2" => {
            EffectKind::SpinBlur
        }
        "com.alightcreative.effects.colortune" | "com.alightcreative.effects.colortune2" => {
            EffectKind::ColorTune
        }
        "com.alightcreative.glow" | "com.alightcreative.effects.softglow" => EffectKind::Glow,
        "com.alightcreative.internal.shadow" | "com.alightcreative.effects.radialshadow" => {
            EffectKind::DropShadow
        }
        "com.alightcreative.effects.longshadow" | "com.alightcreative.effects.longshadow2" => {
            EffectKind::LongShadow
        }
        "com.alightcreative.effects.dots" | "com.alightcreative.effects.dots2" => EffectKind::Dots,
        "com.alightcreative.effects.checker" | "com.alightcreative.effects.checker2" => {
            EffectKind::Checker
        }
        "com.alightcreative.effects.pinchbulge"
        | "com.alightcreative.effects.pinchbulge2"
        | "com.alightcreative.effects.pinchbulgeinside" => EffectKind::PinchBulge,
        "com.alightcreative.effects.stripes" => EffectKind::Stripes,
        "com.alightcreative.effects.grid" | "com.alightcreative.effects.grid2" => EffectKind::Grid,
        "com.alightcreative.effects.vortexblur" => EffectKind::VortexBlur,
        "com.alightcreative.effects.outline"
        | "com.alightcreative.effects.outlinebasic"
        | "com.alightcreative.effects.outlinebad" => EffectKind::Outline,
        "com.alightcreative.effects.coloradj" => EffectKind::ColorAdj,
        "com.alightcreative.effects.colorbalance" => EffectKind::ColorBalance,
        "com.alightcreative.effects.colorhot" | "com.alightcreative.effects.colorhot2" => {
            EffectKind::ColorHot
        }
        "com.alightcreative.replacecolor" => EffectKind::ReplaceColor,
        "com.alightcreative.spotcolor" | "com.alightcreative.spotcolor2" => EffectKind::SpotColor,
        "com.alightcreative.solidcolor" => EffectKind::SolidColor,
        "com.alightcreative.effects.mosaic" => EffectKind::Mosaic,
        "com.alightcreative.effects.wavewarp" | "com.alightcreative.effects.wavewarp2" => {
            EffectKind::WaveWarp
        }
        "com.alightcreative.effects.turbulentdisplace"
        | "com.alightcreative.effects.turbulentdisplace2"
        | "com.alightcreative.effects.turbulentdisplace3" => EffectKind::TurbulentDisplace,
        "com.alightcreative.effects.clouds"
        | "com.alightcreative.effects.clouds2"
        | "com.alightcreative.effects.clouds3" => EffectKind::Clouds,
        "com.alightcreative.effects.starfield"
        | "com.alightcreative.effects.starfield2"
        | "com.alightcreative.effects.starfield3" => EffectKind::Starfield,
        "com.alightcreative.effects.voronoi" | "com.alightcreative.effects.voronoi2" => {
            EffectKind::Voronoi
        }
        "com.alightcreative.effects.radialrays" => EffectKind::RadialRays,
        "com.alightcreative.effects.textspacing" => EffectKind::TextSpacing,
        "com.alightcreative.effects.textprogress" => EffectKind::TextProgress,
        "com.alightcreative.effects.texttransform" => EffectKind::TextTransform,
        "com.alightcreative.effects.counter" => EffectKind::Counter,
        "com.alightcreative.effects.timecode" => EffectKind::Timecode,
        "com.alightcreative.effects.timequant" => EffectKind::TimeQuant,
        "com.alightcreative.effects.textrand" => EffectKind::TextRand,
        "com.alightcreative.effects.flip"
        | "com.alightcreative.effects.flip2"
        | "com.alightcreative.effects.flip3" => EffectKind::Flip,
        "com.alightcreative.effects.squeeze" => EffectKind::Squeeze,
        "com.alightcreative.effects.stretch"
        | "com.alightcreative.effects.stretch2"
        | "com.alightcreative.effects.stretchsegment" => EffectKind::Stretch,
        "com.alightcreative.effects.polar" => EffectKind::Polar,
        "com.alightcreative.effects.lensblur" | "com.alightcreative.effects.lensblur2" => {
            EffectKind::LensBlur
        }
        "com.alightcreative.effects.zoomblur3" => EffectKind::ZoomBlur,
        "com.alightcreative.effects.darkglow" => EffectKind::DarkGlow,
        "com.alightcreative.effects.inner-glow" | "com.alightcreative.effects.glowscan" => {
            EffectKind::InnerGlow
        }
        "com.alightcreative.gradientoverlay" | "com.alightcreative.gradientoverlay2" => {
            EffectKind::GradientOverlay
        }
        "com.alightcreative.fourcolorgradient" => EffectKind::FourColorGradient,
        "com.alightcreative.effects.tilerotate" | "com.alightcreative.effects.tilerotate2" => {
            EffectKind::TileRotate
        }
        "com.alightcreative.effects.tileshift" | "com.alightcreative.effects.tileshift2" => {
            EffectKind::TileShift
        }
        "com.alightcreative.effects.circularripple"
        | "com.alightcreative.effects.circularripple2" => EffectKind::CircularRipple,
        "com.alightcreative.effects.checkerdissolve"
        | "com.alightcreative.effects.checkerdissolve2" => EffectKind::CheckerDissolve,
        "com.alightcreative.effects.cartoon" => EffectKind::Cartoon,
        "com.alightcreative.effects.ridges" | "com.alightcreative.effects.ridges2" => {
            EffectKind::Ridges
        }
        "com.alightcreative.effects.simplestars" | "com.alightcreative.effects.simplestars2" => {
            EffectKind::SimpleStars
        }
        "com.alightcreative.effects.irridescence" | "com.alightcreative.effects.irridescence2" => {
            EffectKind::Irridescence
        }
        // The three streak ids differ in which way the smear is bent; the pass
        // is the same and the bend is what the presets animate.
        "com.alightcreative.effects.streaks"
        | "com.alightcreative.effects.streaks-spin"
        | "com.alightcreative.effects.streaks-zoom"
        | "com.alightcreative.effects.streakstrips" => EffectKind::Streaks,
        "com.alightcreative.contour"
        | "com.alightcreative.effects.contour"
        | "com.alightcreative.effects.contourgrad" => EffectKind::Contour,
        "com.alightcreative.effects.turbulence" | "com.alightcreative.effects.turbulence2" => {
            EffectKind::Turbulence
        }
        "com.alightcreative.effects.fractalwarp"
        | "com.alightcreative.effects.fractalwarp2"
        | "com.alightcreative.effects.fractalwarp3"
        | "com.alightcreative.effects.fractalwarp4" => EffectKind::FractalWarp,
        "com.alightcreative.effects.displacemap"
        | "com.alightcreative.effects.displacemap2"
        | "com.alightcreative.effects.displacemap3"
        | "com.alightcreative.effects.displacemaprad"
        | "com.alightcreative.effects.gradientdisplace" => EffectKind::DisplaceMap,
        "com.alightcreative.effects.bendwarp"
        | "com.alightcreative.effects.curl"
        | "com.alightcreative.effects.spherize"
        | "com.alightcreative.effects.spherize2" => EffectKind::Warp,
        "com.alightcreative.effects.feather" | "com.alightcreative.effects.smoothedges" => {
            EffectKind::Feather
        }
        "com.alightcreative.effects.innerblur" => EffectKind::InnerBlur,
        "com.alightcreative.effects.maskblur" => EffectKind::MaskBlur,
        "com.alightcreative.mattechoke" | "com.alightcreative.effects.mattechoke" => {
            EffectKind::MatteChoke
        }
        "com.alightcreative.solidmatte" => EffectKind::SolidMatte,
        "com.alightcreative.effects.differencematte" => EffectKind::DifferenceMatte,
        "com.alightcreative.effects.tunnel" => EffectKind::Tunnel,
        "com.alightcreative.effects.rays" => EffectKind::Rays,
        "com.alightcreative.effects.lightning" => EffectKind::Lightning,
        "com.alightcreative.effects.pagecurl" => EffectKind::PageCurl,
        "com.alightcreative.effects.hexarray" => EffectKind::HexArray,
        "com.alightcreative.effects.hextile"
        | "com.alightcreative.effects.hexrotate"
        | "com.alightcreative.effects.hexshift" => EffectKind::HexWarp,
        "com.alightcreative.effects.blocknoise" | "com.alightcreative.effects.blocknoise2" => {
            EffectKind::BlockNoise
        }
        "com.alightcreative.effects.grunge" => EffectKind::Grunge,
        "com.alightcreative.effects.lightglow" => EffectKind::LightGlow,
        "com.alightcreative.effects.edgeglow" | "com.alightcreative.effects.findedges-edgeglow" => {
            EffectKind::EdgeGlow
        }
        "com.alightcreative.effects.roughenedges" => EffectKind::RoughenEdges,
        "com.alightcreative.effects.mattefringe" => EffectKind::MatteFringe,
        "com.alightcreative.effects.wipe" | "com.alightcreative.effects.wipe2" => EffectKind::Wipe,
        "com.alightcreative.effects.radialwipe" => EffectKind::RadialWipe,
        "com.alightcreative.effects.chromaticzoomblur" => EffectKind::ChromaticZoom,
        "com.alightcreative.effects.chromaticvortexblur" => EffectKind::ChromaticVortex,
        "com.alightcreative.effects.magnifybg" => EffectKind::MagnifyBg,
        "com.alightcreative.effects.radialshadow2" => EffectKind::RadialShadow,
        "com.alightcreative.effects.channelmap" => EffectKind::ChannelMap,
        "com.alightcreative.effects.channelmaphsv" => EffectKind::HsvChannelMap,
        "com.alightcreative.effects.lumastamper" => EffectKind::LumaStamper,
        "com.alightcreative.effects.rgb-mixer" => EffectKind::RgbMixer,
        "com.alightcreative.spectralmap" => EffectKind::SpectralMap,
        "com.alightcreative.effects.chromakey-adv" => EffectKind::ChromaKeyAdv,
        "com.alightcreative.effects.fillbehind" => EffectKind::FillBehind,
        "com.alightcreative.blend.diff" | "com.alightcreative.effects.diff" => EffectKind::Diff,
        "com.alightcreative.effect.glass"
        | "com.alightcreative.effects.glass"
        | "com.alightcreative.effects.glass2"
        | "com.alightcreative.effects.ominoglass" => EffectKind::Glass,
        "com.alightcreative.effects.spill-cleanup" => EffectKind::SpillCleanup,
        "com.alightcreative.effects.lensflare" => EffectKind::LensFlare,
        "com.alightcreative.effects.energybeam" => EffectKind::EnergyBeam,
        "com.alightcreative.effects.shapefield" => EffectKind::ShapeField,
        "com.alightcreative.effects.shadow" | "com.alightcreative.internal.shadow" => {
            EffectKind::SoftShadow
        }
        "com.alightcreative.effects.halftonedotscmyk" => EffectKind::HalftoneDotsCmyk,
        "com.alightcreative.effects.halftonelines" => EffectKind::HalftoneLines,
        "com.alightcreative.effects.warpblur" => EffectKind::WarpBlur,
        "com.alightcreative.contourgrad" => EffectKind::ContourGrad,
        "com.alightcreative.effects.bumpmap" | "com.alightcreative.effects.bumpmap2" => {
            EffectKind::Bumpmap
        }
        "com.alightcreative.effects.transform" => EffectKind::Transform,
        "com.alightcreative.effects.vrplayer" => EffectKind::VrPlayer,
        "com.alightcreative.effects.vrcombined" => EffectKind::VrCombined,
        "com.alightcreative.effect.shakeparts" => EffectKind::Shakeparts,
        "com.alightcreative.effect.growparts" => EffectKind::Growparts,
        "com.alightcreative.effect.morphpath" => EffectKind::Morphpath,
        "com.alightcreative.effects.facemotion" => EffectKind::Facemotion,
        "com.alightcreative.effect.movealongpath"
        | "com.alightcreative.effect.movealongpath2"
        | "com.alightcreative.effect.movealongpath3" => EffectKind::MoveAlongPath,
        "com.alightcreative.effect.glass2" => EffectKind::Glass,
        "com.alightcreative.effects.innerglow" => EffectKind::InnerGlow,
        "com.alightcreative.inner-glow" => EffectKind::InnerGlow,
        "com.alightcreative.effects.ribbon" => EffectKind::Ribbon,
        "com.alightcreative.effects.contourstrips" => EffectKind::ContourStrips,
        "com.alightcreative.effects.electricedges" => EffectKind::ElectricEdges,
        "com.alightcreative.effects.volumetricclouds" => EffectKind::VolumetricClouds,
        "com.alightcreative.effects.ominodiff" => EffectKind::Ominodiff,
        // The whole solid family shares one pass: the shape is a number in the
        // uniform, not a different shader.
        "com.alightcreative.effects.cube"
        | "com.alightcreative.effects.cube2"
        | "com.alightcreative.effects.box"
        | "com.alightcreative.effects.ellipsoid"
        | "com.alightcreative.effects.360-reorient-sphere"
        | "com.alightcreative.effects.cylinder"
        | "com.alightcreative.effects.torus"
        | "com.alightcreative.effects.pyramid"
        | "com.alightcreative.effects.octahedron"
        | "com.alightcreative.effects.hexprism"
        | "com.alightcreative.effects.triprism"
        | "com.alightcreative.effects.triprism2"
        | "com.alightcreative.effects.starpoly"
        | "com.alightcreative.effects.starprism"
        | "com.alightcreative.effects.ring"
        | "com.alightcreative.effects.heart"
        | "com.alightcreative.effects.heart2"
        | "com.alightcreative.effects.plus"
        | "com.alightcreative.effects.hollowbox"
        | "com.alightcreative.effects.extrude" => EffectKind::Shape3D,
        // The box-blur family ships three variants of the same box kernel. They
        // are mapped onto the gaussian already here: a box blur and a gaussian
        // of the same radius differ in the corners of the kernel, not in what
        // the layer looks like at rest, and writing a second blur pipeline would
        // buy that difference and nothing else.
        "com.alightcreative.effects.boxblur"
        | "com.alightcreative.effects.boxblur2"
        | "com.alightcreative.effects.boxblur3"
        | "com.alightcreative.effects.fastboxblur" => EffectKind::GaussianBlur,
        _ => EffectKind::Unsupported,
    }
}

/// One resolved effect, with its parameters read out at a point in time. The
/// scene crate owns the XML; this is what a renderer actually needs.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum PixelEffect {
    GaussianBlur {
        strength: f32,
    },
    BrightnessContrast {
        brightness: f32,
        contrast: f32,
    },
    Posterize {
        steps: f32,
        offset: f32,
    },
    Invert {
        red: bool,
        green: bool,
        blue: bool,
    },
    RgbSep {
        strength: f32,
        angle: f32,
        center_channel: u32,
        mode: u32,
    },
    Vignette {
        scale: f32,
        roundness: f32,
        feather: f32,
        strength: f32,
        tint: f32,
        overlay: [f32; 3],
        punchout: bool,
    },
    Pixelate {
        size: f32,
        stretch: f32,
        vignette: f32,
        angle: f32,
        offset: [f32; 2],
        threshold: f32,
        saturation: f32,
        screen_space: bool,
    },
    Blend {
        mode: Blend,
    },
    BlendMultiply,
    HueShift {
        hue: f32,
    },
    ColorTemperature {
        /// Kelvin, already multiplied by the thousand the original scales by.
        temperature: f32,
        strength: f32,
    },
    ColorTint {
        hue: f32,
        amount: f32,
    },
    Exposure {
        exposure: f32,
        gamma: f32,
        offset: f32,
    },
    VibranceSaturation {
        vibrance: f32,
        saturation: f32,
    },
    RgbGamma {
        red: f32,
        green: f32,
        blue: f32,
    },
    HighlightShadow {
        highlights: f32,
        shadows: f32,
    },
    Threshold {
        threshold: f32,
        feather: f32,
        mode: u32,
        invert: bool,
    },
    Sharpen {
        strength: f32,
        radius: f32,
    },
    /// `a`: amount, mono switch, extremes switch, seed (already advanced by the
    /// host when the effect is not frozen); `b.xy`: canvas size in pixels.
    Noise {
        amount: f32,
        mono: bool,
        extremes: bool,
        seed: f32,
        pixels: [f32; 2],
    },
    /// `a`: smoothing, threshold, invert switch.
    FindEdges {
        smoothing: f32,
        threshold: f32,
        invert: bool,
        pixels: [f32; 2],
    },
    /// `a`: strength, angle degrees, offset; `b.xy`: the fold centre in layer
    /// coordinates (0..1 across the layer).
    Mirror {
        strength: f32,
        angle: f32,
        offset: f32,
        center: [f32; 2],
    },
    /// `a`: repeats, phase, angle degrees, mirror switch.
    Tile {
        scale: f32,
        phase: f32,
        angle: f32,
        mirror: bool,
    },
    /// `a`: strength (radians at the centre), radius (fraction of the layer).
    Swirl {
        strength: f32,
        radius: f32,
    },
    /// `a`: radius, amount, threshold; `b.xy`: canvas size in pixels.
    UnsharpMask {
        radius: f32,
        amount: f32,
        threshold: f32,
        pixels: [f32; 2],
    },
    /// `a`: threshold, feather, invert switch; `color.rgb`: the key.
    ChromaKey {
        threshold: f32,
        feather: f32,
        invert: bool,
        key: [f32; 3],
    },
    /// `lumakey` (version 1: one threshold, in `low`), `lumakey2` and
    /// `lumakey3` (a band from `low` to `high`).
    LumaKey {
        version: u8,
        low: f32,
        high: f32,
        feather: f32,
        invert: bool,
        weighted: bool,
    },
    /// `a`: angle degrees, radius fraction, centre x, centre y.
    SpinBlur {
        angle: f32,
        radius: f32,
        center: [f32; 2],
    },
    /// `a`: radius in px, alpha, hardness; `color.rgb`: tint; `b.xy`: canvas.
    Glow {
        radius: f32,
        alpha: f32,
        hardness: f32,
        tint: [f32; 3],
        pixels: [f32; 2],
    },
    /// `a`: sigma in px, offset x, offset y, alpha; `color.rgb`: tint.
    DropShadow {
        sigma: f32,
        offset: [f32; 2],
        alpha: f32,
        tint: [f32; 3],
        pixels: [f32; 2],
    },
    /// `a`: length fraction, angle degrees, alpha, fade; `b.x`: solidity;
    /// `color.rgb`: tint; `pixels`: canvas.
    LongShadow {
        length: f32,
        angle: f32,
        alpha: f32,
        fade: f32,
        solidity: f32,
        tint: [f32; 3],
        pixels: [f32; 2],
    },
    /// `a`: cell size px, radius fraction, feather, density; `color.rgb` ink,
    /// `b.rgb` background.
    Dots {
        scale: f32,
        radius: f32,
        feather: f32,
        density: f32,
        ink: [f32; 3],
        paper: [f32; 3],
    },
    /// `a`: amount, stretch, smoothing, angle; `color.rgb`: one square's
    /// colour; `b.x`: punchout switch; `pixels`: canvas.
    Checker {
        amount: f32,
        stretch: f32,
        smoothing: f32,
        angle: f32,
        color: [f32; 3],
        punchout: bool,
        pixels: [f32; 2],
    },
    /// `a`: strength, radius fraction, centre x, centre y (both in uv).
    PinchBulge {
        strength: f32,
        radius: f32,
        center: [f32; 2],
    },
    /// `a`: amount px, width fraction, angle degrees, phase; `color.rgb` ink;
    /// `b.x`: punchout; `pixels`: canvas.
    Stripes {
        amount: f32,
        width: f32,
        angle: f32,
        phase: f32,
        ink: [f32; 3],
        punchout: bool,
        smoothing: f32,
        pixels: [f32; 2],
    },
    /// `a`: spacing fraction, width fraction, smoothing, 0; `color.rgb` ink;
    /// `b.x`: punchout; `pixels`: canvas.
    Grid {
        spacing: f32,
        width: f32,
        smoothing: f32,
        ink: [f32; 3],
        punchout: bool,
        pixels: [f32; 2],
    },
    /// `a`: strength, radius fraction, centre x, centre y (uv).
    VortexBlur {
        strength: f32,
        radius: f32,
        center: [f32; 2],
    },
    /// `a`: brightness, contrast, saturation, hue degrees; `b.x`: vibrance.
    ColorAdj {
        brightness: f32,
        contrast: f32,
        saturation: f32,
        vibrance: f32,
        hue: f32,
    },
    /// `a.rgb`: highlight offsets; `b.rgb`: midtone offsets; `color.rgb`:
    /// shadow offsets; `color.a`: `fixLum`. Offsets are cr, mg, yb.
    ColorBalance {
        shadows: [f32; 3],
        midtones: [f32; 3],
        highlights: [f32; 3],
        fix_luminance: bool,
    },
    /// `color.rgb`: the tint; `a.x`: gamma.
    ColorHot {
        gamma: f32,
        tint: [f32; 3],
    },
    /// `color.rgb`: the colour to leave; `b.rgb`: the colour to paint;
    /// `a`: threshold, feather, alpha, lockLuminance.
    ReplaceColor {
        old: [f32; 3],
        new: [f32; 3],
        threshold: f32,
        feather: f32,
        alpha: f32,
        lock_luminance: bool,
    },
    /// `color.rgb`: the colour to keep; `a`: threshold, feather, saturation.
    SpotColor {
        keep: [f32; 3],
        threshold: f32,
        feather: f32,
        saturation: f32,
    },
    /// `color.rgb`: the flood; `a.x`: alpha.
    SolidColor {
        color: [f32; 3],
        alpha: f32,
    },
    /// `a`: y spacing, y amplitude, x spacing, x amplitude; `b`: phase, then
    /// canvas.
    WaveWarp {
        y_space: f32,
        y_amp: f32,
        x_space: f32,
        x_amp: f32,
        phase: f32,
        pixels: [f32; 2],
    },
    /// `a`: scale, intensity, octaves, offset x; `b`: offset y, stretch;
    /// `color.rgb` and `c.rgb` are the gradient's two ends.
    Clouds {
        scale: f32,
        intensity: f32,
        octaves: f32,
        offset: [f32; 2],
        stretch: f32,
        color1: [f32; 3],
        color2: [f32; 3],
    },
    /// `a`: zoom, speed, seconds, darkMatter; `b`: brightness, green, blue,
    /// strength; `tint`: the star colour.
    Starfield {
        zoom: f32,
        speed: f32,
        seconds: f32,
        dark_matter: f32,
        brightness: f32,
        green: f32,
        blue: f32,
        strength: f32,
        tint: [f32; 3],
    },
    /// `a`: scale, phase, line width, density; `seed`; `cells`, `lines`.
    Voronoi {
        scale: f32,
        phase: f32,
        line_width: f32,
        density: f32,
        seed: f32,
        cells: [f32; 3],
        lines: [f32; 3],
    },
    /// `a`: point count, ray width, angle degrees, alpha.
    RadialRays {
        points: f32,
        width: f32,
        angle: f32,
        alpha: f32,
        tint: [f32; 3],
    },
    /// `a`: angle degrees, axis degrees (0 turns about the upright axis, 90
    /// about the level one), crop, distance. `b`: pivot, percent of the box.
    Flip {
        angle: f32,
        axis: f32,
        crop: f32,
        distance: f32,
        pivot: [f32; 2],
    },
    /// `a`: strength, radius, centre x, centre y.
    Squeeze {
        strength: f32,
        radius: f32,
        center: [f32; 2],
    },
    /// `a`: scale, angle degrees, 0, 0.
    Stretch {
        scale: f32,
        angle: f32,
    },
    /// `a`: angle degrees, scale, repeat, 0; `b`: centre x, centre y.
    Polar {
        angle: f32,
        scale: f32,
        repeat: f32,
        center: [f32; 2],
    },
    /// `a`: strength, radius fraction, centre x, centre y.
    LensBlur {
        strength: f32,
        radius: f32,
        center: [f32; 2],
    },
    /// `a`: radius px, alpha, threshold, 0; `color.rgb`: tint; `b.xy`: canvas.
    DarkGlow {
        radius: f32,
        alpha: f32,
        threshold: f32,
        tint: [f32; 3],
        pixels: [f32; 2],
    },
    /// `a`: radius px, alpha, hardness, 0; `color.rgb`: tint; `b.xy`: canvas.
    InnerGlow {
        radius: f32,
        alpha: f32,
        hardness: f32,
        tint: [f32; 3],
        pixels: [f32; 2],
    },
    /// `a`: angle, scale, alpha, type; `b.xy`: offset; `color.rgb`/`c.rgb`
    /// are the gradient's ends.
    GradientOverlay {
        angle: f32,
        scale: f32,
        alpha: f32,
        radial: bool,
        offset: [f32; 2],
        ends: [[f32; 3]; 2],
    },
    /// The four corners, and the overlay's alpha.
    FourColorGradient {
        corners: [[f32; 3]; 4],
        alpha: f32,
    },
    /// `a`: rotation degrees, cell px, stretch, angle; `b`: offset, strength,
    /// seed; `pixels`: canvas.
    TileRotate {
        rotation: f32,
        cell: f32,
        stretch: f32,
        angle: f32,
        offset: f32,
        strength: f32,
        seed: f32,
        pixels: [f32; 2],
    },
    /// `a`: cell px, stretch, angle, strength; `seed`; `pixels`: canvas.
    TileShift {
        cell: f32,
        stretch: f32,
        angle: f32,
        strength: f32,
        seed: f32,
        pixels: [f32; 2],
    },
    /// `a`: frequency, strength, phase, radius; `b`: feather, centre;
    /// `pixels`: canvas.
    CircularRipple {
        frequency: f32,
        strength: f32,
        phase: f32,
        radius: f32,
        feather: f32,
        center: [f32; 2],
        pixels: [f32; 2],
    },
    /// `a`: amount, cell px, stretch, fade; `seed`; `pixels`: canvas.
    CheckerDissolve {
        amount: f32,
        cell: f32,
        stretch: f32,
        fade: f32,
        seed: f32,
        pixels: [f32; 2],
    },
    /// `levels` for the quantiser; `outline` is the colour the edges take.
    Cartoon {
        levels: f32,
        outline: [f32; 3],
    },
    /// `scale`, `intensity`, `octaves`, `evolution`, `stretch`, `offset_y`,
    /// and the gradient's two ends.
    Ridges {
        scale: f32,
        intensity: f32,
        octaves: f32,
        evolution: f32,
        stretch: f32,
        offset_y: f32,
        color1: [f32; 3],
        color2: [f32; 3],
    },
    /// `size`, `feather`, `alpha`, `brightness`, `count`, `seed`, `tint`.
    SimpleStars {
        size: f32,
        feather: f32,
        alpha: f32,
        brightness: f32,
        count: f32,
        seed: f32,
        tint: [f32; 3],
    },
    /// `strength`, `angle`, `alpha`, `bias`, `pixels`.
    Streaks {
        strength: f32,
        angle: f32,
        alpha: f32,
        bias: f32,
        pixels: [f32; 2],
    },
    /// `scale`, `intensity`, `octaves`, `evolution`, `stretch`, `seed`,
    /// `seconds`, and the two colours.
    Turbulence {
        scale: f32,
        intensity: f32,
        octaves: f32,
        evolution: f32,
        stretch: f32,
        seed: f32,
        seconds: f32,
        color1: [f32; 3],
        color2: [f32; 3],
    },
    /// `gain`, `lacunarity`, `amp`, `freq`, `speed`, `luma`, `seconds`.
    FractalWarp {
        gain: f32,
        lacunarity: f32,
        amp: f32,
        freq: f32,
        speed: f32,
        luma: f32,
        seconds: f32,
    },
    /// `amount`, `from_centre`, `invert`.
    DisplaceMap {
        amount: [f32; 2],
        from_centre: bool,
        invert: bool,
    },
    /// `mode` 0 bend, 1 curl, 2 spherize; `amount`, `radius`, `centre` in uv.
    Warp {
        mode: f32,
        amount: f32,
        radius: f32,
        centre: [f32; 2],
    },
    /// `radius` in uv, `iterations`, `pixels`.
    Feather {
        radius: f32,
        iterations: f32,
        pixels: [f32; 2],
    },
    /// `radius` in uv and the canvas size, as `Feather`.
    InnerBlur {
        radius: f32,
        iterations: f32,
        pixels: [f32; 2],
    },
    /// `radius`, `channel` (0 luma, 1 max, 2 alpha), `pixels`.
    MaskBlur {
        radius: f32,
        channel: f32,
        pixels: [f32; 2],
    },
    /// `choke` px, `feather`, `invert`.
    MatteChoke {
        choke: f32,
        feather: f32,
        invert: bool,
        pixels: [f32; 2],
    },
    /// `alpha`, `punchout`, `colour`.
    SolidMatte {
        alpha: f32,
        punchout: bool,
        color: [f32; 4],
    },
    /// The matte kept where it differs from the composite behind it.
    DifferenceMatte,
    /// `depth`, `phase`, `fog`, `centre`, `fog amount`, `fog colour`.
    Tunnel {
        depth: f32,
        phase: f32,
        fog: f32,
        centre: [f32; 2],
        fog_color: [f32; 3],
    },
    /// `strength`, `intensity`, `threshold`, `centre`, `quality`, `tint`.
    Rays {
        strength: f32,
        intensity: f32,
        threshold: f32,
        centre: [f32; 2],
        quality: f32,
        tint: [f32; 3],
    },
    /// `start`, `end`, `intensity`, `glow`, `core`, `alpha`, `evolution`,
    /// `seed`, `count`, and the three colours.
    Lightning {
        start: [f32; 2],
        end: [f32; 2],
        intensity: f32,
        glow: f32,
        core: f32,
        alpha: f32,
        evolution: f32,
        seed: f32,
        count: f32,
        color1: [f32; 3],
        color2: [f32; 3],
    },
    /// `progress`, `radius`, `angle`, `alpha`, `back alpha`, `shine`,
    /// `shadow`, `back colour`.
    PageCurl {
        progress: f32,
        radius: f32,
        angle: f32,
        alpha: f32,
        back_alpha: f32,
        shine: f32,
        shadow: f32,
        back_color: [f32; 3],
    },
    /// `size`, `stretch`, `line_width`, `feather`, `angle`, `seed`,
    /// `mode`, and the three colours.
    HexArray {
        size: f32,
        stretch: f32,
        line_width: f32,
        feather: f32,
        angle: f32,
        seed: f32,
        mode: f32,
        color1: [f32; 3],
        color2: [f32; 3],
        color3: [f32; 3],
    },
    /// `mode` 0 tile, 1 rotate, 2 shift; `size`, `rotate`, `strength`,
    /// `angle`, `seed`.
    HexWarp {
        mode: f32,
        size: f32,
        rotate: f32,
        strength: f32,
        angle: f32,
        seed: f32,
    },
    /// `size`, `stretch`, `amount`, `overshoot`, `mono`, `extremes`, `offset`.
    BlockNoise {
        size: f32,
        stretch: f32,
        amount: f32,
        overshoot: f32,
        mono: bool,
        extremes: bool,
        offset: [f32; 2],
    },
    /// `strength`, `grain`, `scale`, `burn`, `seed`, `tint`.
    Grunge {
        strength: f32,
        grain: f32,
        scale: f32,
        burn: f32,
        seed: f32,
        tint: [f32; 3],
    },
    /// `strength`, `intensity`, `threshold`, `alpha`, `tint`.
    LightGlow {
        strength: f32,
        intensity: f32,
        threshold: f32,
        alpha: f32,
        tint: [f32; 3],
    },
    /// `smoothing`, `threshold`, `invert`, `strength`, `spread`,
    /// `brightness`, `tint`, and the pixel size the edge is measured over.
    EdgeGlow {
        smoothing: f32,
        threshold: f32,
        invert: bool,
        strength: f32,
        spread: f32,
        brightness: f32,
        tint: [f32; 3],
        pixel: f32,
    },
    /// `strength`, `scale`, `evolution`, `canvas width`.
    RoughenEdges {
        strength: f32,
        scale: f32,
        evolution: [f32; 2],
        canvas: f32,
    },
    /// `thickness`, `feather`, `alpha`, `colour`, `canvas width`.
    MatteFringe {
        thickness: f32,
        feather: f32,
        alpha: f32,
        color: [f32; 3],
        canvas: f32,
    },
    /// `start`, `end`, `angle`, `feather`, `reverse`.
    Wipe {
        start: f32,
        end: f32,
        angle: f32,
        feather: f32,
        reverse: bool,
    },
    /// `progress`, `offset`, `direction`, `feather`, `centre`, `reverse`.
    RadialWipe {
        progress: f32,
        offset: f32,
        direction: f32,
        feather: f32,
        centre: [f32; 2],
        reverse: bool,
    },
    /// `strength`, `aberration`, `centre`.
    ChromaticZoom {
        strength: f32,
        aberration: f32,
        centre: [f32; 2],
    },
    /// `strength`, `radius`, `aberration`, `centre`.
    ChromaticVortex {
        strength: f32,
        radius: f32,
        aberration: f32,
        centre: [f32; 2],
    },
    /// `scale`, `sample`.
    MagnifyBg {
        scale: f32,
        sample: f32,
    },
    /// `size`, `alpha`, `softness`, `light`, `colour`.
    RadialShadow {
        size: f32,
        alpha: f32,
        softness: f32,
        light: [f32; 2],
        color: [f32; 3],
    },
    /// `diff`: the difference blend, as a colour effect.
    Diff,
    /// `dist`, `scale`.
    VrPlayer {
        dist: f32,
        scale: f32,
    },
    /// `dist`, `flatten`.
    VrCombined {
        dist: f32,
        flatten: bool,
    },
    /// `scale`, `angle`, `offset`, `alpha`, `tint`.
    Transform {
        scale: f32,
        angle: f32,
        offset: [f32; 2],
        alpha: f32,
        tint: [f32; 3],
    },
    /// `height`, `intensity`, `ambient`, `spec`, `light`, `depth`, `tint`.
    Bumpmap {
        height: f32,
        intensity: f32,
        ambient: f32,
        spec: f32,
        light: [f32; 3],
        depth: f32,
        tint: [f32; 3],
    },
    /// `phase`, `smoothing`, `angle`, `tint`, `frequency`, `amplitude`,
    /// `offset`, `width`, `punchout`, `tint_color`.
    Ribbon {
        phase: f32,
        smoothing: f32,
        angle: f32,
        tint: f32,
        frequency: f32,
        amplitude: f32,
        offset: f32,
        width: f32,
        punchout: bool,
        tint_color: [f32; 3],
    },
    /// `amount`, `height`, `thickness`, `invert`, `phase`, two ends.
    ContourStrips {
        amount: f32,
        height: f32,
        thickness: f32,
        invert: bool,
        phase: f32,
        ends: [[f32; 3]; 2],
    },
    /// `frequency`, `strength`, `evolution`, two ends.
    ElectricEdges {
        frequency: f32,
        strength: f32,
        evolution: f32,
        ends: [[f32; 3]; 2],
    },
    /// `octaves`, `depth`, `seed`, `fill`, `drift`, two colours.
    VolumetricClouds {
        octaves: f32,
        depth: f32,
        seed: f32,
        fill: f32,
        drift: [f32; 2],
        colors: [[f32; 3]; 2],
    },
    /// `amount`, `steps`, `angle`, `evolution`, `falloff`, four colours.
    Ominodiff {
        amount: f32,
        steps: f32,
        angle: f32,
        evolution: f32,
        falloff: f32,
        colors: [[f32; 3]; 4],
    },
    /// `radius`, `dx`, `dy`, `alpha`, `canvas`, `color`.
    SoftShadow {
        radius: f32,
        dx: f32,
        dy: f32,
        alpha: f32,
        canvas: [f32; 2],
        color: [f32; 4],
    },
    /// `amount`, `strength`, `angle`, `phase`.
    HalftoneDotsCmyk {
        amount: f32,
        strength: f32,
        angle: f32,
        phase: f32,
    },
    /// `amount`, `strength`, `angle`, `phase`, two inks.
    HalftoneLines {
        amount: f32,
        strength: f32,
        angle: f32,
        phase: f32,
        inks: [[f32; 3]; 2],
    },
    /// `intensity`, `evolution`, `scale`, `direction`.
    WarpBlur {
        intensity: f32,
        evolution: f32,
        scale: f32,
        direction: f32,
    },
    /// `width`, `offset`, `alpha`, `fill`, `reverse`, two ends.
    ContourGrad {
        width: f32,
        offset: f32,
        alpha: f32,
        fill: f32,
        reverse: bool,
        ends: [[f32; 3]; 2],
    },
    /// `radius` uv, `refract`, `spec`, `fill`, `light`, `shine`, `canvas`,
    /// `tint`, `body`.
    Glass {
        radius: f32,
        refract: f32,
        spec: f32,
        fill: f32,
        light: f32,
        shine: f32,
        canvas: [f32; 2],
        tint: [f32; 3],
        body: [f32; 3],
    },
    /// `strength`, `key`.
    SpillCleanup {
        strength: f32,
        key: [f32; 3],
    },
    /// `position` uv, `radius`, `brightness`, `shine`, `points`, `alpha`,
    /// `canvas`, `color`.
    LensFlare {
        position: [f32; 2],
        radius: f32,
        brightness: f32,
        shine: f32,
        points: f32,
        alpha: f32,
        canvas: [f32; 2],
        color: [f32; 3],
    },
    /// `start` uv, `end` uv, `spread`, `glow`, `halo`, `progress`, `jitter`,
    /// `canvas`, `inner`, `outer`, `edge`.
    EnergyBeam {
        start: [f32; 2],
        end: [f32; 2],
        spread: f32,
        glow: f32,
        halo: f32,
        progress: f32,
        jitter: f32,
        canvas: [f32; 2],
        inner: [f32; 3],
        outer: [f32; 3],
        edge: [f32; 3],
    },
    /// `size`, `angle`, `size_variance`, `fade`, `layers`, `alpha`, `seed`,
    /// `canvas`, three colours.
    ShapeField {
        size: f32,
        angle: f32,
        size_variance: f32,
        fade: f32,
        layers: f32,
        alpha: f32,
        seed: f32,
        canvas: [f32; 2],
        colors: [[f32; 3]; 3],
    },
    /// `red`, `green`, `blue`, `alpha` selectors.
    ChannelMap {
        red: f32,
        green: f32,
        blue: f32,
        alpha: f32,
    },
    /// The same slots, read off the hsv conversion.
    HsvChannelMap {
        hue: f32,
        sat: f32,
        val: f32,
        alpha: f32,
    },
    /// `clip_low`, `clip_high`, `gamma`, `invert`, `colour`.
    LumaStamper {
        clip_low: f32,
        clip_high: f32,
        gamma: f32,
        invert: bool,
        color: [f32; 3],
    },
    /// `offset`, `gamma`, and the three rows of the matrix.
    RgbMixer {
        offset: f32,
        gamma: f32,
        rows: [[f32; 3]; 3],
    },
    /// `phase`, `repeat`, `alpha`, `squeeze`, `reverse`, three anchors.
    SpectralMap {
        phase: f32,
        repeat: f32,
        alpha: f32,
        squeeze: f32,
        reverse: bool,
        colors: [[f32; 3]; 3],
    },
    /// `keys` (rgb, on), `thresholds`, `show_mask`.
    ChromaKeyAdv {
        keys: [[f32; 3]; 3],
        active: [bool; 3],
        thresholds: [f32; 3],
        show_mask: bool,
    },
    /// `strength`, `feather`, `alpha`, `brightness`, `tint`, `tint_colour`.
    FillBehind {
        strength: f32,
        feather: f32,
        alpha: f32,
        brightness: f32,
        tint: f32,
        tint_color: [f32; 3],
    },
    /// `shape` is the index the shader's distance field switches on; the rest
    /// is where it sits, how big it is, and how the layer wraps it.
    Shape3D {
        shape: f32,
        rotation: [f32; 3],
        size: [f32; 3],
        centre: [f32; 3],
        distance: f32,
        repeat: [f32; 2],
        twirl: f32,
        crop: bool,
        light: [f32; 3],
        light_intensity: f32,
        ambient: f32,
        light_color: [f32; 3],
    },
    /// `offset`, `alpha`, `fade`, `width`, `pixels`, `color`.
    Contour {
        offset: f32,
        alpha: f32,
        fade: f32,
        width: f32,
        pixels: [f32; 2],
        color: [f32; 3],
    },
    /// `gain`, `lacunarity`, `amp`, `freq`, `speed`, `luma`, `seconds`.
    Irridescence {
        gain: f32,
        lacunarity: f32,
        amp: f32,
        freq: f32,
        speed: f32,
        luma: f32,
        seconds: f32,
    },
    /// `a`: intensity, scale, evolution (seconds), octaves; `b.x`: stretch.
    TurbulentDisplace {
        intensity: f32,
        scale: f32,
        evolution: f32,
        octaves: f32,
        stretch: f32,
    },
    /// `a`: block size in px, phase x, phase y, 0; `b.xy`: canvas.
    Mosaic {
        size: f32,
        phase: [f32; 2],
        pixels: [f32; 2],
    },
    /// `a`: radius in px; `pixels`: canvas.
    Outline {
        radius: f32,
        pixels: [f32; 2],
    },
    /// `a.rgb`: lift; `b.rgb`: gain; `color.rgb`: gamma.
    ColorTune {
        lift: [f32; 3],
        gain: [f32; 3],
        gamma: [f32; 3],
    },
    /// `a`: cell size, strength, angle degrees, phase; `color.rgb` and `b.rgb`
    /// are the two inks.
    HalftoneDots {
        cell: f32,
        strength: f32,
        angle: f32,
        phase: f32,
        ink: [f32; 3],
        paper: [f32; 3],
    },
    Kaleidoscope {
        segments: f32,
        /// In the original's -1000..1000 layer coordinates.
        center: [f32; 2],
        offset_angle: f32,
        mirror: bool,
    },
    Offset {
        /// In the original's -1000..1000 layer coordinates.
        offset: [f32; 2],
        feather: f32,
        mask: bool,
    },
    /// `fill`: 0 keeps only the backdrop, 1 keeps only the layer.
    Lift {
        fill: f32,
    },
    /// One frame of travel in UV at any point of the picture:
    /// `(motion_x · (u, v, 1), motion_y · (u, v, 1))`. A field rather than one
    /// offset, so that moving, zooming and spinning all blur in the same pass.
    /// All zeroes is a pass-through, which is what a still layer gets.
    MotionBlur {
        motion_x: [f32; 3],
        motion_y: [f32; 3],
    },
    Pixelate2 {
        size: f32,
        /// Per-axis cell multiplier, as the newer effect stores it.
        stretch: [f32; 2],
        vignette: f32,
        angle: f32,
        offset: [f32; 2],
        threshold: f32,
        saturation: f32,
        screen_space: bool,
    },
    PaletteMap {
        /// The original's palette selector value.
        palette: u32,
        amount: f32,
    },
    GradientMap {
        from: [f32; 3],
        to: [f32; 3],
    },
    Dissolve {
        amount: f32,
        seed: f32,
    },
    DirectionalBlur {
        strength: f32,
        /// Degrees, as the preset stores it.
        angle: f32,
    },
    ZoomBlur {
        strength: f32,
        /// In the original's -500..500 layer units.
        center: [f32; 2],
        adaptive: bool,
    },
}

/// True when the effect needs to read the composite underneath the layer. The
/// renderer uses this to decide whether uploading the canvas is worth it.
pub fn needs_backdrop(effect: &PixelEffect) -> bool {
    matches!(
        effect,
        PixelEffect::Blend { .. } | PixelEffect::BlendMultiply | PixelEffect::Lift { .. }
    )
}

fn flag(on: bool) -> f32 {
    if on {
        1.0
    } else {
        0.0
    }
}

/// Runs a single effect on `input`. `layer` is where the layer sits on the
/// canvas, which the effects that measure from the layer's centre need.
pub fn apply_one(
    gpu: &Gpu,
    input: &Texture,
    effect: &PixelEffect,
    layer: LayerBox,
    comp: Option<&Texture>,
) -> Texture {
    match *effect {
        PixelEffect::GaussianBlur { strength } => gaussian_blur(gpu, input, strength),
        PixelEffect::BrightnessContrast {
            brightness,
            contrast,
        } => apply_color(
            gpu,
            input,
            ColorKind::BrightnessContrast,
            ColorParams::new([brightness, contrast, 0.0, 0.0]),
            comp,
        ),
        PixelEffect::Posterize { steps, offset } => apply_color(
            gpu,
            input,
            ColorKind::Posterize,
            ColorParams::new([steps, offset, 0.0, 0.0]),
            comp,
        ),
        PixelEffect::Invert { red, green, blue } => apply_color(
            gpu,
            input,
            ColorKind::Invert,
            ColorParams::new([flag(red), flag(green), flag(blue), 0.0]),
            comp,
        ),
        PixelEffect::RgbSep {
            strength,
            angle,
            center_channel,
            mode,
        } => apply_color(
            gpu,
            input,
            ColorKind::RgbSep,
            ColorParams::new([strength, angle, center_channel as f32, mode as f32]),
            comp,
        ),
        PixelEffect::Vignette {
            scale,
            roundness,
            feather,
            strength,
            tint,
            overlay,
            punchout,
        } => apply_color(
            gpu,
            input,
            ColorKind::Vignette,
            ColorParams::new([scale, roundness, feather, strength])
                .with_b([tint, 0.0, 0.0, 0.0])
                .with_color([overlay[0], overlay[1], overlay[2], flag(punchout)])
                .with_layer(layer),
            comp,
        ),
        PixelEffect::Pixelate {
            size,
            stretch,
            vignette,
            angle,
            offset,
            threshold,
            saturation,
            screen_space,
        } => apply_color(
            gpu,
            input,
            ColorKind::Pixelate,
            ColorParams::new([size, stretch, vignette, angle])
                .with_b([offset[0], offset[1], threshold, saturation])
                .with_color([0.0, 0.0, 0.0, flag(screen_space)])
                .with_layer(layer),
            comp,
        ),
        PixelEffect::Blend { mode } => apply_color(
            gpu,
            input,
            ColorKind::Blend,
            ColorParams::new([mode.code() as f32, 0.0, 0.0, 0.0]),
            comp,
        ),
        PixelEffect::BlendMultiply => apply_color(
            gpu,
            input,
            ColorKind::BlendMultiply,
            ColorParams::new([0.0; 4]),
            comp,
        ),
        PixelEffect::HueShift { hue } => apply_color(
            gpu,
            input,
            ColorKind::HueShift,
            ColorParams::new([hue, 0.0, 0.0, 0.0]),
            comp,
        ),
        PixelEffect::ColorTemperature {
            temperature,
            strength,
        } => apply_color(
            gpu,
            input,
            ColorKind::ColorTemperature,
            ColorParams::new([temperature / 1000.0, strength, 0.0, 0.0]),
            comp,
        ),
        PixelEffect::ColorTint { hue, amount } => apply_color(
            gpu,
            input,
            ColorKind::ColorTint,
            ColorParams::new([hue, amount, 0.0, 0.0]),
            comp,
        ),
        PixelEffect::Exposure {
            exposure,
            gamma,
            offset,
        } => apply_color(
            gpu,
            input,
            ColorKind::Exposure,
            ColorParams::new([exposure, gamma, offset, 0.0]),
            comp,
        ),
        PixelEffect::VibranceSaturation {
            vibrance,
            saturation,
        } => apply_color(
            gpu,
            input,
            ColorKind::VibranceSaturation,
            ColorParams::new([vibrance, saturation, 0.0, 0.0]),
            comp,
        ),
        PixelEffect::RgbGamma { red, green, blue } => apply_color(
            gpu,
            input,
            ColorKind::RgbGamma,
            ColorParams::new([red, green, blue, 0.0]),
            comp,
        ),
        PixelEffect::HighlightShadow {
            highlights,
            shadows,
        } => apply_color(
            gpu,
            input,
            ColorKind::HighlightShadow,
            ColorParams::new([highlights, shadows, 0.0, 0.0]),
            comp,
        ),
        PixelEffect::Threshold {
            threshold,
            feather,
            mode,
            invert,
        } => apply_color(
            gpu,
            input,
            ColorKind::Threshold,
            ColorParams::new([threshold, feather, mode as f32, 0.0]).with_color([
                0.0,
                0.0,
                0.0,
                flag(invert),
            ]),
            comp,
        ),
        PixelEffect::Sharpen { strength, radius } => apply_color(
            gpu,
            input,
            ColorKind::Sharpen,
            ColorParams::new([strength, radius, 0.0, 0.0]),
            comp,
        ),
        PixelEffect::Noise {
            amount,
            mono,
            extremes,
            seed,
            pixels,
        } => apply_color(
            gpu,
            input,
            ColorKind::Noise,
            ColorParams::new([amount, flag(mono), flag(extremes), seed])
                .with_b([pixels[0], pixels[1], 0.0, 0.0]),
            comp,
        ),
        PixelEffect::FindEdges {
            smoothing,
            threshold,
            invert,
            pixels,
        } => apply_color(
            gpu,
            input,
            ColorKind::FindEdges,
            ColorParams::new([smoothing, threshold, flag(invert), 0.0])
                .with_b([pixels[0], pixels[1], 0.0, 0.0]),
            comp,
        ),
        PixelEffect::Mirror {
            strength,
            angle,
            offset,
            center,
        } => apply_color(
            gpu,
            input,
            ColorKind::Mirror,
            ColorParams::new([strength, angle, offset, 0.0])
                .with_b([center[0], center[1], 0.0, 0.0])
                .with_layer(layer),
            comp,
        ),
        PixelEffect::Tile {
            scale,
            phase,
            angle,
            mirror,
        } => apply_color(
            gpu,
            input,
            ColorKind::Tile,
            ColorParams::new([scale, phase, angle, flag(mirror)]),
            comp,
        ),
        PixelEffect::Swirl { strength, radius } => apply_color(
            gpu,
            input,
            ColorKind::Swirl,
            ColorParams::new([strength, radius, 0.0, 0.0]).with_layer(layer),
            comp,
        ),
        PixelEffect::UnsharpMask {
            radius,
            amount,
            threshold,
            pixels,
        } => apply_color(
            gpu,
            input,
            ColorKind::UnsharpMask,
            ColorParams::new([radius, amount, threshold, 0.0])
                .with_b([pixels[0], pixels[1], 0.0, 0.0]),
            comp,
        ),
        PixelEffect::ChromaKey {
            threshold,
            feather,
            invert,
            key,
        } => apply_color(
            gpu,
            input,
            ColorKind::ChromaKey,
            ColorParams::new([threshold, feather, flag(invert), 0.0])
                .with_color([key[0], key[1], key[2], 0.0]),
            comp,
        ),
        PixelEffect::LumaKey {
            version,
            low,
            high,
            feather,
            invert,
            weighted,
        } => apply_color(
            gpu,
            input,
            ColorKind::LumaKey,
            ColorParams::new([low, high, feather, flag(invert)]).with_b([
                flag(weighted),
                f32::from(version),
                0.0,
                0.0,
            ]),
            comp,
        ),
        PixelEffect::HalftoneDots {
            cell,
            strength,
            angle,
            phase,
            ink,
            paper,
        } => apply_color(
            gpu,
            input,
            ColorKind::HalftoneDots,
            ColorParams::new([cell, strength, angle, phase])
                .with_b([paper[0], paper[1], paper[2], 0.0])
                .with_color([ink[0], ink[1], ink[2], 0.0])
                .with_layer(layer),
            comp,
        ),
        PixelEffect::VrPlayer { dist, scale } => apply_color(
            gpu,
            input,
            ColorKind::VrPlayer,
            ColorParams::new([dist, scale, 0.0, 0.0]),
            comp,
        ),
        PixelEffect::VrCombined { dist, flatten } => apply_color(
            gpu,
            input,
            ColorKind::VrCombined,
            ColorParams::new([dist, 0.0, 0.0, 0.0]).with_b([
                if flatten { 1.0 } else { 0.0 },
                0.0,
                0.0,
                0.0,
            ]),
            comp,
        ),
        PixelEffect::Transform {
            scale,
            angle,
            offset,
            alpha,
            tint,
        } => apply_color(
            gpu,
            input,
            ColorKind::Transform,
            // a: scale, angle, offset; b: alpha, fill, maskToLayer.
            ColorParams::new([scale, angle, offset[0], offset[1]])
                .with_b([alpha, 0.0, 1.0, 0.0])
                .with_color([tint[0], tint[1], tint[2], 0.0]),
            comp,
        ),
        PixelEffect::Bumpmap {
            height,
            intensity,
            ambient,
            spec,
            light,
            depth,
            tint,
        } => apply_color(
            gpu,
            input,
            ColorKind::Bumpmap,
            ColorParams::new([height, intensity, ambient, spec])
                .with_b([light[0], light[1], depth, 0.0])
                .with_color([tint[0], tint[1], tint[2], 0.0]),
            comp,
        ),
        PixelEffect::Ribbon {
            phase,
            smoothing,
            angle,
            tint,
            frequency,
            amplitude,
            offset,
            width,
            punchout,
            tint_color,
        } => apply_color(
            gpu,
            input,
            ColorKind::Ribbon,
            ColorParams::new([phase, smoothing, angle, tint])
                .with_b([frequency, amplitude, offset, width])
                .with_c([tint_color[0], tint_color[1], tint_color[2], 0.0])
                .with_d([if punchout { 1.0 } else { 0.0 }, 0.0, 0.0, 0.0])
                .with_color([tint_color[0], tint_color[1], tint_color[2], 0.0]),
            comp,
        ),
        PixelEffect::ContourStrips {
            amount,
            height,
            thickness,
            invert,
            phase,
            ends,
        } => apply_color(
            gpu,
            input,
            ColorKind::ContourStrips,
            ColorParams::new([amount, height, thickness, if invert { 1.0 } else { 0.0 }])
                .with_b([phase, 0.0, 0.0, 0.0])
                .with_color([ends[0][0], ends[0][1], ends[0][2], 0.0])
                .with_c([ends[1][0], ends[1][1], ends[1][2], 0.0]),
            comp,
        ),
        PixelEffect::ElectricEdges {
            frequency,
            strength,
            evolution,
            ends,
        } => apply_color(
            gpu,
            input,
            ColorKind::ElectricEdges,
            ColorParams::new([frequency, strength, 0.0, 0.0])
                .with_b([evolution, 0.0, 0.0, 0.0])
                .with_color([ends[0][0], ends[0][1], ends[0][2], 0.0])
                .with_c([ends[1][0], ends[1][1], ends[1][2], 0.0]),
            comp,
        ),
        PixelEffect::VolumetricClouds {
            octaves,
            depth,
            seed,
            fill,
            drift,
            colors,
        } => apply_color(
            gpu,
            input,
            ColorKind::VolumetricClouds,
            ColorParams::new([octaves, depth, seed, fill])
                .with_b([0.0, 0.0, drift[0], drift[1]])
                .with_color([colors[0][0], colors[0][1], colors[0][2], 0.0])
                .with_c([colors[1][0], colors[1][1], colors[1][2], 0.0]),
            comp,
        ),
        PixelEffect::Ominodiff {
            amount,
            steps,
            angle,
            evolution,
            falloff,
            colors,
        } => apply_color(
            gpu,
            input,
            ColorKind::Ominodiff,
            ColorParams::new([amount, steps, 0.0, angle])
                .with_b([0.0, evolution, falloff, 0.0])
                .with_color([colors[0][0], colors[0][1], colors[0][2], 0.0])
                .with_c([colors[1][0], colors[1][1], colors[1][2], 0.0])
                .with_d([colors[2][0], colors[2][1], colors[2][2], 0.0])
                .with_e([colors[3][0], colors[3][1], colors[3][2], 0.0]),
            comp,
        ),
        PixelEffect::SoftShadow {
            radius,
            dx,
            dy,
            alpha,
            canvas,
            color,
        } => apply_color(
            gpu,
            input,
            ColorKind::Shadow,
            ColorParams::new([radius, dx, dy, alpha])
                .with_b([canvas[0], canvas[1], 0.0, 0.0])
                .with_color(color),
            comp,
        ),
        PixelEffect::HalftoneDotsCmyk {
            amount,
            strength,
            angle,
            phase,
        } => apply_color(
            gpu,
            input,
            ColorKind::HalftoneDotsCmyk,
            ColorParams::new([amount, strength, angle, phase]),
            comp,
        ),
        PixelEffect::HalftoneLines {
            amount,
            strength,
            angle,
            phase,
            inks,
        } => apply_color(
            gpu,
            input,
            ColorKind::HalftoneLines,
            ColorParams::new([amount, strength, angle, phase])
                .with_color([inks[0][0], inks[0][1], inks[0][2], 0.0])
                .with_c([inks[1][0], inks[1][1], inks[1][2], 0.0]),
            comp,
        ),
        PixelEffect::WarpBlur {
            intensity,
            evolution,
            scale,
            direction,
        } => apply_color(
            gpu,
            input,
            ColorKind::WarpBlur,
            ColorParams::new([intensity, evolution, scale, 0.0]).with_b([direction, 0.0, 0.0, 0.0]),
            comp,
        ),
        PixelEffect::ContourGrad {
            width,
            offset,
            alpha,
            fill,
            reverse,
            ends,
        } => apply_color(
            gpu,
            input,
            ColorKind::ContourGrad,
            ColorParams::new([width, offset, alpha, fill])
                .with_b([if reverse { 1.0 } else { 0.0 }, 0.0, 0.0, 0.0])
                .with_color([ends[0][0], ends[0][1], ends[0][2], 0.0])
                .with_c([ends[1][0], ends[1][1], ends[1][2], 0.0]),
            comp,
        ),
        PixelEffect::Diff => apply_color(gpu, input, ColorKind::Diff, ColorParams::default(), comp),
        PixelEffect::Glass {
            radius,
            refract,
            spec,
            fill,
            light,
            shine,
            canvas,
            tint,
            body,
        } => apply_color(
            gpu,
            input,
            ColorKind::Glass,
            ColorParams::new([radius, refract, spec, fill])
                .with_b([light, shine, canvas[0], canvas[1]])
                .with_color([tint[0], tint[1], tint[2], 0.0])
                .with_c([body[0], body[1], body[2], 0.0]),
            comp,
        ),
        PixelEffect::SpillCleanup { strength, key } => apply_color(
            gpu,
            input,
            ColorKind::SpillCleanup,
            ColorParams::new([strength, 0.0, 0.0, 0.0]).with_color([key[0], key[1], key[2], 0.0]),
            comp,
        ),
        PixelEffect::LensFlare {
            position,
            radius,
            brightness,
            shine,
            points,
            alpha,
            canvas,
            color,
        } => apply_color(
            gpu,
            input,
            ColorKind::LensFlare,
            ColorParams::new([position[0], position[1], radius, brightness])
                .with_b([shine, points, alpha, 0.0])
                .with_color([color[0], color[1], color[2], 0.0])
                .with_c([canvas[0], canvas[1], 0.0, 0.0]),
            comp,
        ),
        PixelEffect::EnergyBeam {
            start,
            end,
            spread,
            glow,
            halo,
            progress,
            jitter,
            canvas,
            inner,
            outer,
            edge,
        } => apply_color(
            gpu,
            input,
            ColorKind::EnergyBeam,
            ColorParams::new([start[0], start[1], end[0], end[1]])
                .with_b([spread, glow, halo, progress])
                .with_c([canvas[0], canvas[1], 0.0, jitter])
                .with_color([inner[0], inner[1], inner[2], 0.0])
                .with_d([outer[0], outer[1], outer[2], 0.0])
                .with_e([edge[0], edge[1], edge[2], 0.0]),
            comp,
        ),
        PixelEffect::ShapeField {
            size,
            angle,
            size_variance,
            fade,
            layers,
            alpha,
            seed,
            canvas,
            colors,
        } => apply_color(
            gpu,
            input,
            ColorKind::ShapeField,
            ColorParams::new([size, angle, size_variance, fade])
                .with_b([layers, alpha, seed, 0.0])
                .with_c([canvas[0], canvas[1], 0.0, 0.0])
                .with_color([colors[0][0], colors[0][1], colors[0][2], 0.0])
                .with_d([colors[1][0], colors[1][1], colors[1][2], 0.0])
                .with_e([colors[2][0], colors[2][1], colors[2][2], 0.0]),
            comp,
        ),
        PixelEffect::ChannelMap {
            red,
            green,
            blue,
            alpha,
        } => apply_color(
            gpu,
            input,
            ColorKind::ChannelMap,
            ColorParams::new([red, green, blue, alpha]),
            comp,
        ),
        PixelEffect::HsvChannelMap {
            hue,
            sat,
            val,
            alpha,
        } => apply_color(
            gpu,
            input,
            ColorKind::ChannelMap,
            ColorParams::new([hue, sat, val, alpha]).with_b([1.0, 0.0, 0.0, 0.0]),
            comp,
        ),
        PixelEffect::LumaStamper {
            clip_low,
            clip_high,
            gamma,
            invert,
            color,
        } => apply_color(
            gpu,
            input,
            ColorKind::LumaStamper,
            ColorParams::new([clip_low, clip_high, gamma, 0.0])
                .with_b([if invert { 1.0 } else { 0.0 }, 0.0, 0.0, 0.0])
                .with_color([color[0], color[1], color[2], 0.0]),
            comp,
        ),
        PixelEffect::RgbMixer {
            offset,
            gamma,
            rows,
        } => apply_color(
            gpu,
            input,
            ColorKind::RgbMixer,
            ColorParams::new([offset, gamma, 0.0, 0.0])
                .with_color([rows[0][0], rows[0][1], rows[0][2], 0.0])
                .with_c([rows[1][0], rows[1][1], rows[1][2], 0.0])
                .with_d([rows[2][0], rows[2][1], rows[2][2], 0.0]),
            comp,
        ),
        PixelEffect::SpectralMap {
            phase,
            repeat,
            alpha,
            squeeze,
            reverse,
            colors,
        } => apply_color(
            gpu,
            input,
            ColorKind::SpectralMap,
            ColorParams::new([phase, repeat, alpha, squeeze])
                .with_b([if reverse { 1.0 } else { 0.0 }, 0.0, 0.0, 0.0])
                .with_color([colors[0][0], colors[0][1], colors[0][2], 0.0])
                .with_c([colors[1][0], colors[1][1], colors[1][2], 0.0])
                .with_d([colors[2][0], colors[2][1], colors[2][2], 0.0]),
            comp,
        ),
        PixelEffect::ChromaKeyAdv {
            keys,
            active,
            thresholds,
            show_mask,
        } => apply_color(
            gpu,
            input,
            ColorKind::ChromaKeyAdv,
            ColorParams::new([
                if active[0] { 1.0 } else { 0.0 },
                if active[1] { 1.0 } else { 0.0 },
                if active[2] { 1.0 } else { 0.0 },
                thresholds[0],
            ])
            .with_b([
                thresholds[1],
                thresholds[2],
                0.0,
                if show_mask { 1.0 } else { 0.0 },
            ])
            .with_color([keys[0][0], keys[0][1], keys[0][2], 0.0])
            .with_c([keys[1][0], keys[1][1], keys[1][2], 0.0])
            .with_d([keys[2][0], keys[2][1], keys[2][2], 0.0]),
            comp,
        ),
        PixelEffect::FillBehind {
            strength,
            feather,
            alpha,
            brightness,
            tint,
            tint_color,
        } => apply_color(
            gpu,
            input,
            ColorKind::FillBehind,
            ColorParams::new([strength, feather, 0.0, alpha])
                .with_b([brightness, tint, 0.0, 0.0])
                .with_color([tint_color[0], tint_color[1], tint_color[2], 0.0]),
            comp,
        ),
        PixelEffect::Wipe {
            start,
            end,
            angle,
            feather,
            reverse,
        } => apply_color(
            gpu,
            input,
            ColorKind::Wipe,
            ColorParams::new([start, end, angle, feather]).with_b([
                if reverse { 1.0 } else { 0.0 },
                0.0,
                0.0,
                0.0,
            ]),
            comp,
        ),
        PixelEffect::RadialWipe {
            progress,
            offset,
            direction,
            feather,
            centre,
            reverse,
        } => apply_color(
            gpu,
            input,
            ColorKind::RadialWipe,
            ColorParams::new([progress, offset, direction, feather]).with_b([
                centre[0],
                centre[1],
                0.0,
                if reverse { 1.0 } else { 0.0 },
            ]),
            comp,
        ),
        PixelEffect::ChromaticZoom {
            strength,
            aberration,
            centre,
        } => apply_color(
            gpu,
            input,
            ColorKind::ChromaticZoom,
            ColorParams::new([strength, 0.0, aberration, 0.0])
                .with_b([centre[0], centre[1], 0.0, 0.0]),
            comp,
        ),
        PixelEffect::ChromaticVortex {
            strength,
            radius,
            aberration,
            centre,
        } => apply_color(
            gpu,
            input,
            ColorKind::ChromaticVortex,
            ColorParams::new([strength, radius, aberration, 0.0])
                .with_b([centre[0], centre[1], 0.0, 0.0]),
            comp,
        ),
        PixelEffect::MagnifyBg { scale, sample } => apply_color(
            gpu,
            input,
            ColorKind::MagnifyBg,
            ColorParams::new([scale, 0.0, 0.0, 0.0]).with_b([sample, 0.0, 0.0, 0.0]),
            comp,
        ),
        PixelEffect::RadialShadow {
            size,
            alpha,
            softness,
            light,
            color,
        } => apply_color(
            gpu,
            input,
            ColorKind::RadialShadow,
            ColorParams::new([size, 0.0, alpha, softness])
                .with_b([light[0], light[1], 0.0, 0.0])
                .with_color([color[0], color[1], color[2], 0.0]),
            comp,
        ),
        PixelEffect::LightGlow {
            strength,
            intensity,
            threshold,
            alpha,
            tint,
        } => apply_color(
            gpu,
            input,
            ColorKind::LightGlow,
            ColorParams::new([strength, intensity, threshold, 0.0])
                .with_b([alpha, 0.0, 0.0, 0.0])
                .with_color([tint[0], tint[1], tint[2], 0.0]),
            comp,
        ),
        PixelEffect::EdgeGlow {
            smoothing,
            threshold,
            invert,
            strength,
            spread,
            brightness,
            tint,
            pixel,
        } => apply_color(
            gpu,
            input,
            ColorKind::EdgeGlow,
            ColorParams::new([smoothing, threshold, 0.0, pixel])
                .with_b([if invert { 1.0 } else { 0.0 }, strength, spread, 0.0])
                .with_c([brightness, 0.0, 0.0, 0.0])
                .with_color([tint[0], tint[1], tint[2], 0.0]),
            comp,
        ),
        PixelEffect::RoughenEdges {
            strength,
            scale,
            evolution,
            canvas,
        } => apply_color(
            gpu,
            input,
            ColorKind::RoughenEdges,
            ColorParams::new([0.0, 0.0, strength, scale])
                .with_b([canvas, 0.0, 0.0, 0.0])
                .with_c([evolution[0], evolution[1], 0.0, 0.0]),
            comp,
        ),
        PixelEffect::MatteFringe {
            thickness,
            feather,
            alpha,
            color,
            canvas,
        } => apply_color(
            gpu,
            input,
            ColorKind::MatteFringe,
            ColorParams::new([thickness, feather, 0.0, 0.0])
                .with_b([canvas, 0.0, alpha, 0.0])
                .with_color([color[0], color[1], color[2], 0.0]),
            comp,
        ),
        PixelEffect::HexArray {
            size,
            stretch,
            line_width,
            feather,
            angle,
            seed,
            mode,
            color1,
            color2,
            color3,
        } => apply_color(
            gpu,
            input,
            ColorKind::HexArray,
            ColorParams::new([size, stretch, line_width, feather])
                .with_b([angle, seed, 0.0, 0.0])
                .with_color([color1[0], color1[1], color1[2], 0.0])
                .with_c([color2[0], color2[1], color2[2], 0.0])
                .with_d([color3[0], color3[1], color3[2], 0.0])
                .with_e([0.0, 0.0, 0.0, mode]),
            comp,
        ),
        PixelEffect::HexWarp {
            mode,
            size,
            rotate,
            strength,
            angle,
            seed,
        } => apply_color(
            gpu,
            input,
            ColorKind::HexWarp,
            ColorParams::new([mode, size, rotate, strength]).with_b([angle, seed, 0.0, 0.0]),
            comp,
        ),
        PixelEffect::BlockNoise {
            size,
            stretch,
            amount,
            overshoot,
            mono,
            extremes,
            offset,
        } => apply_color(
            gpu,
            input,
            ColorKind::BlockNoise,
            ColorParams::new([size, stretch, amount, overshoot]).with_b([
                if mono { 1.0 } else { 0.0 },
                if extremes { 1.0 } else { 0.0 },
                offset[0],
                offset[1],
            ]),
            comp,
        ),
        PixelEffect::Grunge {
            strength,
            grain,
            scale,
            burn,
            seed,
            tint,
        } => apply_color(
            gpu,
            input,
            ColorKind::Grunge,
            ColorParams::new([strength, grain, scale, burn])
                .with_b([seed, 0.0, 0.0, 0.0])
                .with_color([tint[0], tint[1], tint[2], 0.0]),
            comp,
        ),
        PixelEffect::Tunnel {
            depth,
            phase,
            fog,
            centre,
            fog_color,
        } => apply_color(
            gpu,
            input,
            ColorKind::Tunnel,
            ColorParams::new([depth, phase, fog, 0.0])
                .with_b([centre[0], centre[1], fog, 0.0])
                .with_color([fog_color[0], fog_color[1], fog_color[2], 0.0]),
            comp,
        ),
        PixelEffect::Rays {
            strength,
            intensity,
            threshold,
            centre,
            quality,
            tint,
        } => apply_color(
            gpu,
            input,
            ColorKind::Rays,
            ColorParams::new([strength, intensity, threshold, 0.0])
                .with_b([centre[0], centre[1], quality, 0.0])
                .with_color([tint[0], tint[1], tint[2], 0.0]),
            comp,
        ),
        PixelEffect::Lightning {
            start,
            end,
            intensity,
            glow,
            core,
            alpha,
            evolution,
            seed,
            count,
            color1,
            color2,
        } => apply_color(
            gpu,
            input,
            ColorKind::Lightning,
            ColorParams::new([start[0], start[1], count, glow])
                .with_b([end[0], end[1], core, alpha])
                .with_c([intensity, 0.0, evolution, seed])
                .with_color([color1[0], color1[1], color1[2], 0.0])
                .with_d([color2[0], color2[1], color2[2], 0.0]),
            comp,
        ),
        PixelEffect::PageCurl {
            progress,
            radius,
            angle,
            alpha,
            back_alpha,
            shine,
            shadow,
            back_color,
        } => apply_color(
            gpu,
            input,
            ColorKind::PageCurl,
            ColorParams::new([progress, radius, angle, alpha])
                .with_b([back_alpha, shine, shadow, 0.0])
                .with_color([back_color[0], back_color[1], back_color[2], 0.0]),
            comp,
        ),
        PixelEffect::Feather {
            radius,
            iterations,
            pixels,
        } => apply_color(
            gpu,
            input,
            ColorKind::Feather,
            ColorParams::new([radius, iterations, 0.0, 0.0])
                .with_b([pixels[0], pixels[1], 0.0, 0.0]),
            comp,
        ),
        PixelEffect::InnerBlur {
            radius,
            iterations,
            pixels,
        } => apply_color(
            gpu,
            input,
            ColorKind::InnerBlur,
            ColorParams::new([radius, iterations, 0.0, 0.0])
                .with_b([pixels[0], pixels[1], 0.0, 0.0]),
            comp,
        ),
        PixelEffect::MaskBlur {
            radius,
            channel,
            pixels,
        } => apply_color(
            gpu,
            input,
            ColorKind::MaskBlur,
            ColorParams::new([radius, 0.0, channel, 0.0]).with_b([pixels[0], pixels[1], 0.0, 0.0]),
            comp,
        ),
        PixelEffect::MatteChoke {
            choke,
            feather,
            invert,
            pixels,
        } => apply_color(
            gpu,
            input,
            ColorKind::MatteChoke,
            ColorParams::new([choke, feather, if invert { 1.0 } else { 0.0 }, 0.0])
                .with_b([pixels[0], pixels[1], 0.0, 0.0]),
            comp,
        ),
        PixelEffect::SolidMatte {
            alpha,
            punchout,
            color,
        } => apply_color(
            gpu,
            input,
            ColorKind::SolidMatte,
            ColorParams::new([alpha, 0.0, 0.0, 0.0])
                .with_b([if punchout { 1.0 } else { 0.0 }, 0.0, 0.0, 0.0])
                .with_color(color),
            comp,
        ),
        PixelEffect::DifferenceMatte => apply_color(
            gpu,
            input,
            ColorKind::DifferenceMatte,
            ColorParams::default(),
            comp,
        ),
        PixelEffect::Turbulence {
            scale,
            intensity,
            octaves,
            evolution,
            stretch,
            seed,
            seconds,
            color1,
            color2,
        } => apply_color(
            gpu,
            input,
            ColorKind::Turbulence,
            ColorParams::new([scale, intensity, octaves, evolution])
                .with_b([stretch, seed, seconds, 0.0])
                .with_color([color1[0], color1[1], color1[2], 0.0])
                .with_c([color2[0], color2[1], color2[2], 0.0]),
            comp,
        ),
        PixelEffect::FractalWarp {
            gain,
            lacunarity,
            amp,
            freq,
            speed,
            luma,
            seconds,
        } => apply_color(
            gpu,
            input,
            ColorKind::FractalWarp,
            ColorParams::new([gain, lacunarity, amp, freq]).with_b([speed, luma, seconds, 0.0]),
            comp,
        ),
        PixelEffect::DisplaceMap {
            amount,
            from_centre,
            invert,
        } => apply_color(
            gpu,
            input,
            ColorKind::DisplaceMap,
            ColorParams::new([
                amount[0],
                amount[1],
                if from_centre { 1.0 } else { 0.0 },
                0.0,
            ])
            .with_b([if invert { 1.0 } else { 0.0 }, 0.0, 0.0, 0.0]),
            comp,
        ),
        PixelEffect::Warp {
            mode,
            amount,
            radius,
            centre,
        } => apply_color(
            gpu,
            input,
            ColorKind::Warp,
            ColorParams::new([mode, amount, radius, 0.0]).with_b([centre[0], centre[1], 0.0, 0.0]),
            comp,
        ),
        PixelEffect::Shape3D {
            shape,
            rotation,
            size,
            centre,
            distance,
            repeat,
            twirl,
            crop,
            light,
            light_intensity,
            ambient,
            light_color,
        } => apply_color(
            gpu,
            input,
            ColorKind::Shape3D,
            ColorParams::new([shape, rotation[0], rotation[1], rotation[2]])
                .with_b([size[0], size[1], size[2], distance])
                .with_c([centre[0], centre[1], centre[2], repeat[0]])
                .with_d([repeat[1], twirl, light_intensity, ambient])
                .with_e([light[0], light[1], light[2], if crop { 1.0 } else { 0.0 }])
                .with_color([light_color[0], light_color[1], light_color[2], 0.0]),
            comp,
        ),
        PixelEffect::Streaks {
            strength,
            angle,
            alpha,
            bias,
            pixels,
        } => apply_color(
            gpu,
            input,
            ColorKind::Streaks,
            ColorParams::new([strength, angle, alpha, bias])
                .with_b([pixels[0], pixels[1], 0.0, 0.0]),
            comp,
        ),
        PixelEffect::Contour {
            offset,
            alpha,
            fade,
            width,
            pixels,
            color,
        } => apply_color(
            gpu,
            input,
            ColorKind::Contour,
            ColorParams::new([offset, alpha, fade, 0.0])
                .with_b([width, pixels[0], pixels[1], 0.0])
                .with_color([color[0], color[1], color[2], 0.0]),
            comp,
        ),
        PixelEffect::Cartoon { levels, outline } => apply_color(
            gpu,
            input,
            ColorKind::Cartoon,
            ColorParams::new([levels, 0.0, 0.0, 0.0])
                .with_color([outline[0], outline[1], outline[2], 0.0]),
            comp,
        ),
        PixelEffect::Ridges {
            scale,
            intensity,
            octaves,
            evolution,
            stretch,
            offset_y,
            color1,
            color2,
        } => apply_color(
            gpu,
            input,
            ColorKind::Ridges,
            ColorParams::new([scale, intensity, octaves, evolution])
                .with_b([stretch, offset_y, 0.0, 0.0])
                .with_color([color1[0], color1[1], color1[2], 0.0])
                .with_c([color2[0], color2[1], color2[2], 0.0]),
            comp,
        ),
        PixelEffect::SimpleStars {
            size,
            feather,
            alpha,
            brightness,
            count,
            seed,
            tint,
        } => apply_color(
            gpu,
            input,
            ColorKind::SimpleStars,
            ColorParams::new([size, feather, alpha, brightness])
                .with_b([count, seed, 0.0, 0.0])
                .with_color([tint[0], tint[1], tint[2], 0.0]),
            comp,
        ),
        PixelEffect::Irridescence {
            gain,
            lacunarity,
            amp,
            freq,
            speed,
            luma,
            seconds,
        } => apply_color(
            gpu,
            input,
            ColorKind::Irridescence,
            ColorParams::new([gain, lacunarity, amp, freq]).with_b([speed, luma, seconds, 0.0]),
            comp,
        ),
        PixelEffect::TileRotate {
            rotation,
            cell,
            stretch,
            angle,
            offset,
            strength,
            seed,
            pixels,
        } => apply_color(
            gpu,
            input,
            ColorKind::TileRotate,
            ColorParams::new([rotation, cell, stretch, angle])
                .with_b([offset, strength, seed, 0.0])
                .with_c([pixels[0], pixels[1], 0.0, 0.0]),
            comp,
        ),
        PixelEffect::TileShift {
            cell,
            stretch,
            angle,
            strength,
            seed,
            pixels,
        } => apply_color(
            gpu,
            input,
            ColorKind::TileShift,
            ColorParams::new([cell, stretch, angle, strength])
                .with_b([seed, pixels[0], pixels[1], 0.0]),
            comp,
        ),
        PixelEffect::CircularRipple {
            frequency,
            strength,
            phase,
            radius,
            feather,
            center,
            pixels,
        } => apply_color(
            gpu,
            input,
            ColorKind::CircularRipple,
            ColorParams::new([frequency, strength, phase, radius])
                .with_b([feather, center[0], center[1], 0.0])
                .with_c([pixels[0], pixels[1], 0.0, 0.0]),
            comp,
        ),
        PixelEffect::CheckerDissolve {
            amount,
            cell,
            stretch,
            fade,
            seed,
            pixels,
        } => apply_color(
            gpu,
            input,
            ColorKind::CheckerDissolve,
            ColorParams::new([amount, cell, stretch, fade])
                .with_b([seed, pixels[0], pixels[1], 0.0]),
            comp,
        ),
        PixelEffect::GradientOverlay {
            angle,
            scale,
            alpha,
            radial,
            offset,
            ends,
        } => apply_color(
            gpu,
            input,
            ColorKind::GradientOverlay,
            ColorParams::new([angle, scale, alpha, flag(radial)])
                .with_b([offset[0], offset[1], 0.0, 0.0])
                .with_color([ends[0][0], ends[0][1], ends[0][2], 0.0])
                .with_c([ends[1][0], ends[1][1], ends[1][2], 0.0]),
            comp,
        ),
        PixelEffect::FourColorGradient { corners, alpha } => apply_color(
            gpu,
            input,
            ColorKind::FourColorGradient,
            ColorParams::new([alpha, 0.0, 0.0, 0.0])
                .with_color([corners[0][0], corners[0][1], corners[0][2], 0.0])
                .with_c([corners[1][0], corners[1][1], corners[1][2], 0.0])
                .with_d([corners[2][0], corners[2][1], corners[2][2], 0.0])
                .with_e([corners[3][0], corners[3][1], corners[3][2], 0.0]),
            comp,
        ),
        PixelEffect::LensBlur {
            strength,
            radius,
            center,
        } => apply_color(
            gpu,
            input,
            ColorKind::LensBlur,
            ColorParams::new([strength, radius, center[0], center[1]]).with_layer(layer),
            comp,
        ),
        PixelEffect::DarkGlow {
            radius,
            alpha,
            threshold,
            tint,
            pixels,
        } => apply_color(
            gpu,
            input,
            ColorKind::DarkGlow,
            ColorParams::new([radius, alpha, threshold, 0.0])
                .with_b([pixels[0], pixels[1], 0.0, 0.0])
                .with_color([tint[0], tint[1], tint[2], 0.0]),
            comp,
        ),
        PixelEffect::InnerGlow {
            radius,
            alpha,
            hardness,
            tint,
            pixels,
        } => apply_color(
            gpu,
            input,
            ColorKind::InnerGlow,
            ColorParams::new([radius, alpha, hardness, 0.0])
                .with_b([pixels[0], pixels[1], 0.0, 0.0])
                .with_color([tint[0], tint[1], tint[2], 0.0]),
            comp,
        ),
        PixelEffect::Flip {
            angle,
            axis,
            crop,
            distance,
            pivot,
        } => apply_color(
            gpu,
            input,
            ColorKind::Flip,
            ColorParams::new([angle, axis, crop, distance])
                .with_b([pivot[0], pivot[1], 0.0, 0.0])
                .with_layer(layer),
            comp,
        ),
        PixelEffect::Squeeze {
            strength,
            radius,
            center,
        } => apply_color(
            gpu,
            input,
            ColorKind::Squeeze,
            ColorParams::new([strength, radius, center[0], center[1]]).with_layer(layer),
            comp,
        ),
        PixelEffect::Stretch { scale, angle } => apply_color(
            gpu,
            input,
            ColorKind::Stretch,
            ColorParams::new([scale, angle, 0.0, 0.0]).with_layer(layer),
            comp,
        ),
        PixelEffect::Polar {
            angle,
            scale,
            repeat,
            center,
        } => apply_color(
            gpu,
            input,
            ColorKind::Polar,
            ColorParams::new([angle, scale, repeat, 0.0])
                .with_b([center[0], center[1], 0.0, 0.0])
                .with_layer(layer),
            comp,
        ),
        PixelEffect::Clouds {
            scale,
            intensity,
            octaves,
            offset,
            stretch,
            color1,
            color2,
        } => apply_color(
            gpu,
            input,
            ColorKind::Clouds,
            ColorParams::new([scale, intensity, octaves, offset[0]])
                .with_b([offset[1], stretch, 0.0, 0.0])
                .with_color([color1[0], color1[1], color1[2], 0.0])
                .with_c([color2[0], color2[1], color2[2], 0.0]),
            comp,
        ),
        PixelEffect::Starfield {
            zoom,
            speed,
            seconds,
            dark_matter,
            brightness,
            green,
            blue,
            strength,
            tint,
        } => apply_color(
            gpu,
            input,
            ColorKind::Starfield,
            ColorParams::new([zoom, speed, seconds, dark_matter])
                .with_b([brightness, green, blue, strength])
                .with_color([tint[0], tint[1], tint[2], 0.0]),
            comp,
        ),
        PixelEffect::Voronoi {
            scale,
            phase,
            line_width,
            density,
            seed,
            cells,
            lines,
        } => apply_color(
            gpu,
            input,
            ColorKind::Voronoi,
            ColorParams::new([scale, phase, line_width, density])
                .with_b([seed, 0.0, 0.0, 0.0])
                .with_color([cells[0], cells[1], cells[2], 0.0])
                .with_c([lines[0], lines[1], lines[2], 0.0]),
            comp,
        ),
        PixelEffect::RadialRays {
            points,
            width,
            angle,
            alpha,
            tint,
        } => apply_color(
            gpu,
            input,
            ColorKind::RadialRays,
            ColorParams::new([points, width, angle, alpha])
                .with_color([tint[0], tint[1], tint[2], 0.0])
                .with_layer(layer),
            comp,
        ),
        PixelEffect::WaveWarp {
            y_space,
            y_amp,
            x_space,
            x_amp,
            phase,
            pixels,
        } => apply_color(
            gpu,
            input,
            ColorKind::WaveWarp,
            ColorParams::new([y_space, y_amp, x_space, x_amp])
                .with_b([phase, pixels[0], pixels[1], 0.0]),
            comp,
        ),
        PixelEffect::TurbulentDisplace {
            intensity,
            scale,
            evolution,
            octaves,
            stretch,
        } => apply_color(
            gpu,
            input,
            ColorKind::TurbulentDisplace,
            ColorParams::new([intensity, scale, evolution, octaves])
                .with_b([stretch, 0.0, 0.0, 0.0]),
            comp,
        ),
        PixelEffect::ColorAdj {
            brightness,
            contrast,
            saturation,
            vibrance,
            hue,
        } => apply_color(
            gpu,
            input,
            ColorKind::ColorAdj,
            ColorParams::new([brightness, contrast, saturation, hue])
                .with_b([vibrance, 0.0, 0.0, 0.0]),
            comp,
        ),
        PixelEffect::ColorBalance {
            shadows,
            midtones,
            highlights,
            fix_luminance,
        } => apply_color(
            gpu,
            input,
            ColorKind::ColorBalance,
            ColorParams::new([highlights[0], highlights[1], highlights[2], 0.0])
                .with_b([midtones[0], midtones[1], midtones[2], 0.0])
                .with_color([shadows[0], shadows[1], shadows[2], flag(fix_luminance)]),
            comp,
        ),
        PixelEffect::ColorHot { gamma, tint } => apply_color(
            gpu,
            input,
            ColorKind::ColorHot,
            ColorParams::new([gamma, 0.0, 0.0, 0.0]).with_color([tint[0], tint[1], tint[2], 0.0]),
            comp,
        ),
        PixelEffect::ReplaceColor {
            old,
            new,
            threshold,
            feather,
            alpha,
            lock_luminance,
        } => apply_color(
            gpu,
            input,
            ColorKind::ReplaceColor,
            ColorParams::new([threshold, feather, alpha, flag(lock_luminance)])
                .with_b([new[0], new[1], new[2], 0.0])
                .with_color([old[0], old[1], old[2], 0.0]),
            comp,
        ),
        PixelEffect::SpotColor {
            keep,
            threshold,
            feather,
            saturation,
        } => apply_color(
            gpu,
            input,
            ColorKind::SpotColor,
            ColorParams::new([threshold, feather, saturation, 0.0])
                .with_color([keep[0], keep[1], keep[2], 0.0]),
            comp,
        ),
        PixelEffect::SolidColor { color, alpha } => apply_color(
            gpu,
            input,
            ColorKind::SolidColor,
            ColorParams::new([alpha, 0.0, 0.0, 0.0])
                .with_color([color[0], color[1], color[2], 0.0]),
            comp,
        ),
        PixelEffect::Mosaic {
            size,
            phase,
            pixels,
        } => apply_color(
            gpu,
            input,
            ColorKind::Mosaic,
            ColorParams::new([size, phase[0], phase[1], 0.0])
                .with_b([pixels[0], pixels[1], 0.0, 0.0]),
            comp,
        ),
        PixelEffect::PinchBulge {
            strength,
            radius,
            center,
        } => apply_color(
            gpu,
            input,
            ColorKind::PinchBulge,
            ColorParams::new([strength, radius, center[0], center[1]]).with_layer(layer),
            comp,
        ),
        PixelEffect::Stripes {
            amount,
            width,
            angle,
            phase,
            ink,
            punchout,
            smoothing,
            pixels,
        } => apply_color(
            gpu,
            input,
            ColorKind::Stripes,
            ColorParams::new([amount, width, angle, phase])
                .with_b([flag(punchout), pixels[0], pixels[1], smoothing])
                .with_color([ink[0], ink[1], ink[2], 0.0]),
            comp,
        ),
        PixelEffect::Grid {
            spacing,
            width,
            smoothing,
            ink,
            punchout,
            pixels,
        } => apply_color(
            gpu,
            input,
            ColorKind::Grid,
            ColorParams::new([spacing, width, smoothing, 0.0])
                .with_b([flag(punchout), pixels[0], pixels[1], 0.0])
                .with_color([ink[0], ink[1], ink[2], 0.0]),
            comp,
        ),
        PixelEffect::VortexBlur {
            strength,
            radius,
            center,
        } => apply_color(
            gpu,
            input,
            ColorKind::VortexBlur,
            ColorParams::new([strength, radius, center[0], center[1]]).with_layer(layer),
            comp,
        ),
        PixelEffect::Outline { radius, pixels } => apply_color(
            gpu,
            input,
            ColorKind::Outline,
            ColorParams::new([radius, pixels[0], pixels[1], 0.0]).with_layer(layer),
            comp,
        ),
        PixelEffect::Glow {
            radius,
            alpha,
            hardness,
            tint,
            pixels,
        } => apply_color(
            gpu,
            input,
            ColorKind::Glow,
            ColorParams::new([radius, alpha, hardness, 0.0])
                .with_b([pixels[0], pixels[1], 0.0, 0.0])
                .with_color([tint[0], tint[1], tint[2], 0.0]),
            comp,
        ),
        PixelEffect::DropShadow {
            sigma,
            offset,
            alpha,
            tint,
            pixels,
        } => apply_color(
            gpu,
            input,
            ColorKind::DropShadow,
            ColorParams::new([sigma, offset[0], offset[1], alpha])
                .with_b([pixels[0], pixels[1], 0.0, 0.0])
                .with_color([tint[0], tint[1], tint[2], 0.0]),
            comp,
        ),
        PixelEffect::LongShadow {
            length,
            angle,
            alpha,
            fade,
            solidity,
            tint,
            pixels,
        } => apply_color(
            gpu,
            input,
            ColorKind::LongShadow,
            ColorParams::new([length, angle, alpha, fade])
                .with_b([solidity, pixels[0], pixels[1], 0.0])
                .with_color([tint[0], tint[1], tint[2], 0.0]),
            comp,
        ),
        PixelEffect::Dots {
            scale,
            radius,
            feather,
            density,
            ink,
            paper,
        } => apply_color(
            gpu,
            input,
            ColorKind::Dots,
            ColorParams::new([scale, radius, feather, density])
                .with_b([paper[0], paper[1], paper[2], 0.0])
                .with_color([ink[0], ink[1], ink[2], 0.0])
                .with_layer(layer),
            comp,
        ),
        PixelEffect::Checker {
            amount,
            stretch,
            smoothing,
            angle,
            color,
            punchout,
            pixels,
        } => apply_color(
            gpu,
            input,
            ColorKind::Checker,
            ColorParams::new([amount, stretch, smoothing, angle])
                .with_b([flag(punchout), pixels[0], pixels[1], 0.0])
                .with_color([color[0], color[1], color[2], 0.0]),
            comp,
        ),
        PixelEffect::SpinBlur {
            angle,
            radius,
            center,
        } => apply_color(
            gpu,
            input,
            ColorKind::SpinBlur,
            ColorParams::new([angle, radius, center[0], center[1]]),
            comp,
        ),
        PixelEffect::ColorTune { lift, gain, gamma } => apply_color(
            gpu,
            input,
            ColorKind::ColorTune,
            ColorParams::new([lift[0], lift[1], lift[2], 0.0])
                .with_b([gain[0], gain[1], gain[2], 0.0])
                .with_color([gamma[0], gamma[1], gamma[2], 0.0]),
            comp,
        ),
        PixelEffect::Kaleidoscope {
            segments,
            center,
            offset_angle,
            mirror,
        } => apply_color(
            gpu,
            input,
            ColorKind::Kaleidoscope,
            ColorParams::new([segments, offset_angle, 0.0, 0.0])
                .with_b([center[0], center[1], 0.0, 0.0])
                .with_color([flag(mirror), 0.0, 0.0, 0.0])
                .with_layer(layer),
            comp,
        ),
        PixelEffect::Pixelate2 {
            size,
            stretch,
            vignette,
            angle,
            offset,
            threshold,
            saturation,
            screen_space,
        } => apply_color(
            gpu,
            input,
            ColorKind::Pixelate2,
            ColorParams::new([size, stretch[0], stretch[1], angle])
                .with_b([offset[0], offset[1], vignette, threshold])
                .with_color([saturation, 0.0, 0.0, flag(screen_space)]),
            comp,
        ),
        PixelEffect::PaletteMap { palette, amount } => apply_color(
            gpu,
            input,
            ColorKind::PaletteMap,
            ColorParams::new([palette as f32, amount, 0.0, 0.0]),
            comp,
        ),
        PixelEffect::GradientMap { from, to } => apply_color(
            gpu,
            input,
            ColorKind::GradientMap,
            ColorParams::new([from[0], from[1], from[2], 0.0]).with_b([to[0], to[1], to[2], 0.0]),
            comp,
        ),
        PixelEffect::Dissolve { amount, seed } => apply_color(
            gpu,
            input,
            ColorKind::Dissolve,
            ColorParams::new([amount, seed, 0.0, 0.0]),
            comp,
        ),
        PixelEffect::DirectionalBlur { strength, angle } => apply_color(
            gpu,
            input,
            ColorKind::DirectionalBlur,
            ColorParams::new([strength, angle, 0.0, 0.0]),
            comp,
        ),
        PixelEffect::ZoomBlur {
            strength,
            center,
            adaptive,
        } => apply_color(
            gpu,
            input,
            ColorKind::ZoomBlur,
            ColorParams::new([strength, flag(adaptive), 0.0, 0.0])
                .with_b([center[0], center[1], 0.0, 0.0]),
            comp,
        ),
        PixelEffect::Offset {
            offset,
            feather,
            mask,
        } => apply_color(
            gpu,
            input,
            ColorKind::Offset,
            ColorParams::new([offset[0], offset[1], feather, 0.0])
                .with_color([flag(mask), 0.0, 0.0, 0.0])
                .with_layer(layer),
            comp,
        ),
        PixelEffect::MotionBlur { motion_x, motion_y } => apply_color(
            gpu,
            input,
            ColorKind::MotionBlur,
            ColorParams::new([motion_x[0], motion_x[1], motion_x[2], 0.0]).with_b([
                motion_y[0],
                motion_y[1],
                motion_y[2],
                0.0,
            ]),
            None,
        ),
        PixelEffect::Lift { fill } => apply_color(
            gpu,
            input,
            ColorKind::Lift,
            ColorParams::new([fill, 0.0, 0.0, 0.0]),
            comp,
        ),
    }
}

/// Applies every effect in order, the way the original stacks them on a layer.
/// Takes the input texture by value because each step consumes the previous one.
pub fn apply_chain(
    gpu: &Gpu,
    mut texture: Texture,
    chain: &[PixelEffect],
    layer: LayerBox,
    comp: Option<&Texture>,
) -> Texture {
    for effect in chain {
        texture = apply_one(gpu, &texture, effect, layer, comp);
    }
    texture
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_blend_id_maps_to_a_mode() {
        // The 24 ids the original ships, by their suffix.
        let names = [
            "color-burn",
            "color-dodge",
            "color-multiply",
            "color",
            "darken",
            "darker-color",
            "diff",
            "divide",
            "exclusion",
            "hard-light",
            "hue",
            "lighten",
            "lighter-color",
            "linear-burn",
            "linear-dodge",
            "linear-light",
            "luminance",
            "overlay",
            "pin-light",
            "saturation",
            "soft-light",
            "soft-overlay",
            "subtract",
            "vivid-light",
        ];
        for name in names {
            let kind = classify(&format!("com.alightcreative.effects.blend-{name}"));
            assert_ne!(kind, EffectKind::Unsupported, "{name} is not classified");
        }
        // Two spot checks so a shift in the table cannot pass unnoticed.
        assert_eq!(
            classify("com.alightcreative.effects.blend-color-multiply"),
            EffectKind::BlendMultiply
        );
        assert_eq!(
            classify("com.alightcreative.effects.blend-overlay"),
            EffectKind::Blend(Blend::Overlay)
        );
        // Modes are contiguous and unique, or the shader would run the wrong
        // branch for one of them.
        let mut codes: Vec<u32> = names
            .iter()
            .filter_map(
                |n| match classify(&format!("com.alightcreative.effects.blend-{n}")) {
                    EffectKind::Blend(b) => Some(b.code()),
                    _ => None,
                },
            )
            .collect();
        codes.sort_unstable();
        codes.dedup();
        assert_eq!(
            codes,
            (0..23).collect::<Vec<u32>>(),
            "23 shared modes, 0..22"
        );
    }
}
