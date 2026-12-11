//! Shaping and rasterising.
//!
//! Two steps that are easy to confuse and must not be: **shaping** turns a
//! string into positioned glyph ids — ligatures joined, kerning applied,
//! scripts reordered — and **rasterising** turns those outlines into coverage.
//! Layout alone (measuring each character and adding it up) is not shaping and
//! gives visibly wrong text for anything but simple Latin.

use rustybuzz::{Face as BuzzFace, UnicodeBuffer};
use ttf_parser::{Face as OutlineFace, OutlineBuilder};

/// One glyph, already positioned in pixels relative to the pen at the start of
/// the run. `y` is positive downwards, so a positive offset sits lower.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PlacedGlyph {
    pub id: u16,
    pub x: f32,
    pub y: f32,
    /// Byte offset into the source string that produced this glyph, as
    /// rustybuzz reports it. Used to recover where a wrapped line broke.
    pub cluster: usize,
}

/// A shaped line of text.
#[derive(Clone, Debug)]
pub struct Shaped {
    pub glyphs: Vec<PlacedGlyph>,
    /// Pen advance across the whole run, in pixels.
    pub width: f32,
    /// Distance from the baseline up to the top of the tallest glyph, pixels.
    pub ascent: f32,
    /// And down to the bottom.
    pub descent: f32,
    /// Where the baseline sits if the block is drawn from its top edge.
    pub baseline: f32,
}

impl Shaped {
    pub fn is_empty(&self) -> bool {
        self.glyphs.is_empty()
    }

    /// The height a block of this text occupies.
    pub fn height(&self) -> f32 {
        self.ascent + self.descent
    }
}

/// Shapes `text` at `size_px`.
///
/// Returns `None` when the bytes are not a font this build can read, so a
/// corrupt or unsupported face degrades to "no text" instead of a panic.
pub fn shape(bytes: &[u8], text: &str, size_px: f32) -> Option<Shaped> {
    shape_tracked(bytes, text, size_px, 0.0)
}

/// `shape` with tracking: extra pixels added to every glyph's advance, which is
/// what the `textspacing` effect's `letterspacing` is.
pub fn shape_tracked(bytes: &[u8], text: &str, size_px: f32, tracking: f32) -> Option<Shaped> {
    if text.is_empty() || !size_px.is_finite() || size_px <= 0.0 {
        return None;
    }
    let face = BuzzFace::from_slice(bytes, 0)?;
    let upem = face.units_per_em() as f32;
    if upem <= 0.0 {
        return None;
    }
    let scale = size_px / upem;

    let mut buffer = UnicodeBuffer::new();
    buffer.push_str(text);
    buffer.guess_segment_properties();
    let out = rustybuzz::shape(&face, &[], buffer);

    let infos = out.glyph_infos();
    let positions = out.glyph_positions();

    let mut pen = 0.0f32;
    let mut glyphs = Vec::with_capacity(infos.len());
    let count = infos.len();
    for (index, (info, pos)) in infos.iter().zip(positions).enumerate() {
        let x = pen + pos.x_offset as f32 * scale;
        // Font units are y-up, screen space is y-down.
        let y = -(pos.y_offset as f32) * scale;
        glyphs.push(PlacedGlyph {
            id: info.glyph_id as u16,
            x,
            y,
            cluster: info.cluster as usize,
        });
        // Tracking goes *between* glyphs: adding it after the last one widens
        // the run by one gap and makes centred text look off by half of it.
        pen += pos.x_advance as f32 * scale + if index + 1 < count { tracking } else { 0.0 };
    }

    // Vertical metrics come from the outline face, since rustybuzz's are about
    // shaping rather than about where the ink lands.
    let (ascent, descent) = OutlineFace::parse(bytes, 0)
        .map(|face| {
            let upem = face.units_per_em() as f32;
            let ascender = face.ascender() as f32;
            let descender = face.descender() as f32; // negative
            let s = size_px / upem;
            (ascender * s, -descender * s)
        })
        .unwrap_or((size_px * 0.8, size_px * 0.25));

    Some(Shaped {
        glyphs,
        width: pen,
        ascent,
        descent,
        baseline: ascent,
    })
}

// ------------------------------------------------------------------ layout

/// One line of laid-out text, already offset inside the block.
#[derive(Clone, Debug)]
pub struct TextLine {
    pub shaped: Shaped,
    /// Where this line starts inside the block, in pixels from the left edge.
    pub x: f32,
    /// The source text of this line, already trimmed. Kept because each line is
    /// shaped as its own run — which is what keeps kerning and ligatures intact
    /// — so the glyphs' cluster indices are relative to this slice, not to the
    /// paragraph.
    pub text: String,
}

/// A wrapped, aligned block of text.
#[derive(Clone, Debug)]
pub struct LaidOut {
    pub lines: Vec<TextLine>,
    /// The block's width. Equal to the wrap width when one was given, so
    /// centring has a frame of reference even for a single short line.
    pub width: f32,
    pub height: f32,
    /// Baseline-to-baseline distance.
    pub line_height: f32,
}

impl LaidOut {
    pub fn is_empty(&self) -> bool {
        self.lines.iter().all(|l| l.shaped.is_empty())
    }

    /// The block's lines as plain text, which is what the CLI prints and what
    /// a test asserts against when the question is "did it wrap where I meant".
    pub fn line_texts(&self) -> Vec<String> {
        self.lines.iter().map(|l| l.text.clone()).collect()
    }
}

/// Characters that may be broken between without a space. CJK text has no
/// spaces, so without this a paragraph of Japanese is one unbreakable word.
fn is_cjk(c: char) -> bool {
    matches!(c as u32,
        0x3040..=0x30FF      // hiragana, katakana
        | 0x3400..=0x4DBF    // CJK extension A
        | 0x4E00..=0x9FFF    // CJK unified ideographs
        | 0xF900..=0xFAFF    // compatibility ideographs
        | 0xFF00..=0xFF60    // fullwidth forms
        | 0xAC00..=0xD7AF    // hangul syllables
        | 0x0E00..=0x0E7F    // thai
    )
}

/// `true` at index `i` when a line may *start* at `i`.
fn break_ok(chars: &[char], i: usize) -> bool {
    if i == 0 || i >= chars.len() {
        return false;
    }
    if chars[i - 1] == ' ' || chars[i] == ' ' {
        // A break at a space is fine, but not before it — a line should not
        // begin with the space that ended the previous one.
        return chars[i - 1] == ' ' && chars[i] != ' ';
    }
    is_cjk(chars[i]) || is_cjk(chars[i - 1])
}

/// Shapes `text` into lines no wider than `wrap`, then aligns them.
///
/// Wrapping re-shapes each candidate line instead of summing per-word advances,
/// because kerning and ligatures do not survive cutting a string at arbitrary
/// points. That is O(n²) in the length of the paragraph; the ceiling is a
/// paragraph measured in thousands of characters, noted rather than fixed
/// because no text layer in this format is that long.
pub fn layout(
    bytes: &[u8],
    text: &str,
    size_px: f32,
    wrap: Option<f32>,
    align: am_core::scene::TextAlign,
) -> Option<LaidOut> {
    layout_styled(bytes, text, size_px, wrap, align, 0.0, 1.0)
}

/// `layout` with the two knobs `textspacing` offers: `tracking` in pixels added
/// to each advance, and `line_spacing` as a multiplier on the line height.
pub fn layout_styled(
    bytes: &[u8],
    text: &str,
    size_px: f32,
    wrap: Option<f32>,
    align: am_core::scene::TextAlign,
    tracking: f32,
    line_spacing: f32,
) -> Option<LaidOut> {
    use am_core::scene::TextAlign;

    if text.is_empty() || !size_px.is_finite() || size_px <= 0.0 {
        return None;
    }
    let limit = wrap.filter(|w| w.is_finite() && *w > 0.0);
    let mut pieces: Vec<String> = Vec::new();

    // A literal newline is a forced break and takes priority over wrapping, so
    // each paragraph is wrapped on its own.
    for paragraph in text.split('\n') {
        let chars: Vec<char> = paragraph.chars().collect();
        let mut start = 0usize;
        while start < chars.len() {
            // Skip spaces a break left behind.
            while start < chars.len() && chars[start] == ' ' {
                start += 1;
            }
            if start >= chars.len() {
                break;
            }
            let mut end = chars.len();
            if let Some(limit) = limit {
                // Find the furthest break point that still fits.
                let mut best: Option<usize> = None;
                let mut hard: Option<usize> = None;
                for cand in (start + 1)..=chars.len() {
                    let slice: String = chars[start..cand].iter().collect();
                    let Some(measured) = shape_tracked(bytes, slice.trim_end(), size_px, tracking)
                    else {
                        continue;
                    };
                    if measured.width <= limit {
                        if cand == chars.len() {
                            best = Some(cand);
                            break;
                        }
                        if break_ok(&chars, cand) {
                            best = Some(cand);
                        }
                    } else {
                        // Past the limit: the last good break point wins;
                        // failing that, cut mid-word so long unbreakable runs
                        // still wrap.
                        hard = Some(cand.saturating_sub(1));
                        break;
                    }
                }
                end = best.or(hard).unwrap_or(start + 1).max(start + 1);
            }

            let slice: String = chars[start..end.min(chars.len())].iter().collect();
            let trimmed = slice.trim_end();
            if !trimmed.is_empty() {
                pieces.push(trimmed.to_string());
            }
            start = end.max(start + 1);
        }
    }

    if pieces.is_empty() {
        return None;
    }

    let mut lines: Vec<(String, Shaped)> = Vec::with_capacity(pieces.len());
    for piece in pieces {
        let shaped = shape_tracked(bytes, &piece, size_px, tracking)?;
        lines.push((piece, shaped));
    }

    let line_height = lines
        .first()
        .map(|(_, l)| l.height() * line_spacing.max(0.01))
        .filter(|h| *h > 0.0)
        .unwrap_or(size_px);

    let widest = lines.iter().map(|(_, l)| l.width).fold(0.0f32, f32::max);
    let width = limit.unwrap_or(widest).max(widest);

    let lines = lines
        .into_iter()
        .map(|(text, shaped)| {
            let x = match align {
                TextAlign::Left => 0.0,
                TextAlign::Center => (width - shaped.width) * 0.5,
                TextAlign::Right => width - shaped.width,
            };
            TextLine { shaped, x, text }
        })
        .collect::<Vec<_>>();

    Some(LaidOut {
        height: line_height * lines.len() as f32,
        line_height,
        width,
        lines,
    })
}

/// Rasterises a whole block: every line at its own offset, sharing one mask.
pub fn rasterize_block(bytes: &[u8], block: &LaidOut, pad: u32) -> Option<TextMask> {
    let width = (block.width.ceil() as u32).max(1) + pad * 2;
    let height = (block.height.ceil() as u32).max(1) + pad * 2;
    let mut acc = vec![0.0f32; (width as usize) * (height as usize)];

    for (index, line) in block.lines.iter().enumerate() {
        let baseline = pad as f32 + index as f32 * block.line_height + line.shaped.baseline;
        draw_line(
            &mut acc,
            width,
            height,
            bytes,
            &line.shaped,
            pad as f32 + line.x,
            baseline,
        );
    }

    let coverage = acc
        .into_iter()
        .map(|c| (c.clamp(0.0, 1.0) * 255.0 + 0.5) as u8)
        .collect();
    Some(TextMask {
        width,
        height,
        coverage,
    })
}

/// Draws one shaped line into an accumulated coverage buffer.
fn draw_line(
    acc: &mut [f32],
    width: u32,
    height: u32,
    bytes: &[u8],
    shaped: &Shaped,
    left: f32,
    baseline: f32,
) {
    let Some(face) = OutlineFace::parse(bytes, 0).ok() else {
        return;
    };
    let upem = face.units_per_em() as f32;
    if upem <= 0.0 {
        return;
    }
    let scale = shaped.ascent / face.ascender().max(1) as f32;

    for glyph in &shaped.glyphs {
        let mut polys: Vec<Vec<(f32, f32)>> = Vec::new();
        let mut builder = PathBuilder {
            polys: &mut polys,
            current: Vec::new(),
            map: |x: f32, y: f32| (left + glyph.x + x * scale, baseline - (glyph.y + y * scale)),
        };
        if face
            .outline_glyph(ttf_parser::GlyphId(glyph.id), &mut builder)
            .is_none()
        {
            continue;
        }
        builder.flush();
        fill_nonzero_polys(acc, width, height, &polys);
    }
}

/// An 8-bit coverage mask. One byte per pixel, 0 = nothing, 255 = solid, so it
/// can be multiplied into a layer's alpha without a second channel.
#[derive(Clone, Debug, PartialEq)]
pub struct TextMask {
    pub width: u32,
    pub height: u32,
    pub coverage: Vec<u8>,
}

impl TextMask {
    pub fn at(&self, x: u32, y: u32) -> u8 {
        if x >= self.width || y >= self.height {
            return 0;
        }
        self.coverage[(y as usize) * (self.width as usize) + x as usize]
    }

    pub fn ink_pixels(&self) -> usize {
        self.coverage.iter().filter(|c| **c > 0).count()
    }

    /// Ink bounding box as `(x0, y0, x1, y1)`, inclusive-ish; `None` when there
    /// is no ink at all.
    pub fn ink_bounds(&self) -> Option<(u32, u32, u32, u32)> {
        let (mut x0, mut y0, mut x1, mut y1) = (u32::MAX, u32::MAX, 0, 0);
        let mut any = false;
        for y in 0..self.height {
            for x in 0..self.width {
                if self.at(x, y) > 0 {
                    any = true;
                    x0 = x0.min(x);
                    y0 = y0.min(y);
                    x1 = x1.max(x);
                    y1 = y1.max(y);
                }
            }
        }
        any.then_some((x0, y0, x1, y1))
    }
}

/// Rasterises a single shaped line into a coverage mask.
///
/// A one-line special case of [`rasterize_block`], kept because most callers
/// have a line and not a block.
pub fn rasterize(bytes: &[u8], shaped: &Shaped, pad: u32) -> Option<TextMask> {
    let block = LaidOut {
        lines: vec![TextLine {
            shaped: shaped.clone(),
            x: 0.0,
            text: String::new(),
        }],
        width: shaped.width,
        height: shaped.height(),
        line_height: shaped.height().max(1.0),
    };
    rasterize_block(bytes, &block, pad)
}

/// Flattens quadratic and cubic segments into short lines as it goes, so the
/// filler only ever sees polygons.
struct PathBuilder<'a, F: Fn(f32, f32) -> (f32, f32)> {
    polys: &'a mut Vec<Vec<(f32, f32)>>,
    current: Vec<(f32, f32)>,
    map: F,
}

impl<F: Fn(f32, f32) -> (f32, f32)> PathBuilder<'_, F> {
    fn flush(&mut self) {
        if self.current.len() >= 3 {
            self.polys.push(std::mem::take(&mut self.current));
        } else {
            self.current.clear();
        }
    }

    fn point(&self, x: f32, y: f32) -> (f32, f32) {
        (self.map)(x, y)
    }

    fn last(&self) -> Option<(f32, f32)> {
        self.current.last().copied()
    }
}

impl<F: Fn(f32, f32) -> (f32, f32)> OutlineBuilder for PathBuilder<'_, F> {
    fn move_to(&mut self, x: f32, y: f32) {
        self.flush();
        let p = self.point(x, y);
        self.current.push(p);
    }

    fn line_to(&mut self, x: f32, y: f32) {
        let p = self.point(x, y);
        self.current.push(p);
    }

    fn quad_to(&mut self, x1: f32, y1: f32, x: f32, y: f32) {
        let Some(p0) = self.last() else {
            let p = self.point(x, y);
            self.current.push(p);
            return;
        };
        let p1 = self.point(x1, y1);
        let p2 = self.point(x, y);
        // A fixed subdivision is plenty at the sizes text is drawn at, and it
        // keeps this free of an adaptive-tolerance loop that would need its own
        // tests.
        const STEPS: usize = 10;
        for i in 1..=STEPS {
            let t = i as f32 / STEPS as f32;
            let u = 1.0 - t;
            let x = u * u * p0.0 + 2.0 * u * t * p1.0 + t * t * p2.0;
            let y = u * u * p0.1 + 2.0 * u * t * p1.1 + t * t * p2.1;
            self.current.push((x, y));
        }
    }

    fn curve_to(&mut self, x1: f32, y1: f32, x2: f32, y2: f32, x: f32, y: f32) {
        let Some(p0) = self.last() else {
            let p = self.point(x, y);
            self.current.push(p);
            return;
        };
        let p1 = self.point(x1, y1);
        let p2 = self.point(x2, y2);
        let p3 = self.point(x, y);
        const STEPS: usize = 16;
        for i in 1..=STEPS {
            let t = i as f32 / STEPS as f32;
            let u = 1.0 - t;
            let x = u * u * u * p0.0
                + 3.0 * u * u * t * p1.0
                + 3.0 * u * t * t * p2.0
                + t * t * t * p3.0;
            let y = u * u * u * p0.1
                + 3.0 * u * u * t * p1.1
                + 3.0 * u * t * t * p2.1
                + t * t * t * p3.1;
            self.current.push((x, y));
        }
    }

    fn close(&mut self) {
        self.flush();
    }
}

/// Non-zero winding fill with 4x vertical subsampling and exact horizontal
/// coverage at the span ends.
///
/// Non-zero rather than even-odd because that is what glyph outlines mean: a
/// counter inside an `o` is a second contour wound the other way, and even-odd
/// would also fill any self-overlapping contour.
fn fill_nonzero_polys(acc: &mut [f32], width: u32, height: u32, polys: &[Vec<(f32, f32)>]) {
    const SUBSAMPLES: u32 = 4;
    let w = width as f32;
    let mut crossings: Vec<(f32, i32)> = Vec::new();

    for row in 0..height {
        for s in 0..SUBSAMPLES {
            let y = row as f32 + (s as f32 + 0.5) / SUBSAMPLES as f32;
            crossings.clear();
            for poly in polys {
                if poly.len() < 2 {
                    continue;
                }
                for i in 0..poly.len() {
                    let (x0, y0) = poly[i];
                    let (x1, y1) = poly[(i + 1) % poly.len()];
                    if (y0 <= y) == (y1 <= y) {
                        continue;
                    }
                    let t = (y - y0) / (y1 - y0);
                    crossings.push((x0 + (x1 - x0) * t, if y1 > y0 { 1 } else { -1 }));
                }
            }
            if crossings.is_empty() {
                continue;
            }
            crossings.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));

            let weight = 1.0 / SUBSAMPLES as f32;
            let mut winding = 0;
            let mut start = 0.0f32;
            for (x, dir) in &crossings {
                if winding == 0 {
                    start = *x;
                }
                winding += dir;
                if winding == 0 {
                    add_span(acc, width, row, start, *x, weight, w);
                }
            }
        }
    }
}

/// Adds a horizontal span with fractional pixels at both ends, so a vertical
/// edge that lands mid-pixel is drawn as a partial pixel rather than snapped.
fn add_span(acc: &mut [f32], width: u32, row: u32, x0: f32, x1: f32, weight: f32, w: f32) {
    let x0 = x0.max(0.0);
    let x1 = x1.min(w);
    if x1 <= x0 {
        return;
    }
    let base = (row as usize) * (width as usize);
    let first = x0.floor() as usize;
    let last = (x1.ceil() as usize).min(width as usize);
    for x in first..last {
        let left = x as f32;
        let right = left + 1.0;
        let overlap = (x1.min(right) - x0.max(left)).max(0.0);
        if overlap > 0.0 {
            acc[base + x] += overlap * weight;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A system font, or nothing. The crate ships no font of its own, and
    /// requiring one would make these tests fail on a machine that has none.
    fn font() -> Option<Vec<u8>> {
        ["C:/Windows/Fonts/arial.ttf", "C:/Windows/Fonts/segoeui.ttf"]
            .iter()
            .find_map(|path| std::fs::read(path).ok())
    }

    /// Tracking has to widen the run, and add exactly `tracking` per gap: a
    /// positive control, because a spacing effect that does nothing looks fine
    /// in a screenshot.
    #[test]
    fn tracking_widens_the_run() {
        let Some(bytes) = font() else { return };
        let plain = shape(&bytes, "AVAVA", 100.0).expect("shapes");
        let spaced = shape_tracked(&bytes, "AVAVA", 100.0, 10.0).expect("shapes");
        let gaps = 4.0; // five glyphs, four gaps
        assert!(
            (spaced.width - plain.width - gaps * 10.0).abs() < 1.0,
            "expected {} got {}",
            plain.width + gaps * 10.0,
            spaced.width
        );
    }

    /// Line spacing multiplies the block's height without touching the width.
    #[test]
    fn line_spacing_stretches_the_block() {
        let Some(bytes) = font() else { return };
        let align = am_core::scene::TextAlign::Left;
        let plain =
            layout_styled(&bytes, "one\ntwo", 40.0, None, align, 0.0, 1.0).expect("lays out");
        let loose =
            layout_styled(&bytes, "one\ntwo", 40.0, None, align, 0.0, 2.0).expect("lays out");
        assert!(
            (loose.height - plain.height * 2.0).abs() < 1.0,
            "{} vs {}",
            loose.height,
            plain.height
        );
        assert!(
            (loose.width - plain.width).abs() < 1.0,
            "width is unchanged"
        );
    }
}
