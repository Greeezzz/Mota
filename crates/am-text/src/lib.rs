//! Font resolution for text layers.
//!
//! A preset does not carry its fonts. It names them, in a string of the shape
//! `googlefonts?name=Shippori+Mincho&weight=400`, and expects the app to have
//! that font already. So before any shaping can happen there has to be an
//! answer to "which bytes am I laying out".
//!
//! This crate answers that and nothing else. It looks the font up in three
//! places, in order: bytes embedded in the package, the local font cache, and
//! the system's installed fonts. Downloading is deliberately *not* here — a
//! renderer that reaches the network behind your back is a renderer that hangs
//! when the wifi does. The CLI does the fetching, into the same cache this
//! reads.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use fontdb::{Database, Family, Query, Stretch, Style, Weight};

/// What a text layer asked for, resolved from its `font="..."` attribute.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FontSpec {
    pub family: String,
    pub weight: u16,
    pub italic: bool,
    /// Set when the preset points at bytes inside its own package, as
    /// `am-internal:///<sha1>`. Those are used as they are, no lookup.
    pub asset: Option<String>,
}

impl Default for FontSpec {
    fn default() -> Self {
        Self {
            family: String::new(),
            weight: 400,
            italic: false,
            asset: None,
        }
    }
}

impl FontSpec {
    /// Reads the three forms found in real presets:
    ///
    /// - `am-internal:///1a2b3c…` — a font shipped inside the package
    /// - `googlefonts?name=Shippori+Mincho&weight=400` — a named download
    /// - `Poppins` — a plain family name
    pub fn parse(raw: &str) -> Self {
        let raw = raw.trim();
        if let Some(rest) = raw.strip_prefix("am-internal:///") {
            // Entries look like `<sha1>.ttf` or `<sha1>/<sha1>.ttf`.
            let hash = rest
                .rsplit('/')
                .find(|s| !s.is_empty())
                .unwrap_or(rest)
                .split('.')
                .next()
                .unwrap_or(rest);
            return Self {
                asset: Some(hash.to_string()),
                ..Default::default()
            };
        }
        if let Some(query) = raw
            .strip_prefix("googlefonts?")
            .or_else(|| raw.strip_prefix("googlefonts:"))
        {
            let mut spec = Self::default();
            for pair in query.split('&') {
                let (key, value) = match pair.split_once('=') {
                    Some(kv) => kv,
                    None => continue,
                };
                match key {
                    "name" => spec.family = decode(value),
                    "weight" => spec.weight = value.parse().unwrap_or(400),
                    "italic" => {
                        spec.italic = !matches!(value, "" | "0" | "false");
                    }
                    _ => {}
                }
            }
            return spec;
        }
        Self {
            family: raw.to_string(),
            ..Default::default()
        }
    }

    /// The `family=` value for a Google Fonts request, weight and slant
    /// included. Only meaningful for a named family.
    pub fn css_url(&self) -> String {
        let family = self.family.trim().replace(' ', "+");
        let mut spec = String::from(&family);
        if self.weight != 400 || self.italic {
            spec = format!("{family}:{}", self.weight);
            if self.italic {
                spec.push_str("italic");
            }
        }
        format!("https://fonts.googleapis.com/css?family={spec}")
    }

    /// A stable file name for the cache, so re-fetching the same face does not
    /// leave a second copy behind.
    pub fn cache_name(&self) -> String {
        let slug: String = self
            .family
            .chars()
            .map(|c| if c.is_alphanumeric() { c } else { '-' })
            .collect();
        let slant = if self.italic { "italic" } else { "upright" };
        format!("{slug}-{}-{slant}.ttf", self.weight)
    }
}

/// `%20` and `+` both mean a space in a query value.
fn decode(value: &str) -> String {
    let bytes = value.as_bytes();
    let mut out = String::with_capacity(value.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'+' => {
                out.push(' ');
                i += 1;
            }
            b'%' if i + 2 < bytes.len() => {
                let hex = std::str::from_utf8(&bytes[i + 1..i + 3]).unwrap_or("");
                match u8::from_str_radix(hex, 16) {
                    Ok(byte) => {
                        out.push(byte as char);
                        i += 3;
                    }
                    Err(_) => {
                        out.push('%');
                        i += 1;
                    }
                }
            }
            _ => {
                out.push(bytes[i] as char);
                i += 1;
            }
        }
    }
    out
}

/// Pulls the TrueType URL out of a Google Fonts CSS response.
///
/// The API answers with one `@font-face` block per weight, and any of them may
/// point at woff2, which this renderer cannot read. Requesting with an old
/// User-Agent gets TrueType, and this picks the block matching the weight that
/// was asked for so a 700 request does not quietly get the 400 face.
pub fn ttf_url_from_css(css: &str, weight: u16) -> Option<String> {
    let mut fallback = None;
    for block in css.split("@font-face").skip(1) {
        let Some(url) = block.find("url(").and_then(|i| {
            let rest = &block[i + 4..];
            let end = rest.find(')')?;
            Some(rest[..end].trim_matches('\'').trim_matches('"').to_string())
        }) else {
            continue;
        };
        // A woff2 face is unusable here; keep it only as a last resort so the
        // caller gets a URL to complain about rather than a silent nothing.
        if !url.contains(".ttf") {
            fallback.get_or_insert(url);
            continue;
        }
        let declared = block
            .split("font-weight:")
            .nth(1)
            .and_then(|s| s.split(';').next())
            .and_then(|s| s.trim().parse::<u16>().ok());
        match declared {
            Some(w) if w == weight => return Some(url),
            _ => {
                fallback.get_or_insert(url);
            }
        }
    }
    fallback
}

/// Every font a scene asks for, text layers and their children included. The
/// caller feeds this to [`FontStore::missing`] at load time.
pub fn specs_in_scene(scene: &am_core::scene::Scene) -> Vec<FontSpec> {
    fn walk(layers: &[am_core::scene::Layer], out: &mut Vec<FontSpec>) {
        for layer in layers {
            if let am_core::scene::LayerKind::Text(text) = &layer.kind {
                if let Some(font) = &text.font {
                    out.push(FontSpec::parse(font));
                }
            }
            walk(&layer.children, out);
        }
    }
    let mut out = Vec::new();
    walk(&scene.layers, &mut out);
    out
}

/// Where downloaded fonts live.
/// Where downloaded fonts live. The same folder the CLI writes to.
pub fn default_font_dir() -> PathBuf {
    if let Ok(dir) = std::env::var("AM_FONT_DIR") {
        return PathBuf::from(dir);
    }
    #[cfg(windows)]
    {
        if let Ok(local) = std::env::var("LOCALAPPDATA") {
            return PathBuf::from(local).join("am-studio").join("fonts");
        }
    }
    if let Ok(cache) = std::env::var("XDG_CACHE_HOME") {
        return PathBuf::from(cache).join("am-studio").join("fonts");
    }
    let home = std::env::var("HOME").unwrap_or_default();
    PathBuf::from(home)
        .join(".cache")
        .join("am-studio")
        .join("fonts")
}

/// Resolves font specs to font bytes.
///
/// Order matters and mirrors how a preset degrades: bytes the package carries
/// win, then the local cache, then whatever the system has installed.
pub struct FontStore {
    db: Database,
    assets: HashMap<String, Vec<u8>>,
    cache_dir: Option<PathBuf>,
}

impl Default for FontStore {
    fn default() -> Self {
        Self::new()
    }
}

impl FontStore {
    /// System fonts only. No I/O beyond what the platform's font index needs.
    pub fn new() -> Self {
        let mut db = Database::new();
        db.load_system_fonts();
        Self {
            db,
            assets: HashMap::new(),
            cache_dir: None,
        }
    }

    /// System fonts plus every font file in `dir`. A missing directory is not
    /// an error: it just means nothing has been downloaded yet.
    pub fn with_cache(dir: impl AsRef<Path>) -> Self {
        let dir = dir.as_ref().to_path_buf();
        let mut store = Self::new();
        if dir.is_dir() {
            store.db.load_fonts_dir(&dir);
        }
        store.cache_dir = Some(dir);
        store
    }

    pub fn cache_dir(&self) -> Option<&Path> {
        self.cache_dir.as_deref()
    }

    /// Fonts carried inside a package, keyed by the hash its URI names.
    pub fn insert_asset(&mut self, hash: &str, bytes: Vec<u8>) {
        self.assets.insert(hash.to_string(), bytes);
    }

    pub fn asset_count(&self) -> usize {
        self.assets.len()
    }

    pub fn resolve(&self, spec: &FontSpec) -> Option<Vec<u8>> {
        if let Some(hash) = &spec.asset {
            return self.assets.get(hash).cloned();
        }
        let query = Query {
            families: &[Family::Name(&spec.family)],
            weight: Weight(spec.weight),
            stretch: Stretch::Normal,
            style: if spec.italic {
                Style::Italic
            } else {
                Style::Normal
            },
        };
        let id = self.db.query(&query)?;
        self.db.with_face_data(id, |data, _index| data.to_vec())
    }

    pub fn has(&self, spec: &FontSpec) -> bool {
        self.resolve(spec).is_some()
    }

    /// The fonts a preset needs that this store cannot supply, one per line,
    /// sorted and de-duplicated. Reported at load time the way missing media is.
    pub fn missing<'a>(&self, specs: impl IntoIterator<Item = &'a FontSpec>) -> Vec<String> {
        let mut out: Vec<String> = specs
            .into_iter()
            .filter(|spec| !self.has(spec))
            .map(|spec| {
                if let Some(asset) = &spec.asset {
                    format!("embedded font {asset}")
                } else if spec.weight == 400 && !spec.italic {
                    spec.family.clone()
                } else {
                    format!(
                        "{} {} {}",
                        spec.family,
                        spec.weight,
                        if spec.italic { "italic" } else { "upright" }
                    )
                }
            })
            .collect();
        out.sort();
        out.dedup();
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_a_google_fonts_spec() {
        let spec = FontSpec::parse("googlefonts?name=Shippori+Mincho&weight=400");
        assert_eq!(spec.family, "Shippori Mincho");
        assert_eq!(spec.weight, 400);
        assert!(!spec.italic);
        assert_eq!(spec.asset, None);
    }

    #[test]
    fn reads_weight_and_slant() {
        let spec = FontSpec::parse("googlefonts?name=Bebas+Neue&weight=700&italic=1");
        assert_eq!(spec.family, "Bebas Neue");
        assert_eq!(spec.weight, 700);
        assert!(spec.italic);
    }

    #[test]
    fn reads_a_percent_encoded_name() {
        let spec = FontSpec::parse("googlefonts?name=Noto%20Sans%20JP&weight=400");
        assert_eq!(spec.family, "Noto Sans JP");
    }

    #[test]
    fn reads_an_embedded_font() {
        let spec = FontSpec::parse("am-internal:///9f8e7d6c5b4a.png");
        assert_eq!(spec.asset.as_deref(), Some("9f8e7d6c5b4a"));
        assert!(spec.family.is_empty());
    }

    #[test]
    fn reads_a_plain_family() {
        let spec = FontSpec::parse("  Poppins ");
        assert_eq!(spec.family, "Poppins");
        assert_eq!(spec.weight, 400);
    }

    #[test]
    fn the_css_url_carries_weight_only_when_it_is_not_the_default() {
        let plain = FontSpec::parse("googlefonts?name=Inter&weight=400");
        assert!(plain.css_url().ends_with("family=Inter"));

        let bold = FontSpec::parse("googlefonts?name=Inter&weight=700");
        assert!(bold.css_url().ends_with("family=Inter:700"));

        let italic = FontSpec::parse("googlefonts?name=Inter&weight=400&italic=true");
        assert!(italic.css_url().ends_with("family=Inter:400italic"));
    }

    #[test]
    fn the_css_url_escapes_spaces() {
        let spec = FontSpec::parse("googlefonts?name=Shippori+Mincho");
        assert!(spec.css_url().contains("Shippori+Mincho"));
    }

    /// Two real blocks, as the API answers for a variable font: the weight that
    /// was asked for must win, not the first one in the file.
    #[test]
    fn picks_the_requested_weight_out_of_the_css() {
        const CSS: &str = r#"
@font-face {
  font-family: 'Inter';
  font-style: normal;
  font-weight: 400;
  src: url(https://fonts.gstatic.com/s/inter/v13/light.ttf) format('truetype');
}
@font-face {
  font-family: 'Inter';
  font-style: normal;
  font-weight: 700;
  src: url(https://fonts.gstatic.com/s/inter/v13/bold.ttf) format('truetype');
}
"#;
        assert_eq!(
            ttf_url_from_css(CSS, 700).as_deref(),
            Some("https://fonts.gstatic.com/s/inter/v13/bold.ttf")
        );
        assert_eq!(
            ttf_url_from_css(CSS, 400).as_deref(),
            Some("https://fonts.gstatic.com/s/inter/v13/light.ttf")
        );
    }

    #[test]
    fn cache_names_are_stable_and_distinct() {
        let a = FontSpec::parse("googlefonts?name=Shippori+Mincho&weight=400");
        let b = FontSpec::parse("googlefonts?name=Shippori+Mincho&weight=700");
        assert_eq!(a.cache_name(), "Shippori-Mincho-400-upright.ttf");
        assert_ne!(a.cache_name(), b.cache_name());
    }

    /// Every desktop has at least one font; if none resolve, the store is
    /// wired up wrong rather than the machine being empty.
    #[test]
    fn resolves_a_system_font() {
        let store = FontStore::new();
        let candidates = [
            "Arial",
            "Segoe UI",
            "Helvetica",
            "DejaVu Sans",
            "Liberation Sans",
        ];
        let found: Vec<&str> = candidates
            .iter()
            .copied()
            .filter(|name| store.has(&FontSpec::parse(name)))
            .collect();
        assert!(!found.is_empty(), "no system font resolved at all");
        let bytes = store.resolve(&FontSpec::parse(found[0])).expect("bytes");
        assert!(bytes.len() > 1000, "a font should be more than a header");
    }

    #[test]
    fn an_embedded_font_wins_over_a_named_one() {
        let mut store = FontStore::new();
        // Not a real font file: resolution only has to return the bytes.
        store.insert_asset("abc123", vec![1, 2, 3, 4]);
        let spec = FontSpec::parse("am-internal:///abc123.ttf");
        assert_eq!(store.resolve(&spec).as_deref(), Some(&[1u8, 2, 3, 4][..]));
        assert_eq!(store.asset_count(), 1);
    }

    #[test]
    fn missing_fonts_are_reported_once_each() {
        let store = FontStore::new();
        let specs = [
            FontSpec::parse("Definitely Not An Installed Font"),
            FontSpec::parse("Definitely Not An Installed Font"),
            FontSpec::parse("am-internal:///deadbeef.ttf"),
        ];
        let missing = store.missing(specs.iter());
        assert_eq!(
            missing,
            vec![
                "Definitely Not An Installed Font".to_string(),
                "embedded font deadbeef".to_string()
            ]
        );
    }

    /// Opt-in because it needs the network; run with
    /// `cargo test -p am-text -- --ignored`.
    #[test]
    #[ignore = "needs network"]
    fn a_google_font_can_be_fetched_and_then_resolved() {
        use std::process::Command;

        let spec = FontSpec::parse("googlefonts?name=Shippori+Mincho&weight=400");
        let css = Command::new("curl")
            .args(["-sL", "-A", "Mozilla/4.0", &spec.css_url()])
            .output()
            .expect("curl runs");
        let css = String::from_utf8_lossy(&css.stdout);
        let url = ttf_url_from_css(&css, 400).expect("a truetype url in the css");

        let dir = std::env::temp_dir().join("am-text-fetch");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(spec.cache_name());
        let status = Command::new("curl")
            .args(["-sL", "-o"])
            .arg(&path)
            .arg(&url)
            .status()
            .expect("curl runs");
        assert!(status.success());

        let store = FontStore::with_cache(&dir);
        let bytes = store.resolve(&spec).expect("the downloaded face resolves");
        assert!(bytes.len() > 10_000, "got {} bytes", bytes.len());
        let _ = std::fs::remove_file(&path);
    }
}
