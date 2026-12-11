//! A tiny SVG-path-subset reader: absolute `M`/`L`/`Z` commands.
//!
//! Preset layers carry their geometry as `<path d="M -540 -540 L 540 -540 ...">`,
//! which in practice only ever uses move/line/close. Anything else (curves) is
//! approximated by its end point so the layer still lands in the right place.
//!
//! Lives in `am-core` because two things read it: the renderer (a shape's
//! outline) and the importer (a brush's strokes). Duplicating it in both would
//! be two chances to disagree about what a path is.

/// A closed or open polyline in layer-local coordinates.
#[derive(Debug, Clone, PartialEq)]
pub struct PolyPath {
    pub points: Vec<[f32; 2]>,
    pub closed: bool,
}

impl PolyPath {
    /// Total length, in layer units.
    pub fn length(&self) -> f32 {
        let mut total = 0.0;
        for pair in self.points.windows(2) {
            total += (pair[1][0] - pair[0][0]).hypot(pair[1][1] - pair[0][1]);
        }
        if self.closed && self.points.len() > 2 {
            let (a, b) = (self.points[self.points.len() - 1], self.points[0]);
            total += (b[0] - a[0]).hypot(b[1] - a[1]);
        }
        total
    }

    /// The part of this path between two fractions of its length, as its own
    /// polyline. Ends are interpolated, so a slice of a two-point line has two
    /// points and the same shape as the piece it was cut from.
    pub fn slice(&self, from: f32, to: f32) -> PolyPath {
        let (from, to) = (from.clamp(0.0, 1.0), to.clamp(0.0, 1.0));
        let (from, to) = if from <= to { (from, to) } else { (to, from) };
        let total = self.length();
        if total <= 0.0 || self.points.len() < 2 {
            return self.clone();
        }
        let mut out: Vec<[f32; 2]> = Vec::new();
        let mut walked = 0.0;
        for pair in self.points.windows(2) {
            let (a, b) = (pair[0], pair[1]);
            let seg = (b[0] - a[0]).hypot(b[1] - a[1]);
            if seg <= 0.0 {
                continue;
            }
            let enter = (from * total - walked) / seg;
            let leave = (to * total - walked) / seg;
            if leave < 0.0 {
                break;
            }
            if enter > 1.0 {
                walked += seg;
                continue;
            }
            let at = |k: f32| [a[0] + (b[0] - a[0]) * k, a[1] + (b[1] - a[1]) * k];
            if out.is_empty() {
                out.push(at(enter.clamp(0.0, 1.0)));
            }
            out.push(at(leave.clamp(0.0, 1.0)));
            walked += seg;
        }
        PolyPath {
            points: out,
            closed: false,
        }
    }
}

/// Parses `d` into one polyline. Subpaths after the first are appended, since
/// the player draws them as a single shape.
pub fn parse(d: &str) -> Option<PolyPath> {
    let mut points: Vec<[f32; 2]> = Vec::new();
    let mut closed = false;
    let mut current = [0.0f32, 0.0f32];
    let mut start = [0.0f32, 0.0f32];
    let mut cmd = ' ';

    let tokens = tokenize(d);
    let mut i = 0;
    while i < tokens.len() {
        match &tokens[i] {
            Token::Command(c) => {
                cmd = *c;
                i += 1;
                if cmd == 'z' || cmd == 'Z' {
                    closed = true;
                    current = start;
                    if !points.contains(&start) {
                        points.push(start);
                    }
                }
            }
            Token::Number(_) => {
                let n = |k: usize| -> f32 {
                    match tokens.get(i + k) {
                        Some(Token::Number(v)) => *v,
                        _ => 0.0,
                    }
                };
                match cmd {
                    'M' | 'm' => {
                        let mut p = [n(0), n(1)];
                        if cmd == 'm' {
                            p = [current[0] + p[0], current[1] + p[1]];
                        }
                        current = p;
                        start = p;
                        points.push(p);
                        cmd = if cmd == 'm' { 'l' } else { 'L' };
                        i += 2;
                    }
                    'L' | 'l' => {
                        let mut p = [n(0), n(1)];
                        if cmd == 'l' {
                            p = [current[0] + p[0], current[1] + p[1]];
                        }
                        current = p;
                        points.push(p);
                        i += 2;
                    }
                    'H' | 'h' => {
                        let x = n(0);
                        current = [if cmd == 'h' { current[0] + x } else { x }, current[1]];
                        points.push(current);
                        i += 1;
                    }
                    'V' | 'v' => {
                        let y = n(0);
                        current = [current[0], if cmd == 'v' { current[1] + y } else { y }];
                        points.push(current);
                        i += 1;
                    }
                    'Q' | 'q' | 'T' | 't' => {
                        // A quadratic curve's end point is what the player's
                        // bounding box cares about; the bend is dropped.
                        let mut p = [n(2), n(3)];
                        if cmd == 'q' || cmd == 't' {
                            p = [current[0] + p[0], current[1] + p[1]];
                        }
                        current = p;
                        points.push(p);
                        i += 4;
                    }
                    'C' | 'c' | 'S' | 's' => {
                        let mut p = [n(4), n(5)];
                        if cmd == 'c' || cmd == 's' {
                            p = [current[0] + p[0], current[1] + p[1]];
                        }
                        current = p;
                        points.push(p);
                        i += 6;
                    }
                    _ => {
                        i += 1;
                        continue;
                    }
                }
            }
        }
    }

    if points.len() < 2 {
        return None;
    }
    Some(PolyPath { points, closed })
}

enum Token {
    Command(char),
    Number(f32),
}

fn tokenize(d: &str) -> Vec<Token> {
    let mut out = Vec::new();
    let bytes = d.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let c = bytes[i] as char;
        if c.is_ascii_alphabetic() {
            out.push(Token::Command(c));
            i += 1;
            continue;
        }
        if c.is_ascii_whitespace() || c == ',' {
            i += 1;
            continue;
        }
        let start = i;
        if c == '-' || c == '+' {
            i += 1;
        }
        while i < bytes.len()
            && ((bytes[i] as char).is_ascii_digit() || bytes[i] == b'.' || bytes[i] == b'e')
        {
            i += 1;
            // An exponent's sign is part of the number.
            if (bytes[i - 1] == b'e' || bytes[i - 1] == b'E')
                && i < bytes.len()
                && (bytes[i] == b'-' || bytes[i] == b'+')
            {
                i += 1;
            }
        }
        if let Ok(v) = d[start..i].parse::<f32>() {
            out.push(Token::Number(v));
        }
    }
    out
}
