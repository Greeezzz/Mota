//! A tiny SVG-path-subset reader: absolute `M`/`L`/`Z` commands.
//!
//! Preset layers carry their geometry as `<path d="M -540 -540 L 540 -540 ...">`,
//! which in practice only ever uses move/line/close. Anything else (curves) is
//! approximated by its end point so the layer still lands in the right place.

/// A closed or open polyline in layer-local coordinates.
#[derive(Debug, Clone, PartialEq)]
pub struct PolyPath {
    pub points: Vec<[f32; 2]>,
    pub closed: bool,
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
                        let rel = cmd == 'm';
                        let p = if rel {
                            [current[0] + n(0), current[1] + n(1)]
                        } else {
                            [n(0), n(1)]
                        };
                        points.push(p);
                        start = p;
                        current = p;
                        // Subsequent coordinate pairs after a moveto are linetos.
                        cmd = if rel { 'l' } else { 'L' };
                        i += 2;
                    }
                    'L' | 'l' => {
                        let rel = cmd == 'l';
                        let p = if rel {
                            [current[0] + n(0), current[1] + n(1)]
                        } else {
                            [n(0), n(1)]
                        };
                        points.push(p);
                        current = p;
                        i += 2;
                    }
                    'H' | 'h' => {
                        let rel = cmd == 'h';
                        current[0] = if rel { current[0] + n(0) } else { n(0) };
                        points.push(current);
                        i += 1;
                    }
                    'V' | 'v' => {
                        let rel = cmd == 'v';
                        current[1] = if rel { current[1] + n(0) } else { n(0) };
                        points.push(current);
                        i += 1;
                    }
                    'C' | 'c' | 'S' | 's' | 'Q' | 'q' => {
                        // Approximate a curve by its end point.
                        let rel = cmd.is_ascii_lowercase();
                        let p = if rel {
                            [current[0] + n(4), current[1] + n(5)]
                        } else {
                            [n(4), n(5)]
                        };
                        points.push(p);
                        current = p;
                        i += 6;
                    }
                    'T' | 't' => {
                        let rel = cmd == 't';
                        let p = if rel {
                            [current[0] + n(0), current[1] + n(1)]
                        } else {
                            [n(0), n(1)]
                        };
                        points.push(p);
                        current = p;
                        i += 2;
                    }
                    'A' | 'a' => {
                        let rel = cmd == 'a';
                        let p = if rel {
                            [current[0] + n(5), current[1] + n(6)]
                        } else {
                            [n(5), n(6)]
                        };
                        points.push(p);
                        current = p;
                        i += 7;
                    }
                    _ => i += 1,
                }
            }
        }
    }

    if points.len() < 2 {
        return None;
    }
    Some(PolyPath { points, closed })
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Token {
    Command(char),
    Number(f32),
}

fn tokenize(d: &str) -> Vec<Token> {
    let mut out = Vec::new();
    let bytes: Vec<char> = d.chars().collect();
    let mut i = 0;
    while i < bytes.len() {
        let c = bytes[i];
        if c.is_ascii_alphabetic() {
            out.push(Token::Command(c));
            i += 1;
        } else if c.is_ascii_digit() || c == '-' || c == '+' || c == '.' {
            let start = i;
            i += 1;
            while i < bytes.len()
                && (bytes[i].is_ascii_digit()
                    || bytes[i] == '.'
                    || bytes[i] == '-'
                    || bytes[i] == '+'
                    || bytes[i] == 'e'
                    || bytes[i] == 'E')
            {
                // A '-' or '+' after a digit starts the next number.
                if (bytes[i] == '-' || bytes[i] == '+') && i > start {
                    break;
                }
                i += 1;
            }
            let s: String = bytes[start..i].iter().collect();
            if let Ok(v) = s.parse::<f32>() {
                out.push(Token::Number(v));
            }
        } else {
            i += 1;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_a_preset_rectangle() {
        let p = parse("M -540.0 -540.0L 540.0 -540.0L 540.0 540.0L -540.0 540.0L -540.0 -540.0Z")
            .unwrap();
        assert_eq!(p.points.len(), 5);
        assert!(p.closed);
        assert_eq!(p.points[0], [-540.0, -540.0]);
        assert_eq!(p.points[2], [540.0, 540.0]);
    }

    #[test]
    fn parses_relative_commands() {
        let p = parse("m 0 0 l 10 0 l 0 10 z").unwrap();
        assert_eq!(p.points, vec![[0.0, 0.0], [10.0, 0.0], [10.0, 10.0]]);
    }

    #[test]
    fn implicit_lineto_after_moveto() {
        let p = parse("M 0 0 10 0 10 10").unwrap();
        assert_eq!(p.points.len(), 3);
        assert_eq!(p.points[1], [10.0, 0.0]);
    }

    #[test]
    fn horizontal_and_vertical() {
        let p = parse("M 0 0 H 10 V 10").unwrap();
        assert_eq!(p.points, vec![[0.0, 0.0], [10.0, 0.0], [10.0, 10.0]]);
    }

    #[test]
    fn negative_numbers_without_separators() {
        let p = parse("M0 0L-10-10").unwrap();
        assert_eq!(p.points, vec![[0.0, 0.0], [-10.0, -10.0]]);
    }

    #[test]
    fn too_few_points_is_none() {
        assert!(parse("M 0 0").is_none());
        assert!(parse("").is_none());
    }
}
