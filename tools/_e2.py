p = "C:/Users/USER/am-studio/crates/am-render/src/lib.rs"
s = open(p, encoding="utf-8").read().replace("\r\n", "\n")

# classify
s = s.replace('''        "com.alightcreative.effects.offset" => EffectKind::Offset,''',
'''        "com.alightcreative.effects.offset" => EffectKind::Offset,
        "com.alightcreative.gradientmap" => EffectKind::GradientMap,
        "com.alightcreative.effects.gradientmap" => EffectKind::GradientMap,
        "com.alightcreative.effects.dissolve" => EffectKind::Dissolve,
        "com.alightcreative.effects.dblur" => EffectKind::DirectionalBlur,
        "com.alightcreative.effects.zoomblur2" => EffectKind::ZoomBlur,''', 1)

# PixelEffect variants
s = s.replace('''    Offset {
        /// In the original's -1000..1000 layer coordinates.
        offset: [f32; 2],
        feather: f32,
        mask: bool,
    },
}''', '''    Offset {
        /// In the original's -1000..1000 layer coordinates.
        offset: [f32; 2],
        feather: f32,
        mask: bool,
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
}''', 1)

# apply_one arms
old = '''        PixelEffect::Offset { offset, feather, mask } => apply_color('''
new = '''        PixelEffect::GradientMap { from, to } => apply_color(
            gpu,
            input,
            ColorKind::GradientMap,
            ColorParams::new([from[0], from[1], from[2], 0.0])
                .with_b([to[0], to[1], to[2], 0.0]),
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
        PixelEffect::Offset { offset, feather, mask } => apply_color('''
assert old in s
s = s.replace(old, new, 1)
open(p, "w", encoding="utf-8").write(s)
print("lib.rs ok")
