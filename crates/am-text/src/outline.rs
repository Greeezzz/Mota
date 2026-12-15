//! Letters as vector outlines: the same glyphs the rasteriser fills, handed
//! back as polygons, so a text layer can become shapes.
//!
//! A letter with a hole in it (O, A, 8) is several contours. A shape layer
//! takes one polyline, so each hole is joined to the outline around it by a
//! bridge that goes there and back: filled by winding it leaves the hole open
//! and the bridge has no width.

use crate::shape::{LaidOut, PathBuilder};
use ttf_parser::OutlineBuilder;

type Point = [f32; 2];

/// What `glyph_polygons` makes of a block of text.
pub struct Outlined {
    /// One entry per piece of ink that stands alone, in picture pixels: the
    /// same space as the mask `rasterize_block_styled` draws, from its top left.
    pub polygons: Vec<Vec<Point>>,
    /// The size of that picture, so a layer can centre it.
    pub width: f32,
    pub height: f32,
}

/// The outlines of every glyph of a laid-out block, placed as `rasterize_block`
/// places them, with `pad` pixels around.
pub fn glyph_polygons(bytes: &[u8], block: &LaidOut, pad: u32) -> Option<Outlined> {
    let face = crate::shape::outline_face(bytes)?;
    if face.units_per_em() == 0 {
        return None;
    }
    let mut polygons = Vec::new();
    for (index, line) in block.lines.iter().enumerate() {
        let baseline = pad as f32 + index as f32 * block.line_height + line.shaped.baseline;
        let left = pad as f32 + line.x;
        let scale = line.shaped.ascent / face.ascender().max(1) as f32;
        for glyph in &line.shaped.glyphs {
            let mut contours: Vec<Vec<(f32, f32)>> = Vec::new();
            let mut builder = PathBuilder {
                polys: &mut contours,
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
            let rings: Vec<Vec<Point>> = contours
                .into_iter()
                .map(|c| c.into_iter().map(|(x, y)| [x, y]).collect())
                .collect();
            polygons.extend(join_holes(rings));
        }
    }
    Some(Outlined {
        polygons,
        width: (block.width.ceil() as u32).max(1) as f32 + pad as f32 * 2.0,
        height: (block.height.ceil() as u32).max(1) as f32 + pad as f32 * 2.0,
    })
}

fn area(ring: &[Point]) -> f32 {
    let mut sum = 0.0;
    for i in 0..ring.len() {
        let (a, b) = (ring[i], ring[(i + 1) % ring.len()]);
        sum += a[0] * b[1] - b[0] * a[1];
    }
    sum / 2.0
}

fn holds(ring: &[Point], p: Point) -> bool {
    let mut inside = false;
    let mut j = ring.len() - 1;
    for i in 0..ring.len() {
        let (a, b) = (ring[i], ring[j]);
        if (a[1] > p[1]) != (b[1] > p[1])
            && p[0] < (b[0] - a[0]) * (p[1] - a[1]) / (b[1] - a[1]) + a[0]
        {
            inside = !inside;
        }
        j = i;
    }
    inside
}

/// Whether the open segments `a-b` and `c-d` cross.
fn crosses(a: Point, b: Point, c: Point, d: Point) -> bool {
    let side = |p: Point, q: Point, r: Point| (q[0] - p[0]) * (r[1] - p[1]) - (q[1] - p[1]) * (r[0] - p[0]);
    let (d1, d2) = (side(a, b, c), side(a, b, d));
    let (d3, d4) = (side(c, d, a), side(c, d, b));
    ((d1 > 1e-6 && d2 < -1e-6) || (d1 < -1e-6 && d2 > 1e-6))
        && ((d3 > 1e-6 && d4 < -1e-6) || (d3 < -1e-6 && d4 > 1e-6))
}

fn clear(from: Point, to: Point, rings: &[&[Point]]) -> bool {
    rings.iter().all(|ring| {
        (0..ring.len()).all(|i| !crosses(from, to, ring[i], ring[(i + 1) % ring.len()]))
    })
}

/// Contours of one glyph in, one polygon per piece of ink out, each hole
/// joined into the outline that holds it.
pub fn join_holes(rings: Vec<Vec<Point>>) -> Vec<Vec<Point>> {
    let rings: Vec<Vec<Point>> = rings.into_iter().filter(|r| r.len() >= 3).collect();
    let Some(biggest) = rings
        .iter()
        .map(|r| area(r))
        .max_by(|a, b| a.abs().total_cmp(&b.abs()))
    else {
        return Vec::new();
    };
    let outer_sign = biggest.signum();
    let (mut outers, mut holes): (Vec<Vec<Point>>, Vec<Vec<Point>>) =
        rings.into_iter().partition(|r| area(r).signum() == outer_sign);
    // Each hole goes to the smallest outline round it. Largest holes first, so
    // a bridge is not cut by one that has not been joined yet.
    holes.sort_by(|a, b| area(b).abs().total_cmp(&area(a).abs()));
    let sizes: Vec<f32> = outers.iter().map(|o| area(o).abs()).collect();
    let mut owned: Vec<Vec<Vec<Point>>> = vec![Vec::new(); outers.len()];
    for hole in holes {
        let home = (0..outers.len())
            .filter(|&i| holds(&outers[i], hole[0]))
            .min_by(|&a, &b| sizes[a].total_cmp(&sizes[b]));
        if let Some(i) = home {
            owned[i].push(hole);
        }
    }
    for (outer, mine) in outers.iter_mut().zip(owned) {
        let mut pending = mine;
        while let Some(hole) = pending.pop() {
            let mut pairs: Vec<(f32, usize, usize)> = Vec::new();
            for (hi, h) in hole.iter().enumerate() {
                for (oi, o) in outer.iter().enumerate() {
                    pairs.push(((h[0] - o[0]).hypot(h[1] - o[1]), hi, oi));
                }
            }
            pairs.sort_by(|a, b| a.0.total_cmp(&b.0));
            let others: Vec<&[Point]> = pending.iter().map(|r| r.as_slice()).collect();
            let mut all: Vec<&[Point]> = vec![outer.as_slice(), hole.as_slice()];
            all.extend(others);
            let pick = pairs
                .iter()
                .find(|&&(_, hi, oi)| clear(hole[hi], outer[oi], &all));
            let &(_, hi, oi) = pick.unwrap_or(&pairs[0]);
            let mut joined: Vec<Point> = outer[..=oi].to_vec();
            for k in 0..=hole.len() {
                joined.push(hole[(hi + k) % hole.len()]);
            }
            joined.extend_from_slice(&outer[oi..]);
            *outer = joined;
        }
    }
    outers
}

#[cfg(test)]
mod tests {
    use super::*;

    fn square(x0: f32, y0: f32, x1: f32, y1: f32, clockwise: bool) -> Vec<Point> {
        let mut r = vec![[x0, y0], [x1, y0], [x1, y1], [x0, y1]];
        if !clockwise {
            r.reverse();
        }
        r
    }

    #[test]
    fn a_hole_is_joined_into_its_outline_and_stays_open() {
        let ring = join_holes(vec![
            square(0.0, 0.0, 10.0, 10.0, true),
            square(3.0, 3.0, 7.0, 7.0, false),
        ]);
        assert_eq!(ring.len(), 1);
        // 100 of ink less 16 of hole; the bridge adds nothing.
        assert!((area(&ring[0]).abs() - 84.0).abs() < 1e-3, "{}", area(&ring[0]));
    }

    #[test]
    fn separate_pieces_stay_separate_and_an_island_in_a_hole_is_its_own() {
        let out = join_holes(vec![
            square(0.0, 0.0, 10.0, 10.0, true),
            square(20.0, 0.0, 24.0, 4.0, true),
            square(2.0, 2.0, 8.0, 8.0, false),
            square(4.0, 4.0, 6.0, 6.0, true),
        ]);
        let mut areas: Vec<f32> = out.iter().map(|r| area(r).abs()).collect();
        areas.sort_by(|a, b| a.total_cmp(b));
        assert_eq!(areas.len(), 3, "{areas:?}");
        assert!((areas[0] - 4.0).abs() < 1e-3 && (areas[1] - 16.0).abs() < 1e-3 && (areas[2] - 64.0).abs() < 1e-3, "{areas:?}");
    }
}
