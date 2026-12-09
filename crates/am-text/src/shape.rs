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
    for (info, pos) in infos.iter().zip(positions) {
        let x = pen + pos.x_offset as f32 * scale;
        // Font units are y-up, screen space is y-down.
        let y = -(pos.y_offset as f32) * scale;
        glyphs.push(PlacedGlyph {
            id: info.glyph_id as u16,
            x,
            y,
        });
        pen += pos.x_advance as f32 * scale;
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

/// Rasterises a shaped line into a coverage mask.
///
/// `pad` leaves that many empty pixels around the text box, which is what keeps
/// antialiasing at the edges from being clipped and gives the caller room for
/// effects that sample outside the glyph.
pub fn rasterize(bytes: &[u8], shaped: &Shaped, pad: u32) -> Option<TextMask> {
    let face = OutlineFace::parse(bytes, 0).ok()?;
    let upem = face.units_per_em() as f32;
    if upem <= 0.0 {
        return None;
    }
    let scale = shaped.ascent / face.ascender().max(1) as f32;

    let width = (shaped.width.ceil() as u32).max(1) + pad * 2;
    let height = (shaped.height().ceil() as u32).max(1) + pad * 2;
    let mut acc = vec![0.0f32; (width as usize) * (height as usize)];

    // Both offsets: `pad` keeps the ink off the edge, `baseline` is where the
    // font's own baseline lands.
    let left = pad as f32;
    let baseline = shaped.baseline + pad as f32;
    // Font units are y-up; the mask is y-down, so the transform flips it.
    let to_mask = |x: f32, y: f32| (left + x, baseline - y);

    for glyph in &shaped.glyphs {
        let mut polys: Vec<Vec<(f32, f32)>> = Vec::new();
        let mut builder = PathBuilder {
            polys: &mut polys,
            current: Vec::new(),
            map: |x: f32, y: f32| {
                let (mx, my) = to_mask(glyph.x + x * scale, glyph.y + y * scale);
                (mx, my)
            },
        };
        if face
            .outline_glyph(ttf_parser::GlyphId(glyph.id), &mut builder)
            .is_none()
        {
            continue;
        }
        builder.flush();
        fill_nonzero_polys(&mut acc, width, height, &polys);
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
