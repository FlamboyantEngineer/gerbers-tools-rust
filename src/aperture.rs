//! Apertures: standard templates, aperture macros, and the geometry they flash.
//!
//! Geometry here is in nanometres, relative to the flash point, before the aperture
//! transformations (`LM`, `LR`, `LS`) are applied.

use std::collections::HashMap;

use ecad_model::geometry::{Contour, Coord, PathSegment, Point};

/// One filled piece of an aperture.
#[derive(Debug, Clone, PartialEq)]
pub enum Piece {
    /// A disc.
    Circle {
        /// Center.
        center: Point,
        /// Radius.
        radius: Coord,
    },
    /// A polygon with holes.
    Outline {
        /// Outer boundary.
        outline: Contour,
        /// Holes.
        holes: Vec<Contour>,
    },
}

/// A piece and whether it adds (dark) or removes (clear) material.
pub type Exposed = (Piece, bool);

/// A defined aperture.
#[derive(Debug, Clone, PartialEq)]
pub enum Aperture {
    /// Circle of `diameter`, with an optional round hole.
    Circle {
        /// Diameter.
        diameter: Coord,
        /// Hole diameter.
        hole: Option<Coord>,
    },
    /// Rectangle.
    Rect {
        /// Width.
        w: Coord,
        /// Height.
        h: Coord,
        /// Hole diameter.
        hole: Option<Coord>,
    },
    /// Obround (stadium).
    Obround {
        /// Width.
        w: Coord,
        /// Height.
        h: Coord,
        /// Hole diameter.
        hole: Option<Coord>,
    },
    /// Regular polygon.
    Polygon {
        /// Outer diameter.
        diameter: Coord,
        /// Number of vertices, 3 to 12.
        vertices: u32,
        /// Rotation in degrees.
        rotation: f64,
        /// Hole diameter.
        hole: Option<Coord>,
    },
    /// An instantiated macro: its pieces are computed at definition time.
    Macro(Vec<Exposed>),
    /// An aperture block (`AB`): graphics captured as an aperture, by index range in a
    /// block store.
    Block(usize),
}

impl Aperture {
    /// The stroke width a draw with this aperture produces, for circular apertures; otherwise
    /// the smaller side.
    pub fn draw_width(&self) -> Coord {
        match *self {
            Aperture::Circle { diameter, .. } | Aperture::Polygon { diameter, .. } => diameter,
            Aperture::Rect { w, h, .. } | Aperture::Obround { w, h, .. } => w.min(h),
            Aperture::Macro(_) | Aperture::Block(_) => 0,
        }
    }

    /// The flashed geometry.
    pub fn pieces(&self) -> Vec<Exposed> {
        let hole_of = |h: Option<Coord>| {
            h.filter(|&d| d > 0)
                .map(|d| Contour::circle(Point::ZERO, d / 2))
                .into_iter()
                .collect::<Vec<_>>()
        };
        match self {
            Aperture::Circle { diameter, hole } => match hole.filter(|&d| d > 0) {
                None => vec![(
                    Piece::Circle {
                        center: Point::ZERO,
                        radius: diameter / 2,
                    },
                    true,
                )],
                Some(_) => vec![(
                    Piece::Outline {
                        outline: Contour::circle(Point::ZERO, diameter / 2),
                        holes: hole_of(*hole),
                    },
                    true,
                )],
            },
            Aperture::Rect { w, h, hole } => vec![(
                Piece::Outline {
                    outline: Contour::rect(Point::new(-w / 2, -h / 2), Point::new(w / 2, h / 2)),
                    holes: hole_of(*hole),
                },
                true,
            )],
            Aperture::Obround { w, h, hole } => {
                vec![(
                    Piece::Outline {
                        outline: obround(*w, *h),
                        holes: hole_of(*hole),
                    },
                    true,
                )]
            }
            Aperture::Polygon {
                diameter,
                vertices,
                rotation,
                hole,
            } => {
                let n = (*vertices).clamp(3, 12);
                let r = *diameter as f64 / 2.0;
                let pts: Vec<Point> = (0..n)
                    .map(|i| {
                        let a = (rotation + 360.0 * f64::from(i) / f64::from(n)).to_radians();
                        Point::from_f64(r * a.cos(), r * a.sin())
                    })
                    .collect();
                vec![(
                    Piece::Outline {
                        outline: Contour::from_points(&pts),
                        holes: hole_of(*hole),
                    },
                    true,
                )]
            }
            Aperture::Macro(p) => p.clone(),
            Aperture::Block(_) => Vec::new(),
        }
    }
}

/// A stadium of `w` by `h` centered on the origin.
pub fn obround(w: Coord, h: Coord) -> Contour {
    if w == h {
        return Contour::circle(Point::ZERO, w / 2);
    }
    if w > h {
        let r = h / 2;
        let x = w / 2 - r;
        Contour {
            start: Point::new(-x, -r),
            segments: vec![
                PathSegment::Line {
                    to: Point::new(x, -r),
                },
                PathSegment::Arc {
                    center: Point::new(x, 0),
                    to: Point::new(x, r),
                    sweep: 180.0,
                },
                PathSegment::Line {
                    to: Point::new(-x, r),
                },
                PathSegment::Arc {
                    center: Point::new(-x, 0),
                    to: Point::new(-x, -r),
                    sweep: 180.0,
                },
            ],
        }
    } else {
        let r = w / 2;
        let y = h / 2 - r;
        Contour {
            start: Point::new(r, -y),
            segments: vec![
                PathSegment::Line {
                    to: Point::new(r, y),
                },
                PathSegment::Arc {
                    center: Point::new(0, y),
                    to: Point::new(-r, y),
                    sweep: 180.0,
                },
                PathSegment::Line {
                    to: Point::new(-r, -y),
                },
                PathSegment::Arc {
                    center: Point::new(0, -y),
                    to: Point::new(r, -y),
                    sweep: 180.0,
                },
            ],
        }
    }
}

/// An aperture macro body: statements separated by `*`.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Macro {
    /// Statements, without the trailing `*`.
    pub statements: Vec<String>,
}

impl Macro {
    /// Evaluates the macro with `params` ($1, $2, …). `to_nm` converts file units.
    pub fn instantiate(&self, params: &[f64], to_nm: f64) -> Vec<Exposed> {
        let mut vars: HashMap<u32, f64> = params
            .iter()
            .enumerate()
            .map(|(i, &v)| (i as u32 + 1, v))
            .collect();
        let mut out: Vec<Exposed> = Vec::new();
        for st in &self.statements {
            let st = st.trim();
            if st.is_empty()
                || st.starts_with('0')
                    && (st.len() == 1 || st.as_bytes()[1] == b' ' || st.as_bytes()[1] == b',')
            {
                continue; // comment primitive
            }
            if let Some(rest) = st.strip_prefix('$') {
                if let Some((var, expr)) = rest.split_once('=')
                    && let Ok(n) = var.trim().parse::<u32>()
                {
                    let v = eval(expr, &vars);
                    vars.insert(n, v);
                }
                continue;
            }
            let args: Vec<f64> = st.split(',').map(|a| eval(a, &vars)).collect();
            let code = args.first().copied().unwrap_or(-1.0) as i32;
            let a = |i: usize| args.get(i).copied().unwrap_or(0.0);
            let nm = |v: f64| (v * to_nm).round() as Coord;
            let p = |x: f64, y: f64| Point::from_f64(x * to_nm, y * to_nm);
            let rot_pts = |pts: Vec<Point>, deg: f64| -> Vec<Point> {
                if deg == 0.0 {
                    pts
                } else {
                    pts.into_iter()
                        .map(|q| q.rotated(Point::ZERO, deg))
                        .collect()
                }
            };
            let piece = match code {
                1 => {
                    let center = p(a(3), a(4)).rotated(Point::ZERO, a(5));
                    Some((
                        Piece::Circle {
                            center,
                            radius: nm(a(2) / 2.0),
                        },
                        a(1) != 0.0,
                    ))
                }
                20 | 2 => {
                    // Vector line: width, start, end, rotation about the origin.
                    let (w, s, e) = (a(2) * to_nm, p(a(3), a(4)), p(a(5), a(6)));
                    let (dx, dy) = ((e.x - s.x) as f64, (e.y - s.y) as f64);
                    let len = dx.hypot(dy);
                    if len == 0.0 {
                        None
                    } else {
                        let (nx, ny) = (-dy / len * w / 2.0, dx / len * w / 2.0);
                        let pts = vec![
                            Point::from_f64(s.x as f64 + nx, s.y as f64 + ny),
                            Point::from_f64(e.x as f64 + nx, e.y as f64 + ny),
                            Point::from_f64(e.x as f64 - nx, e.y as f64 - ny),
                            Point::from_f64(s.x as f64 - nx, s.y as f64 - ny),
                        ];
                        Some((outline(rot_pts(pts, a(7))), a(1) != 0.0))
                    }
                }
                21 => {
                    // Center line: width, height, center, rotation.
                    let (w, h) = (a(2) * to_nm / 2.0, a(3) * to_nm / 2.0);
                    let (cx, cy) = (a(4) * to_nm, a(5) * to_nm);
                    let pts = vec![
                        Point::from_f64(cx - w, cy - h),
                        Point::from_f64(cx + w, cy - h),
                        Point::from_f64(cx + w, cy + h),
                        Point::from_f64(cx - w, cy + h),
                    ];
                    Some((outline(rot_pts(pts, a(6))), a(1) != 0.0))
                }
                22 => {
                    // Lower-left line (deprecated): width, height, lower-left corner, rotation.
                    let (w, h) = (a(2) * to_nm, a(3) * to_nm);
                    let (x, y) = (a(4) * to_nm, a(5) * to_nm);
                    let pts = vec![
                        Point::from_f64(x, y),
                        Point::from_f64(x + w, y),
                        Point::from_f64(x + w, y + h),
                        Point::from_f64(x, y + h),
                    ];
                    Some((outline(rot_pts(pts, a(6))), a(1) != 0.0))
                }
                4 => {
                    let n = a(2) as usize;
                    let pts: Vec<Point> = (0..=n).map(|i| p(a(3 + 2 * i), a(4 + 2 * i))).collect();
                    let rot = a(5 + 2 * n);
                    Some((outline(rot_pts(pts, rot)), a(1) != 0.0))
                }
                5 => {
                    let n = (a(2) as u32).clamp(3, 12);
                    let (cx, cy, r, rot) = (a(3) * to_nm, a(4) * to_nm, a(5) * to_nm / 2.0, a(6));
                    let pts: Vec<Point> = (0..n)
                        .map(|i| {
                            let t = (360.0 * f64::from(i) / f64::from(n)).to_radians();
                            Point::from_f64(cx + r * t.cos(), cy + r * t.sin())
                        })
                        .collect();
                    Some((outline(rot_pts(pts, rot)), a(1) != 0.0))
                }
                7 => {
                    for piece in thermal(
                        p(a(1), a(2)),
                        a(3) * to_nm / 2.0,
                        a(4) * to_nm / 2.0,
                        a(5) * to_nm,
                        a(6),
                    ) {
                        out.push((piece, true));
                    }
                    None
                }
                6 => {
                    // Moiré (deprecated): rings and a cross hair, all dark.
                    let (c, od, th, gap, n) = (
                        p(a(1), a(2)),
                        a(3) * to_nm,
                        a(4) * to_nm,
                        a(5) * to_nm,
                        a(6) as u32,
                    );
                    let mut d = od;
                    for _ in 0..n.min(32) {
                        if d <= 0.0 {
                            break;
                        }
                        let inner = (d - 2.0 * th).max(0.0);
                        out.push((
                            Piece::Outline {
                                outline: Contour::circle(c, (d / 2.0) as Coord),
                                holes: if inner > 0.0 {
                                    vec![Contour::circle(c, (inner / 2.0) as Coord)]
                                } else {
                                    vec![]
                                },
                            },
                            true,
                        ));
                        d -= 2.0 * (th + gap);
                    }
                    let (cw, cl) = (a(7) * to_nm / 2.0, a(8) * to_nm / 2.0);
                    for (w, h) in [(cl, cw), (cw, cl)] {
                        let pts = vec![
                            Point::from_f64(c.x as f64 - w, c.y as f64 - h),
                            Point::from_f64(c.x as f64 + w, c.y as f64 - h),
                            Point::from_f64(c.x as f64 + w, c.y as f64 + h),
                            Point::from_f64(c.x as f64 - w, c.y as f64 + h),
                        ];
                        out.push((outline(rot_pts(pts, a(9))), true));
                    }
                    None
                }
                _ => None,
            };
            if let Some(pc) = piece {
                out.push(pc);
            }
        }
        out
    }
}

#[allow(clippy::needless_pass_by_value)]
fn outline(pts: Vec<Point>) -> Piece {
    Piece::Outline {
        outline: Contour::from_points(&pts),
        holes: Vec::new(),
    }
}

/// The four pads of a thermal: a ring of radii `ro`/`ri` cut by a cross of width `gap`.
fn thermal(center: Point, ro: f64, ri: f64, gap: f64, rotation: f64) -> Vec<Piece> {
    let half = gap / 2.0;
    if ro <= half {
        return Vec::new();
    }
    let off_o = (half / ro).asin().to_degrees();
    let off_i = if ri > half {
        (half / ri).asin().to_degrees()
    } else {
        90.0
    };
    let mut out = Vec::new();
    for k in 0..4 {
        let base = f64::from(k) * 90.0;
        let (a0, a1) = (base + off_o, base + 90.0 - off_o);
        if a1 <= a0 {
            continue;
        }
        let at = |r: f64, deg: f64| {
            let t = deg.to_radians();
            Point::from_f64(r * t.cos(), r * t.sin())
        };
        let mut pts = Vec::new();
        let steps = 16;
        for i in 0..=steps {
            pts.push(at(ro, a0 + (a1 - a0) * f64::from(i) / f64::from(steps)));
        }
        if ri > half && base + 90.0 - off_i > base + off_i {
            let (b0, b1) = (base + off_i, base + 90.0 - off_i);
            for i in (0..=steps).rev() {
                pts.push(at(ri, b0 + (b1 - b0) * f64::from(i) / f64::from(steps)));
            }
        } else {
            pts.push(Point::from_f64(half, half).rotated(Point::ZERO, base));
        }
        let pts: Vec<Point> = pts
            .into_iter()
            .map(|q| q.rotated(Point::ZERO, rotation) + center)
            .collect();
        out.push(outline(pts));
    }
    out
}

/// Evaluates a macro arithmetic expression: numbers, `$n`, `+ - x X /`, unary minus and
/// parentheses.
#[allow(clippy::implicit_hasher)]
pub fn eval(expr: &str, vars: &HashMap<u32, f64>) -> f64 {
    let tokens: Vec<char> = expr.chars().filter(|c| !c.is_whitespace()).collect();
    let mut pos = 0;
    let v = parse_sum(&tokens, &mut pos, vars);
    if v.is_finite() { v } else { 0.0 }
}

fn parse_sum(t: &[char], pos: &mut usize, vars: &HashMap<u32, f64>) -> f64 {
    let mut v = parse_product(t, pos, vars);
    while let Some(&c) = t.get(*pos) {
        match c {
            '+' => {
                *pos += 1;
                v += parse_product(t, pos, vars);
            }
            '-' => {
                *pos += 1;
                v -= parse_product(t, pos, vars);
            }
            _ => break,
        }
    }
    v
}

fn parse_product(t: &[char], pos: &mut usize, vars: &HashMap<u32, f64>) -> f64 {
    let mut v = parse_unary(t, pos, vars);
    while let Some(&c) = t.get(*pos) {
        match c {
            'x' | 'X' => {
                *pos += 1;
                v *= parse_unary(t, pos, vars);
            }
            '/' => {
                *pos += 1;
                v /= parse_unary(t, pos, vars);
            }
            _ => break,
        }
    }
    v
}

fn parse_unary(t: &[char], pos: &mut usize, vars: &HashMap<u32, f64>) -> f64 {
    match t.get(*pos) {
        Some('-') => {
            *pos += 1;
            -parse_unary(t, pos, vars)
        }
        Some('+') => {
            *pos += 1;
            parse_unary(t, pos, vars)
        }
        Some('(') => {
            *pos += 1;
            let v = parse_sum(t, pos, vars);
            if t.get(*pos) == Some(&')') {
                *pos += 1;
            }
            v
        }
        Some('$') => {
            *pos += 1;
            let start = *pos;
            while t.get(*pos).is_some_and(char::is_ascii_digit) {
                *pos += 1;
            }
            let n: u32 = t[start..*pos]
                .iter()
                .collect::<String>()
                .parse()
                .unwrap_or(0);
            vars.get(&n).copied().unwrap_or(0.0)
        }
        _ => {
            let start = *pos;
            while t.get(*pos).is_some_and(|c| c.is_ascii_digit() || *c == '.') {
                *pos += 1;
            }
            t[start..*pos]
                .iter()
                .collect::<String>()
                .parse()
                .unwrap_or(0.0)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn expressions() {
        let vars: HashMap<u32, f64> = [(1, 2.0), (2, 3.0)].into();
        assert!((eval("$1x$2+1", &vars) - 7.0).abs() < 1e-12);
        assert!((eval("-($1+$2)/2", &vars) + 2.5).abs() < 1e-12);
        assert!((eval("1.5", &vars) - 1.5).abs() < 1e-12);
    }

    #[test]
    fn macro_circle_and_outline() {
        let m = Macro {
            statements: vec![
                "0 comment".into(),
                "1,1,$1,0,0".into(),
                "21,0,$2,$2,0,0,45".into(),
            ],
        };
        let pieces = m.instantiate(&[1.0, 0.5], 1e6);
        assert_eq!(pieces.len(), 2);
        assert!(matches!(
            pieces[0],
            (
                Piece::Circle {
                    radius: 500_000,
                    ..
                },
                true
            )
        ));
        assert!(!pieces[1].1);
    }

    #[test]
    fn thermal_has_four_spokes_gaps() {
        let m = Macro {
            statements: vec!["7,0,0,1.0,0.6,0.2,0".into()],
        };
        assert_eq!(m.instantiate(&[], 1e6).len(), 4);
    }
}
