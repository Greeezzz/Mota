//! `am-cli` — inspect an Alight Motion scene without the app.
//!
//! ```text
//! am-cli inspect <file.xml>          structure, layers, effect usage
//! am-cli sample  <file.xml> <ms>     resolved transform at a moment
//! am-cli ease    "<easing string>"   curve values, for eyeballing
//! ```

use std::process::ExitCode;

use am_core::scene::{LayerKind, PropValue, Scene};
use am_core::Easing;
use am_import::parse_scene;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let Some(cmd) = args.first().map(|s| s.as_str()) else {
        usage();
        return ExitCode::FAILURE;
    };

    let result = match cmd {
        "inspect" => args.get(1).map(|p| cmd_inspect(p)).unwrap_or_else(|| {
            usage();
            Err("missing file".into())
        }),
        "sample" => {
            let file = args.get(1).cloned().unwrap_or_default();
            let ms: f64 = args.get(2).and_then(|v| v.parse().ok()).unwrap_or(0.0);
            cmd_sample(&file, ms)
        }
        "ease" => args
            .get(1)
            .map(|s| cmd_ease(s))
            .unwrap_or_else(|| Err("missing easing string".into())),
        "package" => args
            .get(1)
            .map(|p| cmd_package(p))
            .unwrap_or_else(|| Err("missing package path".into())),
        "fonts" => match (args.get(1).map(|s| s.as_str()), args.get(2)) {
            (Some("get"), Some(name)) => cmd_fonts_get(name),
            (Some(path), None) => cmd_fonts_check(path),
            _ => Err("usage: am-cli fonts <scene|package> | fonts get <family>".into()),
        },
        _ => {
            usage();
            Err(format!("unknown command: {cmd}"))
        }
    };

    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::FAILURE
        }
    }
}

fn usage() {
    eprintln!(
        "am-cli — inspect Alight Motion scenes\n\
         \n\
         am-cli inspect <file.xml>        structure, layers, effect usage\n\
         am-cli package <file.alight>     project package: scene + media coverage\n\
         am-cli sample  <file.xml> <ms>   resolved transform at a moment\n\
         am-cli ease    \"<easing>\"       print curve values\n\
         am-cli fonts   <scene|pkg>      which fonts the preset needs, and which are missing\n\
         am-cli fonts   get \"<family>\"   download a Google font into the local cache\n"
    );
}

fn cmd_inspect(path: &str) -> Result<(), String> {
    let scene = load(path)?;
    print_scene(&scene);
    Ok(())
}

fn load(path: &str) -> Result<Scene, String> {
    let xml = std::fs::read_to_string(path).map_err(|e| format!("{path}: {e}"))?;
    parse_scene(&xml).map_err(|e| format!("{path}: {e}"))
}

fn print_scene(s: &Scene) {
    println!("scene  {}", s.title.as_deref().unwrap_or("(untitled)"));
    println!(
        "  size    {}x{}  export {}",
        s.width,
        s.height,
        match (s.export_width, s.export_height) {
            (Some(w), Some(h)) => format!("{w}x{h}"),
            _ => "-".to_string(),
        }
    );
    println!(
        "  timing  {:.3}s  {} fps  {} frames  (amver {})",
        s.duration_secs(),
        s.fps,
        s.frame_count(),
        s.am_version
            .map(|v| v.to_string())
            .unwrap_or_else(|| "-".into())
    );
    println!("  media   {} refs", s.media.len());
    for m in &s.media {
        println!(
            "    {}  {}  {} bytes{}",
            m.content_hash().unwrap_or("?"),
            m.mime.as_deref().unwrap_or("?"),
            m.size.unwrap_or(0),
            m.title
                .as_deref()
                .map(|t| format!("  \"{t}\""))
                .unwrap_or_default()
        );
    }

    let layers = s.all_layers();
    println!("  layers  {} ({} top level)", layers.len(), s.layers.len());
    for l in &layers {
        let kind = match &l.kind {
            LayerKind::Shape => "shape",
            LayerKind::Text(_) => "text",
            LayerKind::Group => "group",
            LayerKind::Brush => "brush",
            LayerKind::Solid => "solid",
            LayerKind::Nested(_) => "nested",
        };
        println!(
            "    #{:<3} {:<6} {:>7}ms..{:<7}ms  {} effects{}",
            l.id,
            kind,
            l.start_time,
            l.end_time,
            l.effects.len(),
            if l.hidden { "  [hidden]" } else { "" }
        );
        if let Some(sref) = &l.shape_ref {
            println!("         shape {sref}");
        }
        if !l.label.is_empty() {
            println!("         \"{}\"", l.label);
        }
        for e in &l.effects {
            let animated = e.properties.iter().filter(|(_, p)| p.is_animated()).count();
            println!(
                "         · {}{}  ({} props, {} animated)",
                e.id,
                if e.locally_applied { "" } else { " [stack]" },
                e.properties.len(),
                animated
            );
        }
    }

    let usage = s.effect_usage();
    if !usage.is_empty() {
        println!("  effects used: {}", usage.len());
        for (id, n) in usage.iter().take(12) {
            println!("    {n:>3}x  {id}");
        }
        if usage.len() > 12 {
            println!("    ... {} more", usage.len() - 12);
        }
    }
}

fn cmd_sample(path: &str, ms: f64) -> Result<(), String> {
    let s = load(path)?;
    println!("at {:.0}ms of {:.3}s", ms, s.duration_secs());
    let mut any = false;
    for l in s.layers_at(ms) {
        let Some(t) = l.local_time(ms) else { continue };
        any = true;
        let smp = l.transform.sample(t);
        println!(
            "  #{:<3} t={:.4}  loc=({:.1},{:.1}) scale=({:.3},{:.3}) rot={:.2}° opacity={:.3}",
            l.id,
            t,
            smp.location[0],
            smp.location[1],
            smp.scale[0],
            smp.scale[1],
            smp.rotation,
            smp.opacity
        );
        for e in &l.effects {
            for (name, p) in &e.properties {
                if !p.is_animated() {
                    continue;
                }
                match p {
                    PropValue::Float(_) | PropValue::Int(_) => println!(
                        "        {}.{} = {:.4}",
                        short_effect(&e.id),
                        name,
                        p.as_float_at(t)
                    ),
                    PropValue::Point(_) | PropValue::Vec3(_) => {
                        let v = p.as_point_at(t);
                        println!(
                            "        {}.{} = ({:.3}, {:.3})",
                            short_effect(&e.id),
                            name,
                            v[0],
                            v[1]
                        )
                    }
                    _ => {}
                }
            }
        }
    }
    if !any {
        println!("  (no layer visible at that time)");
    }
    Ok(())
}

fn short_effect(id: &str) -> &str {
    id.rsplit('.').next().unwrap_or(id)
}

fn cmd_ease(spec: &str) -> Result<(), String> {
    let e = Easing::from_serialized(spec);
    println!("{spec}  ->  {}", e.to_serialized());
    for i in 0..=10 {
        let t = i as f32 / 10.0;
        println!("  t={:.1}  {:.4}", t, e.interpolate(t));
    }
    Ok(())
}

fn cmd_package(path: &str) -> Result<(), String> {
    let pkg = am_import::open_package(path).map_err(|e| e.to_string())?;
    println!("package  {path}");
    println!("  entries  {}", pkg.entries.len());
    println!("  media    {} resolved", pkg.media.len());
    println!(
        "  complete {:.0}%{}",
        pkg.completeness() * 100.0,
        if pkg.missing.is_empty() {
            ""
        } else {
            "  (some media missing)"
        }
    );
    for m in &pkg.missing {
        println!("    missing  {m}");
    }
    println!();
    print_scene(&pkg.scene);
    Ok(())
}

/// What a preset needs, and what this machine can actually supply. A preset
/// never carries its fonts, so this is the difference between "renders" and
/// "renders the text in the wrong face".
fn cmd_fonts_check(path: &str) -> Result<(), String> {
    let is_xml = std::path::Path::new(path)
        .extension()
        .and_then(|e| e.to_str())
        == Some("xml");
    let scene = if is_xml {
        load(path)?
    } else {
        am_import::open_package(path)
            .map_err(|e| e.to_string())?
            .scene
    };

    let store = am_text::FontStore::with_cache(am_text::default_font_dir());
    let specs = am_text::specs_in_scene(&scene);
    println!("fonts  {path}");
    println!("  cache   {}", am_text::default_font_dir().display());
    if specs.is_empty() {
        println!("  the scene has no text layers");
        return Ok(());
    }
    for spec in &specs {
        let what = if let Some(asset) = &spec.asset {
            format!("embedded {asset}")
        } else {
            format!(
                "{} {}{}",
                spec.family,
                spec.weight,
                if spec.italic { " italic" } else { "" }
            )
        };
        let state = if store.has(spec) { "ok" } else { "MISSING" };
        println!("  {state:8} {what}");
        if state == "MISSING" && spec.asset.is_none() {
            println!(
                "           get it with: am-cli fonts get \"{}\"",
                spec.family
            );
        }
    }
    Ok(())
}

/// Downloads one Google font into the cache the renderer reads.
///
/// `curl` rather than an HTTP crate: it is on every Windows 11 and macOS box,
/// and this is the only place in the project that talks to the network. The
/// web request itself is two steps — the CSS names the file, then the file has
/// to be fetched — and the old User-Agent is what makes Google hand back
/// TrueType instead of woff2, which nothing here can read.
fn cmd_fonts_get(name: &str) -> Result<(), String> {
    let spec = if name.contains("googlefonts") {
        am_text::FontSpec::parse(name)
    } else {
        am_text::FontSpec::parse(&format!("googlefonts?name={}", name.replace(' ', "+")))
    };

    let dir = am_text::default_font_dir();
    std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;

    let store = am_text::FontStore::with_cache(&dir);
    if store.has(&spec) {
        println!("{} {} is already available", spec.family, spec.weight);
        return Ok(());
    }

    let css = curl(&["-sL", "-A", "Mozilla/4.0", &spec.css_url()])?;
    let css = String::from_utf8_lossy(&css).to_string();
    let url = am_text::ttf_url_from_css(&css, spec.weight).ok_or_else(|| {
        format!(
            "Google Fonts returned no TrueType file for \"{}\" at weight {}",
            spec.family, spec.weight
        )
    })?;

    let path = dir.join(spec.cache_name());
    curl(&["-sL", "-o", &path.to_string_lossy(), &url])?;

    let store = am_text::FontStore::with_cache(&dir);
    if !store.has(&spec) {
        return Err(format!(
            "downloaded {}, but it still does not resolve as \"{}\"",
            path.display(),
            spec.family
        ));
    }
    println!("saved {} from {url}", path.display());
    println!(
        "{} {} now resolves from the cache",
        spec.family, spec.weight
    );
    Ok(())
}

fn curl(args: &[&str]) -> Result<Vec<u8>, String> {
    let out = std::process::Command::new("curl")
        .args(args)
        .output()
        .map_err(|e| format!("curl: {e}"))?;
    if !out.status.success() {
        return Err(format!(
            "curl failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    Ok(out.stdout)
}
