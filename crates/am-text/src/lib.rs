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

pub mod outline;
pub mod shape;

pub use shape::{
    at_weight, layout, layout_styled, rasterize, rasterize_block, rasterize_block_styled, shape as shape_text,
    CharStyle, LaidOut, PlacedGlyph, Shaped, TextLine, TextMask,
};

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
    /// Which character subsets to ask Google for. `None` means all of them —
    /// see the note on [`FontSpec::css_url`] for why that is the default.
    pub subsets: Option<String>,
}

impl Default for FontSpec {
    fn default() -> Self {
        Self {
            family: String::new(),
            weight: 400,
            italic: false,
            asset: None,
            subsets: None,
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
        // A font the author imported into their phone, known only by the name
        // of the file they picked.
        if let Some(name) = raw.strip_prefix("imported?name=") {
            let stem = match name.rsplit_once('.') {
                Some((stem, ext))
                    if ["ttf", "otf", "ttc"]
                        .iter()
                        .any(|known| ext.eq_ignore_ascii_case(known)) =>
                {
                    stem
                }
                _ => name,
            };
            return Self {
                family: stem.to_string(),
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
                    "subset" | "subsets" if !value.is_empty() => {
                        spec.subsets = Some(decode(value));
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

    /// How this font is named to a person.
    pub fn label(&self) -> String {
        if let Some(asset) = &self.asset {
            format!("embedded font {asset}")
        } else if self.weight == 400 && !self.italic {
            self.family.clone()
        } else {
            format!(
                "{} {} {}",
                self.family,
                self.weight,
                if self.italic { "italic" } else { "upright" }
            )
        }
    }

    /// The request that names this face to Google Fonts.
    ///
    /// `subset` defaults to `all`, and that default matters: without a subset
    /// parameter the API answers with the **Latin face only** — 79 KB for
    /// Shippori Mincho, where the full face is 3.7 MB — and every kanji in the
    /// preset then rasterises as a tofu box. A silent wrong answer is worse
    /// than a big download, so the default asks for everything and a preset can
    /// narrow it with `&subset=latin` if it wants to.
    pub fn css_url(&self) -> String {
        let family = self.family.trim().replace(' ', "+");
        let mut spec = String::from(&family);
        if self.weight != 400 || self.italic {
            spec = format!("{family}:{}", self.weight);
            if self.italic {
                spec.push_str("italic");
            }
        }
        let subsets = self.subsets.as_deref().unwrap_or("all");
        format!("https://fonts.googleapis.com/css?family={spec}&subset={subsets}")
    }

    /// The same request with no subset restriction at all. Used as a retry when
    /// a family rejects `subset=all`.
    pub fn css_url_unrestricted(&self) -> String {
        let mut spec = self.clone();
        spec.subsets = Some(String::new());
        let family = spec.family.trim().replace(' ', "+");
        let mut name = String::from(&family);
        if spec.weight != 400 || spec.italic {
            name = format!("{family}:{}", spec.weight);
            if spec.italic {
                name.push_str("italic");
            }
        }
        format!("https://fonts.googleapis.com/css?family={name}")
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

/// A name reduced to its letters and digits, without a trailing "regular".
fn squash(name: &str) -> String {
    let mut out: String = name
        .chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect();
    if let Some(cut) = out.strip_suffix("regular").map(str::len) {
        out.truncate(cut);
    }
    out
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
        let mut store = Self {
            db: Database::new(),
            assets: HashMap::new(),
            cache_dir: Some(dir.as_ref().to_path_buf()),
        };
        store.refresh();
        store
    }

    /// Reads the installed and downloaded fonts again, for one that arrived
    /// while the program was running. Fonts carried by a package stay.
    pub fn refresh(&mut self) {
        let mut db = Database::new();
        db.load_system_fonts();
        if let Some(dir) = self.cache_dir.as_ref().filter(|dir| dir.is_dir()) {
            db.load_fonts_dir(dir);
        }
        self.db = db;
    }

    /// Adds a font file the store did not know about: a download the user just
    /// picked, or bytes carried inside a package.
    pub fn load_font_bytes(&mut self, data: Vec<u8>) {
        self.db.load_font_data(data);
    }

    /// How many faces the store holds; a cheap way to see whether a load added
    /// anything.
    pub fn face_count(&self) -> usize {
        self.db.len()
    }

    /// Whether a bare family name resolves now. Used to tell a picked file that
    /// worked from one that was simply not a font.
    pub fn has_family(&self, family: &str) -> bool {
        self.has(&FontSpec {
            family: family.to_string(),
            ..Default::default()
        })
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
        let id = self
            .db
            .query(&query)
            .or_else(|| self.loosely(spec))?;
        self.db.with_face_data(id, |data, _index| data.to_vec())
    }

    /// A face whose family, PostScript name or file name is the wanted one
    /// apart from case, spaces and punctuation. A preset may name a font by the
    /// file it came from, which need not be what the font calls itself.
    fn loosely(&self, spec: &FontSpec) -> Option<fontdb::ID> {
        let wanted = squash(&spec.family);
        if wanted.is_empty() {
            return None;
        }
        self.db
            .faces()
            .filter(|face| {
                let file = match &face.source {
                    fontdb::Source::File(path) | fontdb::Source::SharedFile(path, _) => {
                        path.file_stem().and_then(|s| s.to_str())
                    }
                    fontdb::Source::Binary(_) => None,
                };
                face.families
                    .iter()
                    .map(|(name, _)| name.as_str())
                    .chain([face.post_script_name.as_str()])
                    .chain(file)
                    .any(|name| squash(name) == wanted)
            })
            .min_by_key(|face| {
                (
                    (face.style == Style::Italic) != spec.italic,
                    face.weight.0.abs_diff(spec.weight),
                )
            })
            .map(|face| face.id)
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
            .map(FontSpec::label)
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
    fn an_imported_font_is_found_by_its_file_name_after_a_refresh() {
        let dir = std::env::temp_dir().join(format!("mota-fonts-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("temp dir");
        let spec = FontSpec::parse("imported?name=Zz Mota Probe.ttf");
        assert_eq!(spec.label(), "Zz Mota Probe");
        let mut store = FontStore::with_cache(&dir);
        store.insert_asset("abc", vec![1]);
        assert!(!store.has(&spec));
        std::fs::write(dir.join("zz-mota_probe.TTF"), a_font()).expect("writes");
        store.refresh();
        assert!(store.has(&spec));
        assert_eq!(store.asset_count(), 1);
        std::fs::remove_dir_all(&dir).ok();
    }

    /// The picker hands bytes over after start-up, and a bad file has to be
    /// refused rather than counted.
    #[test]
    fn bytes_load_only_when_they_are_a_font() {
        let mut store = FontStore::new();
        let before = store.face_count();
        store.load_font_bytes(vec![0u8; 64]);
        assert_eq!(store.face_count(), before, "garbage added a face");
        store.load_font_bytes(a_font());
        assert!(store.face_count() >= before);
    }

    // ------------------------------------------------------------- shaping

    /// A system font, for tests that need real outlines. Arial is on every
    /// Windows box and the fallbacks cover the rest.
    fn a_font() -> Vec<u8> {
        let store = FontStore::new();
        for name in ["Arial", "Segoe UI", "Helvetica", "DejaVu Sans"] {
            if let Some(bytes) = store.resolve(&FontSpec::parse(name)) {
                return bytes;
            }
        }
        panic!("no usable system font");
    }

    // -------------------------------------------------------------- layout

    use am_core::scene::TextAlign;

    #[test]
    fn without_a_wrap_width_everything_is_one_line() {
        let font = a_font();
        let block = layout(&font, "one line only", 32.0, None, TextAlign::Left).expect("layouts");
        assert_eq!(block.lines.len(), 1);
        assert!(block.width > 0.0);
        assert!((block.height - block.line_height).abs() < 0.01);
    }

    #[test]
    fn a_wrap_width_breaks_into_lines_that_fit() {
        let font = a_font();
        let block = layout(
            &font,
            "the quick brown fox jumps over the lazy dog",
            32.0,
            Some(200.0),
            TextAlign::Left,
        )
        .expect("layouts");
        assert!(block.lines.len() > 1, "should have wrapped");
        for line in &block.lines {
            assert!(
                line.shaped.width <= 200.5,
                "line is {} wide, over the 200 limit",
                line.shaped.width
            );
        }
        assert!(
            (block.width - 200.0).abs() < 0.01,
            "block takes the wrap width"
        );
    }

    #[test]
    fn wrapping_happens_at_spaces_not_inside_words() {
        let font = a_font();
        let block = layout(
            &font,
            "alpha beta gamma delta",
            24.0,
            Some(120.0),
            TextAlign::Left,
        )
        .expect("layouts");
        let texts = block.line_texts();
        assert!(texts.len() > 1, "should have wrapped: {texts:?}");
        for piece in &texts {
            assert!(
                !piece.starts_with(' ') && !piece.ends_with(' '),
                "a line kept its space: {piece:?}"
            );
            assert!(
                "alpha beta gamma delta".contains(piece.as_str()),
                "line {piece:?} is not a slice of the source"
            );
        }
    }

    #[test]
    fn a_word_longer_than_the_wrap_still_wraps() {
        let font = a_font();
        let block = layout(
            &font,
            "supercalifragilisticexpialidocious",
            32.0,
            Some(60.0),
            TextAlign::Left,
        )
        .expect("layouts");
        assert!(block.lines.len() > 1, "an unbreakable word must still wrap");
        for line in &block.lines {
            assert!(line.shaped.width <= 62.0, "line over the limit");
        }
    }

    #[test]
    fn centred_lines_leave_equal_margins() {
        let font = a_font();
        let block = layout(&font, "sharp\nwide", 32.0, None, TextAlign::Center);
        // "sharp\nwide" is one line (no newline handling yet), so use two runs
        // of different widths instead.
        let _ = block;
        let wide = layout(&font, "wwwww", 32.0, None, TextAlign::Center).unwrap();
        let narrow = layout(&font, "i", 32.0, None, TextAlign::Center).unwrap();
        // A single line is its own block, so centring puts it at x = 0. Check
        // the geometry on a wrapped block instead.
        let block = layout(
            &font,
            "wwwww i",
            32.0,
            Some((wide.lines[0].shaped.width + narrow.lines[0].shaped.width) * 0.75),
            TextAlign::Center,
        )
        .expect("layouts");
        assert!(
            block.lines.len() > 1,
            "need two lines to talk about margins"
        );
        for line in &block.lines {
            let left = line.x;
            let right = block.width - line.x - line.shaped.width;
            assert!(
                (left - right).abs() < 1.0,
                "centred line has {left:.1} on the left and {right:.1} on the right"
            );
        }
    }

    #[test]
    fn right_aligned_lines_end_at_the_same_edge() {
        let font = a_font();
        let block = layout(&font, "wwwww i", 32.0, Some(120.0), TextAlign::Right).expect("layouts");
        assert!(block.lines.len() > 1);
        for line in &block.lines {
            let right = line.x + line.shaped.width;
            assert!(
                (right - block.width).abs() < 1.0,
                "line ends at {right:.1}, block is {:.1}",
                block.width
            );
        }
    }

    #[test]
    fn cjk_wraps_without_spaces() {
        let spec = FontSpec::parse("googlefonts?name=Shippori+Mincho&weight=400");
        let Some(bytes) = FontStore::with_cache(default_font_dir()).resolve(&spec) else {
            return;
        };
        // No spaces anywhere: only per-character breaking can wrap this.
        let text = "吾輩は猫である名前はまだ無いどこで生れたかとんと見当がつかぬ";
        let block = layout(&bytes, text, 32.0, Some(200.0), TextAlign::Left).expect("layouts");
        assert!(
            block.lines.len() > 1,
            "CJK must wrap between characters, got one line"
        );
        for line in &block.lines {
            assert!(line.shaped.width <= 202.0, "line over the limit");
        }
        let texts = block.line_texts();
        let rejoined: String = texts.concat();
        assert_eq!(rejoined, text, "wrapping lost or duplicated characters");
    }

    #[test]
    fn a_wrapped_block_rasterises_into_one_mask() {
        let font = a_font();
        let text = "alpha beta gamma delta epsilon";
        let block = layout(&font, text, 28.0, Some(120.0), TextAlign::Left).unwrap();
        assert!(block.lines.len() > 2);
        let mask = rasterize_block(&font, &block, 2).expect("rasterises");
        assert!(mask.ink_pixels() > 200);

        // Ink must appear in more than one band: if the lines were all drawn on
        // top of each other this would fail.
        let bands = (0..block.lines.len())
            .filter(|i| {
                let top = 2 + (i * block.line_height as usize);
                let bottom = (top + block.line_height as usize).min(mask.height as usize);
                (top..bottom).any(|y| (0..mask.width).any(|x| mask.at(x, y as u32) > 0))
            })
            .count();
        assert_eq!(bands, block.lines.len(), "every line should have ink");
    }

    #[test]
    fn a_newline_forces_a_break() {
        let font = a_font();
        let block = layout(&font, "one\ntwo\nthree", 24.0, None, TextAlign::Left).expect("layouts");
        assert_eq!(block.lines.len(), 3);
        assert_eq!(block.line_texts(), vec!["one", "two", "three"]);
    }

    #[test]
    fn a_newline_wraps_each_paragraph_on_its_own() {
        let font = a_font();
        let block = layout(
            &font,
            "alpha beta gamma\nshort",
            24.0,
            Some(90.0),
            TextAlign::Left,
        )
        .expect("layouts");
        let texts = block.line_texts();
        assert!(
            texts.len() > 2,
            "the first paragraph should wrap: {texts:?}"
        );
        assert_eq!(texts.last().map(|s| s.as_str()), Some("short"));
    }

    #[test]
    fn layout_declines_empty_input() {
        let font = a_font();
        assert!(layout(&font, "", 20.0, None, TextAlign::Left).is_none());
        assert!(layout(&font, "   ", 20.0, None, TextAlign::Left).is_none());
        assert!(layout(&font, "x", 0.0, None, TextAlign::Left).is_none());
    }

    #[test]
    fn shaping_a_line_advances_the_pen() {
        let font = a_font();
        let shaped = shape_text(&font, "AV", 100.0).expect("shapes");
        assert_eq!(shaped.glyphs.len(), 2);
        assert!(
            shaped.width > 50.0 && shaped.width < 300.0,
            "two glyphs at 100px should be tens of pixels wide, got {}",
            shaped.width
        );
        assert!(
            shaped.height() > 60.0 && shaped.height() < 200.0,
            "line height at 100px, got {}",
            shaped.height()
        );
        // Kerned pairs are narrower than the sum of the parts; without shaping
        // these two would be exactly equal.
        let a = shape_text(&font, "A", 100.0).unwrap();
        let v = shape_text(&font, "V", 100.0).unwrap();
        assert!(
            shaped.width < a.width + v.width,
            "AV ({}) should be narrower than A+V ({})",
            shaped.width,
            a.width + v.width
        );
    }

    #[test]
    fn glyph_positions_sit_inside_the_line() {
        let font = a_font();
        let shaped = shape_text(&font, "Hello", 40.0).expect("shapes");
        assert_eq!(shaped.glyphs.len(), 5);
        for glyph in &shaped.glyphs {
            assert!(
                glyph.x >= 0.0 && glyph.x < shaped.width,
                "glyph at x={} outside 0..{}",
                glyph.x,
                shaped.width
            );
        }
    }

    #[test]
    fn advance_scales_with_the_requested_size() {
        let font = a_font();
        let small = shape_text(&font, "Wiggle", 20.0).unwrap();
        let big = shape_text(&font, "Wiggle", 80.0).unwrap();
        let ratio = big.width / small.width;
        assert!(
            (ratio - 4.0).abs() < 0.05,
            "four times the size should be four times as wide, got {ratio}"
        );
    }

    #[test]
    fn shaping_declines_the_cases_it_cannot_do() {
        let font = a_font();
        assert!(shape_text(&font, "", 40.0).is_none());
        assert!(shape_text(&font, "x", 0.0).is_none());
        assert!(shape_text(b"not a font at all", "x", 40.0).is_none());
    }

    // -------------------------------------------------------- rasterising

    #[test]
    fn rasterising_a_letter_puts_ink_in_the_right_box() {
        let font = a_font();
        let shaped = shape_text(&font, "A", 100.0).expect("shapes");
        let mask = rasterize(&font, &shaped, 4).expect("rasterises");

        let (x0, y0, x1, y1) = mask.ink_bounds().expect("the A has ink");
        let cap_height = (y1 - y0) as f32;
        assert!(
            cap_height > 55.0 && cap_height < 90.0,
            "cap height at 100px should be around 70, got {cap_height}"
        );
        let ink_width = (x1 - x0) as f32;
        assert!(
            ink_width > 40.0 && ink_width < 100.0,
            "and the glyph should be roughly square, got {ink_width}"
        );
        // Nothing may be clipped by the mask edge. The pad is a margin, not a
        // guarantee: a glyph whose left side bearing is negative legitimately
        // reaches into it, which is why this checks the outer edge and not the
        // pad line.
        assert!(
            x0 > 0 && y0 > 0,
            "ink is clipped at the top-left ({x0},{y0})"
        );
        assert!(
            x1 < mask.width - 1 && y1 < mask.height - 1,
            "ink is clipped at the bottom-right ({x1},{y1}) of {}x{}",
            mask.width,
            mask.height
        );
    }

    #[test]
    fn ink_is_antialiased_rather_than_binary() {
        let font = a_font();
        let mask = rasterize(&font, &shape_text(&font, "S", 64.0).unwrap(), 2).unwrap();
        let partial = mask
            .coverage
            .iter()
            .filter(|c| **c > 8 && **c < 247)
            .count();
        assert!(
            partial > 20,
            "a curve should have soft edges, only {partial} partial pixels"
        );
        assert!(mask.ink_pixels() > partial, "and a solid middle");
    }

    #[test]
    fn a_counter_stays_empty() {
        // Non-zero winding, not even-odd: the hole in an `o` is a contour wound
        // the other way, and it must stay empty.
        let font = a_font();
        let mask = rasterize(&font, &shape_text(&font, "o", 200.0).unwrap(), 2).unwrap();
        let (x0, y0, x1, y1) = mask.ink_bounds().unwrap();
        let centre = mask.at((x0 + x1) / 2, (y0 + y1) / 2);
        assert_eq!(centre, 0, "the middle of an o must be empty");
    }

    #[test]
    fn a_wide_word_is_wider_than_it_is_tall() {
        let font = a_font();
        let shaped = shape_text(&font, "banana", 64.0).unwrap();
        let mask = rasterize(&font, &shaped, 2).unwrap();
        let (x0, y0, x1, y1) = mask.ink_bounds().unwrap();
        assert!(
            (x1 - x0) > (y1 - y0) * 2,
            "six letters at 64px should be much wider than tall"
        );
    }

    #[test]
    fn the_cached_google_font_rasterises_when_it_is_present() {
        // Skipped unless the font was fetched, so the suite does not depend on
        // the network or on a previous run.
        let spec = FontSpec::parse("googlefonts?name=Shippori+Mincho&weight=400");
        let Some(bytes) = FontStore::with_cache(default_font_dir()).resolve(&spec) else {
            return;
        };
        let shaped = shape_text(&bytes, "日本語", 48.0).expect("shapes");
        assert_eq!(shaped.glyphs.len(), 3);
        // A Latin-only subset maps all three to .notdef, which renders as three
        // identical tofu boxes — ink, but the wrong ink. Distinct non-zero ids
        // are the difference between "has a font" and "has the glyphs".
        let ids: Vec<u16> = shaped.glyphs.iter().map(|g| g.id).collect();
        assert!(
            ids.iter().all(|id| *id != 0),
            "kanji fell back to .notdef: {ids:?} — the subset is Latin only"
        );
        assert_eq!(
            ids.len(),
            ids.iter().collect::<std::collections::HashSet<_>>().len(),
            "the three kanji should be three different glyphs: {ids:?}"
        );
        let mask = rasterize(&bytes, &shaped, 2).expect("rasterises");
        assert!(mask.ink_pixels() > 100, "kanji have plenty of ink");
    }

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
        assert!(
            plain.css_url().contains("family=Inter&"),
            "{}",
            plain.css_url()
        );

        let bold = FontSpec::parse("googlefonts?name=Inter&weight=700");
        assert!(bold.css_url().contains("family=Inter:700&"));

        let italic = FontSpec::parse("googlefonts?name=Inter&weight=400&italic=true");
        assert!(italic.css_url().contains("family=Inter:400italic&"));
    }

    /// The default must not be "latin": that is what silently turns every
    /// kanji into a tofu box, because Google answers with a 79 KB Latin face.
    #[test]
    fn the_css_url_asks_for_every_subset_by_default() {
        let spec = FontSpec::parse("googlefonts?name=Shippori+Mincho");
        assert_eq!(spec.subsets, None);
        assert!(
            spec.css_url().ends_with("&subset=all"),
            "{}",
            spec.css_url()
        );

        let narrow = FontSpec::parse("googlefonts?name=Inter&subset=latin");
        assert!(narrow.css_url().ends_with("&subset=latin"));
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
