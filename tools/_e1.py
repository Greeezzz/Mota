import re
p = "C:/Users/USER/am-studio/crates/am-render/src/color.rs"
s = open(p, encoding="utf-8").read().replace("\r\n", "\n")

# --- enum variants
s = s.replace('''    /// `a`: offset x/y, feather; `color.x`: mask by alpha. `offset`.
    Offset,
}''', '''    /// `a`: offset x/y, feather; `color.x`: mask by alpha. `offset`.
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
}''', 1)

s = s.replace('''            ColorKind::Offset => 18,
        }''', '''            ColorKind::Offset => 18,
            ColorKind::GradientMap => 19,
            ColorKind::Dissolve => 20,
            ColorKind::DirectionalBlur => 21,
            ColorKind::ZoomBlur => 22,
        }''', 1)

# --- helpers before fs_main
s = s.replace('''// The usual branchless rgb<->hsv from the original's blend shaders, kept as it
// is rather than replaced with a nicer formulation: the point is to agree.''',
'''/// The original's `rand`: a sine hash, transcribed with its constants.
fn rand2(co: vec2<f32>) -> f32 {
    let dt = dot(co, vec2<f32>(719.310, 178.233));
    let sn = fmod1(dt, 3.14);
    return fract(sin(sn) * 33758.5453);
}

// The usual branchless rgb<->hsv from the original's blend shaders, kept as it
// is rather than replaced with a nicer formulation: the point is to agree.''', 1)

# --- shader cases
new_cases = '''        case 19u: {                                                      // gradientmap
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
'''
s = s.replace('''        default: {
            return mid;
        }
    }
}
"#;''', new_cases + '''        default: {
            return mid;
        }
    }
}
"#;''', 1)
open(p, "w", encoding="utf-8").write(s)
print("color.rs shader cases ok")
