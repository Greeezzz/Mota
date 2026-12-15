//! Borders and shadows: what `<border>` and `<shadow>` draw around a layer.
//!
//! Both work from the picture the layer has already made, so they follow
//! letters, shapes and the cut-out of a photo alike. Borders go on first and a
//! shadow is cast by the layer with its borders.

use am_core::scene::{EdgeDirection, EdgeKind, Layer};
use am_render::Frame;

/// An edge as it stands at one moment, in frame pixels.
#[derive(Clone, Copy, Debug)]
pub struct Drawn {
    kind: EdgeKind,
    direction: EdgeDirection,
    /// Straight colour, alpha included.
    color: [f32; 4],
    size: f32,
    offset: [f32; 2],
}

/// The layer's edges at `t` that would show. `scale` is frame pixels to one
/// project pixel.
pub fn of(layer: &Layer, t: f32, scale: f32) -> Vec<Drawn> {
    let mut out: Vec<Drawn> = layer
        .edges
        .iter()
        .filter_map(|edge| {
            let c = edge.color.sample(t);
            let alpha = (c.a * edge.alpha.sample(t)).clamp(0.0, 1.0);
            let size = edge.size.sample(t).max(0.0) * scale;
            let [x, y] = edge.offset.sample(t);
            let shows = alpha > 0.0 && (edge.kind == EdgeKind::Shadow || size > 0.0);
            shows.then_some(Drawn {
                kind: edge.kind,
                direction: edge.direction,
                color: [c.r, c.g, c.b, alpha],
                size,
                offset: [x * scale, y * scale],
            })
        })
        .collect();
    out.sort_by_key(|e| e.kind == EdgeKind::Shadow);
    out
}

/// A rectangle of the frame: columns `x0..x1`, rows `y0..y1`.
#[derive(Clone, Copy)]
struct Area {
    x0: usize,
    y0: usize,
    x1: usize,
    y1: usize,
}

impl Area {
    /// What the layer covers, grown by `by` pixels on every side.
    fn around(frame: &Frame, by: usize) -> Option<Self> {
        let (w, h) = (frame.width as usize, frame.height as usize);
        let (mut x0, mut y0, mut x1, mut y1) = (w, h, 0, 0);
        for (y, row) in frame.data.chunks_exact(w * 4).enumerate() {
            let mut covered = row.chunks_exact(4).map(|px| px[3] > 0);
            let Some(first) = covered.position(|c| c) else {
                continue;
            };
            let last = row
                .chunks_exact(4)
                .rposition(|px| px[3] > 0)
                .unwrap_or(first);
            x0 = x0.min(first);
            x1 = x1.max(last + 1);
            y0 = y0.min(y);
            y1 = y1.max(y + 1);
        }
        (x1 > x0).then(|| Self {
            x0: x0.saturating_sub(by),
            y0: y0.saturating_sub(by),
            x1: (x1 + by).min(w),
            y1: (y1 + by).min(h),
        })
    }

    fn width(&self) -> usize {
        self.x1 - self.x0
    }

    fn height(&self) -> usize {
        self.y1 - self.y0
    }

    fn alpha(&self, frame: &Frame) -> Vec<f32> {
        let w = frame.width as usize;
        let mut out = Vec::with_capacity(self.width() * self.height());
        for y in self.y0..self.y1 {
            for x in self.x0..self.x1 {
                out.push(frame.data[(y * w + x) * 4 + 3] as f32 / 255.0);
            }
        }
        out
    }
}

/// One line of the squared distance transform (Felzenszwalb and Huttenlocher):
/// for every `q`, the least `f[p] + (q - p)^2`.
fn nearest_along(f: &[f32], out: &mut [f32], at: &mut [usize], from: &mut [f32]) {
    let n = f.len();
    let cross = |q: usize, p: usize| {
        ((f[q] + (q * q) as f32) - (f[p] + (p * p) as f32)) / (2.0 * (q as f32 - p as f32))
    };
    let mut k = 0;
    at[0] = 0;
    from[0] = f32::NEG_INFINITY;
    from[1] = f32::INFINITY;
    for q in 1..n {
        let mut s = cross(q, at[k]);
        while s <= from[k] {
            k -= 1;
            s = cross(q, at[k]);
        }
        k += 1;
        at[k] = q;
        from[k] = s;
        from[k + 1] = f32::INFINITY;
    }
    k = 0;
    for (q, out) in out.iter_mut().enumerate() {
        while from[k + 1] < q as f32 {
            k += 1;
        }
        let d = q as f32 - at[k] as f32;
        *out = d * d + f[at[k]];
    }
}

/// How far each pixel is from the nearest one that is `inside`.
fn distance(inside: &[bool], w: usize, h: usize) -> Vec<f32> {
    const FAR: f32 = 1e12;
    let mut grid: Vec<f32> = inside.iter().map(|&i| if i { 0.0 } else { FAR }).collect();
    let long = w.max(h);
    let (mut line, mut out) = (vec![0.0; long], vec![0.0; long]);
    let (mut at, mut from) = (vec![0usize; long], vec![0.0; long + 1]);
    for x in 0..w {
        for y in 0..h {
            line[y] = grid[y * w + x];
        }
        nearest_along(&line[..h], &mut out[..h], &mut at, &mut from);
        for y in 0..h {
            grid[y * w + x] = out[y];
        }
    }
    for row in grid.chunks_exact_mut(w) {
        line[..w].copy_from_slice(row);
        nearest_along(&line[..w], row, &mut at, &mut from);
    }
    grid.iter_mut().for_each(|d| *d = d.sqrt());
    grid
}

fn byte(v: f32) -> u8 {
    (v * 255.0 + 0.5).clamp(0.0, 255.0) as u8
}

fn border(frame: &mut Frame, edge: &Drawn) {
    let (out_by, in_by) = match edge.direction {
        EdgeDirection::Outside => (edge.size, 0.0),
        EdgeDirection::Inside => (0.0, edge.size),
        EdgeDirection::Centered => (edge.size / 2.0, edge.size / 2.0),
    };
    let Some(area) = Area::around(frame, out_by.ceil() as usize + 2) else {
        return;
    };
    let (w, h) = (area.width(), area.height());
    let alpha = area.alpha(frame);
    let solid: Vec<bool> = alpha.iter().map(|&a| a >= 0.5).collect();
    let to_shape = (out_by > 0.0).then(|| distance(&solid, w, h));
    let to_outside = (in_by > 0.0).then(|| {
        let empty: Vec<bool> = solid.iter().map(|&s| !s).collect();
        distance(&empty, w, h)
    });
    let [r, g, b, a] = edge.color;
    let full = frame.width as usize;
    for y in 0..h {
        for x in 0..w {
            let i = y * w + x;
            let px = &mut frame.data[((area.y0 + y) * full + area.x0 + x) * 4..][..4];
            // Under the layer, past its outline.
            if let Some(d) = &to_shape {
                let cover = (out_by + 0.5 - d[i]).clamp(0.0, 1.0) * a * (1.0 - alpha[i]);
                if cover > 0.0 {
                    for (k, c) in [r, g, b, 1.0].into_iter().enumerate() {
                        px[k] = byte(px[k] as f32 / 255.0 + c * cover);
                    }
                }
            }
            // Over the layer, within its outline.
            if let Some(d) = &to_outside {
                let cover = (in_by + 0.5 - d[i]).clamp(0.0, 1.0) * a;
                if cover > 0.0 && alpha[i] > 0.0 {
                    let here = px[3] as f32 / 255.0;
                    for (k, c) in [r, g, b].into_iter().enumerate() {
                        px[k] = byte(px[k] as f32 / 255.0 * (1.0 - cover) + c * here * cover);
                    }
                }
            }
        }
    }
}

/// Averages `2r + 1` neighbours along every row, then turns the grid so that
/// the next call does the columns. Outside the grid is empty.
fn box_rows_turned(grid: &[f32], w: usize, h: usize, r: usize) -> Vec<f32> {
    let mut out = vec![0.0; w * h];
    let norm = 1.0 / (2 * r + 1) as f32;
    for (y, row) in grid.chunks_exact(w).enumerate() {
        let mut sum: f32 = row.iter().take(r).sum();
        for x in 0..w {
            if x + r < w {
                sum += row[x + r];
            }
            if x > r {
                sum -= row[x - r - 1];
            }
            out[x * h + y] = sum * norm;
        }
    }
    out
}

/// Close to a Gaussian of this sigma: three box blurs each way.
fn blur(mut grid: Vec<f32>, w: usize, h: usize, sigma: f32) -> Vec<f32> {
    // Three boxes of radius r have a variance of r(r + 1).
    let r = ((0.25 + sigma * sigma).sqrt() - 0.5).round().max(0.0) as usize;
    if r == 0 {
        return grid;
    }
    for _ in 0..3 {
        grid = box_rows_turned(&grid, w, h, r);
        grid = box_rows_turned(&grid, h, w, r);
    }
    grid
}

/// The shadow's softness for its `size`.
const SIGMA_PER_SIZE: f32 = 0.5;

fn shadow(frame: &mut Frame, edge: &Drawn) {
    let sigma = edge.size * SIGMA_PER_SIZE;
    let [dx, dy] = edge.offset.map(|v| v.round() as isize);
    let reach = (sigma * 3.0).ceil() as usize + dx.unsigned_abs().max(dy.unsigned_abs()) + 2;
    let Some(area) = Area::around(frame, reach) else {
        return;
    };
    let (w, h) = (area.width(), area.height());
    let cast = blur(area.alpha(frame), w, h, sigma);
    let [r, g, b, a] = edge.color;
    let full = frame.width as usize;
    for y in 0..h as isize {
        for x in 0..w as isize {
            let (sx, sy) = (x - dx, y - dy);
            if sx < 0 || sy < 0 || sx >= w as isize || sy >= h as isize {
                continue;
            }
            let cover = cast[sy as usize * w + sx as usize] * a;
            if cover <= 0.001 {
                continue;
            }
            let at = ((area.y0 + y as usize) * full + area.x0 + x as usize) * 4;
            let px = &mut frame.data[at..at + 4];
            let under = cover * (1.0 - px[3] as f32 / 255.0);
            for (k, c) in [r, g, b, 1.0].into_iter().enumerate() {
                px[k] = byte(px[k] as f32 / 255.0 + c * under);
            }
        }
    }
}

/// Puts the edges onto a frame holding one layer and nothing else.
pub fn apply(frame: &mut Frame, edges: &[Drawn]) {
    for edge in edges {
        match edge.kind {
            EdgeKind::Border => border(frame, edge),
            EdgeKind::Shadow => shadow(frame, edge),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A 40 pixel frame with an opaque white square from 15 to 25.
    fn square() -> Frame {
        let mut frame = Frame::new(40, 40);
        for y in 15..25 {
            for x in 15..25 {
                frame.data[(y * 40 + x) * 4..][..4].copy_from_slice(&[255; 4]);
            }
        }
        frame
    }

    fn at(frame: &Frame, x: usize, y: usize) -> [u8; 4] {
        frame.data[(y * 40 + x) * 4..][..4].try_into().unwrap()
    }

    fn edge(kind: EdgeKind, direction: EdgeDirection, size: f32, offset: [f32; 2]) -> Drawn {
        Drawn {
            kind,
            direction,
            color: [1.0, 0.0, 0.0, 1.0],
            size,
            offset,
        }
    }

    #[test]
    fn a_border_goes_the_way_it_says() {
        let mut frame = square();
        apply(&mut frame, &[edge(EdgeKind::Border, EdgeDirection::Outside, 3.0, [0.0; 2])]);
        assert_eq!(at(&frame, 13, 20), [255, 0, 0, 255]);
        assert_eq!(at(&frame, 20, 20), [255; 4]);
        assert_eq!(at(&frame, 9, 20), [0; 4]);

        let mut frame = square();
        apply(&mut frame, &[edge(EdgeKind::Border, EdgeDirection::Inside, 3.0, [0.0; 2])]);
        assert_eq!(at(&frame, 16, 20), [255, 0, 0, 255]);
        assert_eq!(at(&frame, 20, 20), [255; 4]);
        assert_eq!(at(&frame, 13, 20), [0; 4]);
    }

    #[test]
    fn a_shadow_falls_to_the_side_and_under() {
        let mut frame = square();
        apply(&mut frame, &[edge(EdgeKind::Shadow, EdgeDirection::Outside, 0.0, [5.0, 0.0])]);
        assert_eq!(at(&frame, 28, 20), [255, 0, 0, 255]);
        assert_eq!(at(&frame, 20, 20), [255; 4]);
        assert_eq!(at(&frame, 12, 20), [0; 4]);

        // Soft: fading with distance, the same on every side.
        let mut frame = square();
        apply(&mut frame, &[edge(EdgeKind::Shadow, EdgeDirection::Outside, 8.0, [0.0; 2])]);
        let (near, far) = (at(&frame, 26, 20)[3], at(&frame, 31, 20)[3]);
        assert!(near > far && far > 0, "{near} {far}");
        assert_eq!(at(&frame, 13, 20)[3], at(&frame, 26, 20)[3]);
        assert_eq!(at(&frame, 20, 13)[3], at(&frame, 26, 20)[3]);
    }
}
