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

thread_local! {
    static WEIGHT: std::cell::Cell<u16> = const { std::cell::Cell::new(400) };
}

/// Holds a weight in force on this thread until it is dropped.
pub struct WeightGuard(u16);

impl Drop for WeightGuard {
    fn drop(&mut self) {
        WEIGHT.set(self.0);
    }
}

/// Text laid out and drawn while the guard lives uses this weight of a variable
/// font. One file holds every weight of such a font, so the bytes alone do not
/// say which is wanted. A font with a single weight is not affected.
pub fn at_weight(weight: u16) -> WeightGuard {
    WeightGuard(WEIGHT.replace(weight))
}

fn weight_axis() -> (rustybuzz::ttf_parser::Tag, f32) {
    (
        rustybuzz::ttf_parser::Tag::from_bytes(b"wght"),
        f32::from(WEIGHT.get()),
    )
}

fn buzz_face(bytes: &[u8]) -> Option<BuzzFace<'_>> {
    let mut face = BuzzFace::from_slice(bytes, 0)?;
    let (tag, value) = weight_axis();
    face.set_variations(&[rustybuzz::Variation { tag, value }]);
    Some(face)
}

pub(crate) fn outline_face(bytes: &[u8]) -> Option<OutlineFace<'_>> {
    let mut face = OutlineFace::parse(bytes, 0).ok()?;
    let (_, value) = weight_axis();
    face.set_variation(ttf_parser::Tag::from_bytes(b"wght"), value);
    Some(face)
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
    let face = buzz_face(bytes)?;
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
    let (ascent, descent) = outline_face(bytes)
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
        // An empty line is spacing the author typed: it keeps its height.
        if paragraph.trim().is_empty() {
            pieces.push(String::new());
            continue;
        }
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

    if pieces.iter().all(String::is_empty) {
        return None;
    }

    let mut lines: Vec<(String, Shaped)> = Vec::with_capacity(pieces.len());
    for piece in pieces {
        let shaped = if piece.is_empty() {
            // A space has the face's ascent and descent and nothing to draw.
            let mut blank = shape_tracked(bytes, " ", size_px, tracking)?;
            blank.glyphs.clear();
            blank.width = 0.0;
            blank
        } else {
            shape_tracked(bytes, &piece, size_px, tracking)?
        };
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
    rasterize_block_styled(bytes, block, pad, None)
}

/// `rasterize_block` with per-character animation.
///
/// A glyph that has not arrived yet is drawn smaller, turned, moved — and at
/// partial alpha, which is why this can need a scratch buffer: coverage is
/// summed, so a faded glyph has to be rasterised on its own and added at its
/// weight rather than written into the shared buffer.
pub fn rasterize_block_styled(
    bytes: &[u8],
    block: &LaidOut,
    pad: u32,
    style: Option<&CharStyle>,
) -> Option<TextMask> {
    let width = (block.width.ceil() as u32).max(1) + pad * 2;
    let height = (block.height.ceil() as u32).max(1) + pad * 2;
    let mut acc = vec![0.0f32; (width as usize) * (height as usize)];
    let style = style.filter(|s| !s.is_identity());
    let mut scratch = style.map(|_| vec![0.0f32; acc.len()]);

    for (index, line) in block.lines.iter().enumerate() {
        let baseline = pad as f32 + index as f32 * block.line_height + line.shaped.baseline;
        draw_line_styled(
            &mut acc,
            scratch.as_mut(),
            width,
            height,
            bytes,
            &line.shaped,
            &line.text,
            pad as f32 + line.x,
            baseline,
            style,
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

/// `draw_line` with per-character animation.
///
/// `text` is the line's own string, which is what the cluster offsets in the
/// glyphs index into: the character index is what decides how far along a glyph
/// is, and it has to be counted in characters, not bytes.
fn draw_line_styled(
    acc: &mut [f32],
    mut scratch: Option<&mut Vec<f32>>,
    width: u32,
    height: u32,
    bytes: &[u8],
    shaped: &Shaped,
    text: &str,
    left: f32,
    baseline: f32,
    style: Option<&CharStyle>,
) {
    let Some(face) = outline_face(bytes) else {
        return;
    };
    let upem = face.units_per_em() as f32;
    if upem <= 0.0 {
        return;
    }
    let scale = shaped.ascent / face.ascender().max(1) as f32;
    let total = text.chars().count();

    for glyph in &shaped.glyphs {
        // Where this glyph's character sits in the string. `cluster` is a byte
        // offset, so counting characters up to it is the only correct answer.
        let index = text
            .get(..glyph.cluster)
            .map(|s| s.chars().count())
            .unwrap_or(0);
        let amount = style.map(|s| s.amount(index, total)).unwrap_or(1.0);

        let (s_scale, s_stretch, s_angle, s_offset, alpha) = match style {
            Some(s) => (
                1.0 + s.scale * amount,
                1.0 + s.stretch * amount,
                s.angle * amount,
                [s.offset[0] * amount, s.offset[1] * amount],
                1.0 + (s.alpha - 1.0) * amount,
            ),
            None => (1.0, 1.0, 0.0, [0.0, 0.0], 1.0),
        };
        if alpha <= 0.001 {
            continue;
        }

        let (sin, cos) = s_angle.sin_cos();
        // Everything turns about a point a little above the baseline, inside
        // the glyph's own box: that is where a letter looks like it is
        // spinning, rather than being flung around the origin.
        let pivot = -shaped.ascent * 0.32;
        let mut polys: Vec<Vec<(f32, f32)>> = Vec::new();
        let mut builder = PathBuilder {
            polys: &mut polys,
            current: Vec::new(),
            map: |x: f32, y: f32| {
                let lx = (x * scale) * s_scale * s_stretch;
                let dy = (y * scale) * s_scale - pivot;
                let rx = lx * cos - dy * sin;
                let ry = lx * sin + dy * cos;
                (
                    left + glyph.x + rx + s_offset[0],
                    baseline - (glyph.y + ry + pivot) - s_offset[1],
                )
            },
        };
        if face
            .outline_glyph(ttf_parser::GlyphId(glyph.id), &mut builder)
            .is_none()
        {
            continue;
        }
        builder.flush();

        if alpha >= 0.999 {
            fill_nonzero_polys(acc, width, height, &polys);
            continue;
        }
        // Faded: rasterise the glyph alone, then add its weight. Only the box
        // the outlines cover needs clearing, so a page of text stays cheap.
        let Some(buffer) = scratch.as_deref_mut() else {
            continue;
        };
        let (mut x0, mut y0, mut x1, mut y1) = (f32::MAX, f32::MAX, f32::MIN, f32::MIN);
        for poly in &polys {
            for (px, py) in poly {
                x0 = x0.min(*px);
                y0 = y0.min(*py);
                x1 = x1.max(*px);
                y1 = y1.max(*py);
            }
        }
        if !(x0.is_finite() && y0.is_finite() && x1.is_finite() && y1.is_finite()) {
            continue;
        }
        let (cx0, cy0) = (x0.floor().max(0.0) as u32, y0.floor().max(0.0) as u32);
        let (cx1, cy1) = (
            (x1.ceil().max(0.0) as u32).min(width),
            (y1.ceil().max(0.0) as u32).min(height),
        );
        for y in cy0..cy1.min(height) {
            let row = (y as usize) * (width as usize);
            for x in cx0..cx1.min(width) {
                buffer[row + x as usize] = 0.0;
            }
        }
        fill_nonzero_polys(buffer, width, height, &polys);
        for y in cy0..cy1.min(height) {
            let row = (y as usize) * (width as usize);
            for x in cx0..cx1.min(width) {
                acc[row + x as usize] += buffer[row + x as usize] * alpha;
            }
        }
    }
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
    let Some(face) = outline_face(bytes) else {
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

/// Per-character animation, which is what `texttransform` is: each character
/// carries a place in a range, and the ones that have arrived are moved,
/// turned, stretched and faded by however far along they are.
///
/// All of it happens inside the glyph mapper, so the outlines are transformed
/// before they are filled and nothing is resampled.
#[derive(Clone, Copy, Debug)]
pub struct CharStyle {
    /// The range of the string that animates, 0..1 left to right.
    pub start: f32,
    pub end: f32,
    /// Shifts the whole range earlier (negative) or later.
    pub phase: f32,
    pub offset: [f32; 2],
    pub angle: f32,
    pub scale: f32,
    pub stretch: f32,
    /// The alpha a character starts at; 1 means no fade.
    pub alpha: f32,
    pub seed: f32,
    pub random_order: bool,
    pub ease_in: f32,
    pub ease_out: f32,
}

impl Default for CharStyle {
    fn default() -> Self {
        Self {
            start: 0.0,
            end: 1.0,
            phase: 0.0,
            offset: [0.0, 0.0],
            angle: 0.0,
            scale: 0.0,
            stretch: 0.0,
            alpha: 1.0,
            seed: 0.0,
            random_order: false,
            ease_in: 0.0,
            ease_out: 0.0,
        }
    }
}

impl CharStyle {
    /// Whether this style would change anything at all — the renderer skips the
    /// whole per-glyph path when it would not.
    pub fn is_identity(&self) -> bool {
        self.offset == [0.0, 0.0]
            && self.angle == 0.0
            && self.scale == 0.0
            && self.stretch == 0.0
            && self.alpha >= 1.0
    }

    /// How far along character `index` of `total` is, 0..1.
    fn amount(&self, index: usize, total: usize) -> f32 {
        let mut u = if total > 1 {
            index as f32 / (total - 1) as f32
        } else {
            1.0
        };
        if self.random_order {
            // A fixed scramble of the order, so characters arrive in a scatter
            // rather than left to right.
            let mut h = (self.seed as u32)
                .wrapping_mul(0x9E37_79B9)
                .wrapping_add(index as u32 * 0x85EB_CA6B);
            h ^= h >> 15;
            u = (h % 10_000) as f32 / 10_000.0;
        }
        let span = (self.end - self.start).abs().max(1.0e-4);
        let mut p = ((u + self.phase - self.start) / span).clamp(0.0, 1.0);
        if self.ease_in > 0.0 {
            let smooth = p * p * (3.0 - 2.0 * p);
            p += (smooth - p) * self.ease_in.clamp(0.0, 1.0);
        }
        if self.ease_out > 0.0 {
            let out = 1.0 - (1.0 - p) * (1.0 - p);
            p += (out - p) * self.ease_out.clamp(0.0, 1.0);
        }
        p
    }
}

/// Flattens quadratic and cubic segments into short lines as it goes, so the
/// filler only ever sees polygons.
pub(crate) struct PathBuilder<'a, F: Fn(f32, f32) -> (f32, f32)> {
    pub(crate) polys: &'a mut Vec<Vec<(f32, f32)>>,
    pub(crate) current: Vec<(f32, f32)>,
    pub(crate) map: F,
}

impl<F: Fn(f32, f32) -> (f32, f32)> PathBuilder<'_, F> {
    pub(crate) fn flush(&mut self) {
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

    #[test]
    fn a_blank_line_keeps_its_place() {
        let Some(bytes) = font() else { return };
        let block = layout(&bytes, "A\n\nB", 48.0, None, am_core::scene::TextAlign::Left).unwrap();
        assert_eq!(block.line_texts(), ["A", "", "B"]);
        assert!(layout(&bytes, "\n\n", 48.0, None, am_core::scene::TextAlign::Left).is_none());
    }

    #[test]
    fn characters_arriving_one_at_a_time_move_and_fade() {
        let Some(bytes) = font() else { return };
        let block = layout(&bytes, "AWAY", 48.0, None, am_core::scene::TextAlign::Left).unwrap();
        let plain = rasterize_block(&bytes, &block, 2).unwrap();

        // Everything faded and pulled out of place: the whole mask must carry
        // less ink than the same text drawn plainly.
        let style = CharStyle {
            start: 0.0,
            end: 1.0,
            alpha: 0.3,
            scale: -0.4,
            offset: [0.0, 20.0],
            angle: 0.5,
            ..Default::default()
        };
        let styled = rasterize_block_styled(&bytes, &block, 2, Some(&style)).unwrap();
        assert!(styled.ink_pixels() > 20, "still ink");
        assert!(
            sum(&styled) < sum(&plain),
            "faded characters carry less coverage"
        );

        // A style that changes nothing must land on the same pixels as none.
        let identity = CharStyle::default();
        let same = rasterize_block_styled(&bytes, &block, 2, Some(&identity)).unwrap();
        assert_eq!(same, plain, "the identity style is a no-op");
    }

    #[test]
    fn the_last_character_is_the_least_arrived() {
        let Some(bytes) = font() else { return };
        let block = layout(&bytes, "AB", 64.0, None, am_core::scene::TextAlign::Left).unwrap();
        let style = CharStyle {
            start: 0.0,
            end: 1.0,
            scale: -0.95,
            ..Default::default()
        };
        let plain = rasterize_block(&bytes, &block, 2).unwrap();
        let mask = rasterize_block_styled(&bytes, &block, 2, Some(&style)).unwrap();
        let (x0, _, x1, _) = plain.ink_bounds().expect("some ink");
        let cut = (x0 + x1) / 2;
        // Per half, how much ink the style cost. The B is further along the
        // range than the A, so its half is the one that shrinks more.
        let half = |m: &TextMask, left: bool| -> u64 {
            let mut total = 0u64;
            for y in 0..m.height {
                for x in x0..=x1 {
                    if (x < cut) == left {
                        total += m.at(x, y) as u64;
                    }
                }
            }
            total
        };
        let lost_left = half(&plain, true).saturating_sub(half(&mask, true));
        let lost_right = half(&plain, false).saturating_sub(half(&mask, false));
        assert!(
            lost_right > lost_left,
            "the last character should shrink more: lost {lost_left} on the left, {lost_right} on the right"
        );
    }

    fn sum(mask: &TextMask) -> u64 {
        mask.coverage.iter().map(|c| *c as u64).sum()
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

#[cfg(test)]
mod weight_tests {
    use super::*;

    /// Skipped where no variable Roboto is installed.
    #[test]
    fn a_heavier_weight_of_a_variable_font_puts_down_more_ink() {
        let store = crate::FontStore::new();
        let Some(bytes) = store.resolve(&crate::FontSpec::parse(
            "googlefonts?name=Roboto&weight=700",
        )) else {
            return;
        };
        let variable = OutlineFace::parse(&bytes, 0).is_ok_and(|face| face.is_variable());
        if !variable {
            return;
        }
        let ink = |weight| {
            let _held = at_weight(weight);
            let block = layout(&bytes, "NOTES", 80.0, None, Default::default()).unwrap();
            let mask = rasterize_block(&bytes, &block, 2).unwrap();
            let total: u64 = mask.coverage.iter().map(|&a| u64::from(a)).sum();
            (block.width, total)
        };
        let (thin, bold) = (ink(400), ink(700));
        assert!(bold.1 > thin.1 + thin.1 / 10, "400 {thin:?} 700 {bold:?}");
    }
}
