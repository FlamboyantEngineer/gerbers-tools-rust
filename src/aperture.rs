//! Apertures: standard templates, aperture macros, and the geometry they flash.
//!
//! Geometry here is in nanometres, relative to the flash point, before the aperture
//! transformations (`LM`, `LR`, `LS`) are applied.

use std::collections::HashMap;

use ecad_model::geometry::{Contour, Coord, PathSegment, Point, arc_steps, signed_area};

use crate::warning::{point, to_coord};

/// Deepest nesting of parentheses and signs in a macro expression.
const MAX_EXPRESSION_DEPTH: usize = 64;

fn too_deep() -> String {
    format!("expression nested deeper than {MAX_EXPRESSION_DEPTH} levels is read as 0")
}

/// Bytes a macro statement counts for its own handling, on top of its text.
const STATEMENT_COST: usize = 16;

/// What the macros of one image may still take. A macro is worked out at every `%AD` that names
/// it, so both are asked before the work is done.
#[derive(Debug)]
pub struct MacroBudget {
    /// Pieces and outline segments the macro apertures may still hold.
    pub segments: usize,
    /// Bytes of macro statements that may still be evaluated.
    pub bytes: usize,
}

/// Takes `cost` from `left`; `None`, with nothing left, when there is not enough.
fn take(left: &mut usize, cost: usize) -> Option<()> {
    let rest = left.checked_sub(cost);
    *left = rest.unwrap_or(0);
    rest.map(|_| ())
}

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

/// The hole of a standard aperture: a diameter, or (legacy) a rectangle's width and height.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Hole {
    /// A round hole of this diameter.
    Round(Coord),
    /// A rectangular hole of this width and height.
    Rect(Coord, Coord),
}

impl Hole {
    /// The hole of an aperture from its optional parameters: one value is a round hole, two
    /// a rectangle.
    pub fn from_params(x: Option<Coord>, y: Option<Coord>) -> Option<Hole> {
        match (x, y) {
            (Some(w), Some(h)) => Some(Hole::Rect(w, h)),
            (Some(d), None) => Some(Hole::Round(d)),
            _ => None,
        }
    }

    pub(crate) fn has_area(self) -> bool {
        match self {
            Self::Round(d) => d > 0,
            Self::Rect(w, h) => w > 0 && h > 0,
        }
    }

    fn contour(self) -> Option<Contour> {
        self.has_area().then(|| match self {
            Hole::Round(d) => Contour::circle(Point::ZERO, d / 2),
            Hole::Rect(w, h) => Contour::rect(Point::new(-w / 2, -h / 2), Point::new(w / 2, h / 2)),
        })
    }
}

/// A defined aperture.
#[derive(Debug, Clone, PartialEq)]
pub enum Aperture {
    /// Circle of `diameter`, with an optional hole.
    Circle {
        /// Diameter.
        diameter: Coord,
        /// Hole.
        hole: Option<Hole>,
    },
    /// Rectangle.
    Rect {
        /// Width.
        w: Coord,
        /// Height.
        h: Coord,
        /// Hole.
        hole: Option<Hole>,
    },
    /// Obround (stadium).
    Obround {
        /// Width.
        w: Coord,
        /// Height.
        h: Coord,
        /// Hole.
        hole: Option<Hole>,
    },
    /// Regular polygon.
    Polygon {
        /// Outer diameter.
        diameter: Coord,
        /// Number of vertices, 3 to 12.
        vertices: u32,
        /// Rotation in degrees.
        rotation: f64,
        /// Hole.
        hole: Option<Hole>,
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

    /// Whether the aperture has a hole that reaches past its outline.
    pub fn hole_reaches_out(&self) -> bool {
        /// Rounding of the sizes, in nanometres.
        const SLACK: f64 = 2.0;
        let (Aperture::Circle { hole, .. }
        | Aperture::Rect { hole, .. }
        | Aperture::Obround { hole, .. }
        | Aperture::Polygon { hole, .. }) = self
        else {
            return false;
        };
        let Some(hole) = hole.filter(|h| h.has_area()) else {
            return false;
        };
        // Half the hole, and how far it reaches from the centre.
        let (hx, hy, reach) = match hole {
            Hole::Round(d) => (d as f64 / 2.0, d as f64 / 2.0, d as f64 / 2.0),
            Hole::Rect(w, h) => {
                let (hx, hy) = (w as f64 / 2.0, h as f64 / 2.0);
                (hx, hy, hx.hypot(hy))
            }
        };
        let round = matches!(hole, Hole::Round(_));
        match *self {
            Aperture::Circle { diameter, .. } => reach > diameter as f64 / 2.0 + SLACK,
            Aperture::Rect { w, h, .. } => {
                hx > w as f64 / 2.0 + SLACK || hy > h as f64 / 2.0 + SLACK
            }
            Aperture::Obround { w, h, .. } => {
                let r = w.min(h) as f64 / 2.0;
                if round {
                    return reach > r + SLACK;
                }
                // The corner of the hole against the half circle it is nearest to.
                let dx = (hx - (w as f64 / 2.0 - r)).max(0.0);
                let dy = (hy - (h as f64 / 2.0 - r)).max(0.0);
                dx.hypot(dy) > r + SLACK
            }
            Aperture::Polygon {
                diameter,
                vertices,
                rotation,
                ..
            } => {
                let half = 180.0 / f64::from(vertices.clamp(3, 12));
                let side = diameter as f64 / 2.0 * half.to_radians().cos() + SLACK;
                let mut normals = (0..vertices.clamp(3, 12)).map(|k| {
                    (rotation + half * f64::from(2 * k + 1))
                        .to_radians()
                        .sin_cos()
                });
                // The hole's reach towards each side.
                normals.any(|(sin, cos)| {
                    let towards = if round {
                        reach
                    } else {
                        hx * cos.abs() + hy * sin.abs()
                    };
                    towards > side
                })
            }
            Aperture::Macro(_) | Aperture::Block(_) => false,
        }
    }

    /// The flashed geometry. A hole that reaches past the aperture only takes away what the
    /// aperture has.
    pub fn pieces(&self) -> Vec<Exposed> {
        let mut pieces = self.shape_with_hole();
        if self.hole_reaches_out() {
            let mut cuts = Vec::new();
            for (piece, _) in &mut pieces {
                if let Piece::Outline { holes, .. } = piece {
                    cuts.extend(holes.drain(..).map(|outline| {
                        let holes = Vec::new();
                        (Piece::Outline { outline, holes }, false)
                    }));
                }
            }
            pieces.extend(cuts);
            pieces =
                resolve_exposure(pieces, &mut Budget::new(MAX_HELD_VERTICES)).unwrap_or_default();
        }
        pieces
    }

    /// The pieces, with the hole of a standard aperture as it is written.
    fn shape_with_hole(&self) -> Vec<Exposed> {
        let hole_of = |h: Option<Hole>| h.and_then(Hole::contour).into_iter().collect::<Vec<_>>();
        match self {
            Aperture::Circle { diameter, hole } => match hole.and_then(Hole::contour) {
                None => vec![(
                    Piece::Circle {
                        center: Point::ZERO,
                        radius: diameter / 2,
                    },
                    true,
                )],
                Some(inner) => vec![(
                    Piece::Outline {
                        outline: Contour::circle(Point::ZERO, diameter / 2),
                        holes: vec![inner],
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
                        point(r * a.cos(), r * a.sin())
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

/// The area a disc of diameter `width` covers along a line: a stadium, or a disc when the ends
/// are the same.
pub fn stadium(a: Point, b: Point, width: Coord) -> Piece {
    let r = width / 2;
    if a == b {
        return Piece::Circle {
            center: a,
            radius: r,
        };
    }
    let len = a.distance(b);
    let n = point(
        -((b.y - a.y) as f64) / len * r as f64,
        (b.x - a.x) as f64 / len * r as f64,
    );
    Piece::Outline {
        outline: Contour {
            start: a - n,
            segments: vec![
                PathSegment::Line { to: b - n },
                PathSegment::Arc {
                    center: b,
                    to: b + n,
                    sweep: 180.0,
                },
                PathSegment::Line { to: a + n },
                PathSegment::Arc {
                    center: a,
                    to: a - n,
                    sweep: 180.0,
                },
            ],
        },
        holes: Vec::new(),
    }
}

/// Convex hull, counter-clockwise (Andrew's monotone chain).
pub fn convex_hull(mut pts: Vec<Point>) -> Vec<Point> {
    pts.sort_by_key(|p| (p.x, p.y));
    pts.dedup();
    if pts.len() < 3 {
        return pts;
    }
    let cross = |o: Point, a: Point, b: Point| {
        i128::from(a.x - o.x) * i128::from(b.y - o.y)
            - i128::from(a.y - o.y) * i128::from(b.x - o.x)
    };
    let chain = |points: &mut dyn Iterator<Item = Point>| {
        let mut out: Vec<Point> = Vec::new();
        for p in points {
            while let [.., a, b] = out[..]
                && cross(a, b, p) <= 0
            {
                out.pop();
            }
            out.push(p);
        }
        // The other chain starts with this one's last point.
        out.pop();
        out
    };
    let mut hull = chain(&mut pts.iter().copied());
    hull.extend(chain(&mut pts.iter().rev().copied()));
    hull
}

/// The geometry of an outline and its holes: one, plus their segments.
pub fn contours_cost(outline: &Contour, holes: &[Contour]) -> usize {
    holes
        .iter()
        .map(|h| h.segments.len())
        .fold(outline.segments.len(), usize::saturating_add)
        .saturating_add(1)
}

/// The geometry of pieces: one for each, plus the segments of its outline and holes.
pub fn pieces_cost(pieces: &[Exposed]) -> usize {
    pieces
        .iter()
        .map(|(p, _)| match p {
            Piece::Circle { .. } => 1,
            Piece::Outline { outline, holes } => contours_cost(outline, holes),
        })
        .fold(0, usize::saturating_add)
}

/// An aperture macro body: statements separated by `*`.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Macro {
    /// Statements, without the trailing `*`.
    pub statements: Vec<String>,
}

impl Macro {
    /// Evaluates the macro with `params` ($1, $2, …). `to_nm` converts file units. Problems
    /// (expressions nested too deeply, outlines with fewer points than declared) are appended
    /// to `problems`. `None` when it takes more than `budget` has left.
    pub fn instantiate(
        &self,
        params: &[f64],
        to_nm: f64,
        problems: &mut Vec<String>,
        budget: &mut MacroBudget,
    ) -> Option<Vec<Exposed>> {
        let mut vars: HashMap<u32, f64> = params
            .iter()
            .enumerate()
            .map(|(i, &v)| (i as u32 + 1, v))
            .collect();
        let mut out: Vec<Exposed> = Vec::new();
        // The pieces of `out` that are paid for.
        let mut paid = 0;
        for st in &self.statements {
            take(&mut budget.segments, pieces_cost(&out[paid..]))?;
            paid = out.len();
            take(&mut budget.bytes, st.len().saturating_add(STATEMENT_COST))?;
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
                    let v = eval(expr, &vars).unwrap_or_else(|| {
                        problems.push(too_deep());
                        0.0
                    });
                    vars.insert(n, v);
                }
                continue;
            }
            let args: Vec<f64> = st
                .split(',')
                .map(|a| {
                    eval(a, &vars).unwrap_or_else(|| {
                        problems.push(too_deep());
                        0.0
                    })
                })
                .collect();
            let code = args.first().copied().unwrap_or(-1.0) as i32;
            let a = |i: usize| args.get(i).copied().unwrap_or(0.0);
            let nm = |v: f64| to_coord(v * to_nm);
            let p = |x: f64, y: f64| point(x * to_nm, y * to_nm);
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
                1 if a(2) < 0.0 => {
                    problems.push("circle of negative diameter is left out".to_owned());
                    None
                }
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
                            point(s.x as f64 + nx, s.y as f64 + ny),
                            point(e.x as f64 + nx, e.y as f64 + ny),
                            point(e.x as f64 - nx, e.y as f64 - ny),
                            point(s.x as f64 - nx, s.y as f64 - ny),
                        ];
                        Some((outline(rot_pts(pts, a(7))), a(1) != 0.0))
                    }
                }
                21 => {
                    // Center line: width, height, center, rotation.
                    let (w, h) = (a(2) * to_nm / 2.0, a(3) * to_nm / 2.0);
                    let (cx, cy) = (a(4) * to_nm, a(5) * to_nm);
                    let pts = vec![
                        point(cx - w, cy - h),
                        point(cx + w, cy - h),
                        point(cx + w, cy + h),
                        point(cx - w, cy + h),
                    ];
                    Some((outline(rot_pts(pts, a(6))), a(1) != 0.0))
                }
                22 => {
                    // Lower-left line (deprecated): width, height, lower-left corner, rotation.
                    let (w, h) = (a(2) * to_nm, a(3) * to_nm);
                    let (x, y) = (a(4) * to_nm, a(5) * to_nm);
                    let pts = vec![
                        point(x, y),
                        point(x + w, y),
                        point(x + w, y + h),
                        point(x, y + h),
                    ];
                    Some((outline(rot_pts(pts, a(6))), a(1) != 0.0))
                }
                4 => {
                    // Code, exposure, n, n + 1 points and the rotation. Coordinates come in
                    // pairs, so a statement cut short still tells its rotation, if it has one,
                    // from its last coordinate.
                    let declared = a(2).max(0.0) as usize;
                    let given = args.len().saturating_sub(3);
                    let (n, rot) = if given / 2 > declared {
                        (declared, a(5 + 2 * declared))
                    } else {
                        let n = (given / 2).saturating_sub(1);
                        problems.push(format!(
                            "outline declares {declared} vertices but gives {n}"
                        ));
                        (n, if given % 2 == 1 { a(2 + given) } else { 0.0 })
                    };
                    let pts: Vec<Point> = (0..=n).map(|i| p(a(3 + 2 * i), a(4 + 2 * i))).collect();
                    (n >= 2).then(|| (outline(rot_pts(pts, rot)), a(1) != 0.0))
                }
                5 => {
                    let n = (a(2) as u32).clamp(3, 12);
                    let (cx, cy, r, rot) = (a(3) * to_nm, a(4) * to_nm, a(5) * to_nm / 2.0, a(6));
                    let pts: Vec<Point> = (0..n)
                        .map(|i| {
                            let t = (360.0 * f64::from(i) / f64::from(n)).to_radians();
                            point(cx + r * t.cos(), cy + r * t.sin())
                        })
                        .collect();
                    Some((outline(rot_pts(pts, rot)), a(1) != 0.0))
                }
                7 => {
                    let (ro, ri) = (a(3) * to_nm / 2.0, a(4) * to_nm / 2.0);
                    if ri >= ro {
                        problems.push(
                            "thermal whose inner diameter is not smaller than the outer one is \
                             left out"
                                .to_owned(),
                        );
                    } else {
                        let pads = thermal(p(a(1), a(2)), ro, ri, a(5) * to_nm, a(6));
                        out.extend(pads.into_iter().map(|piece| (piece, true)));
                    }
                    None
                }
                6 => {
                    // Moiré (deprecated): rings and a cross hair, all dark. The rings and the
                    // cross hair are built around the unrotated centre, then everything turns
                    // about the macro origin (as KiCad's gerbview does).
                    let (c, od, th, gap, n) = (
                        p(a(1), a(2)),
                        a(3) * to_nm,
                        a(4) * to_nm,
                        a(5) * to_nm,
                        a(6) as u32,
                    );
                    let rc = c.rotated(Point::ZERO, a(9));
                    let mut d = od;
                    for _ in 0..n.min(32) {
                        if d <= 0.0 {
                            break;
                        }
                        let inner = (d - 2.0 * th).max(0.0);
                        out.push((
                            Piece::Outline {
                                outline: Contour::circle(rc, to_coord(d / 2.0)),
                                holes: if inner > 0.0 {
                                    vec![Contour::circle(rc, to_coord(inner / 2.0))]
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
                            point(c.x as f64 - w, c.y as f64 - h),
                            point(c.x as f64 + w, c.y as f64 - h),
                            point(c.x as f64 + w, c.y as f64 + h),
                            point(c.x as f64 - w, c.y as f64 + h),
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
        take(&mut budget.segments, pieces_cost(&out[paid..]))?;
        Some(out)
    }
}

/// Resolves exposure off inside one aperture: each clear piece removes only what the same
/// aperture drew before it (Gerber specification, macro exposure parameter). The result holds
/// dark pieces only. Pieces of an aperture without clear primitives are returned unchanged.
/// `None` when the work exceeds `budget` (see [`Budget`]).
pub fn resolve_exposure(pieces: Vec<Exposed>, budget: &mut Budget) -> Option<Vec<Exposed>> {
    resolve(pieces, false, budget)
}

/// Like [`resolve_exposure`], but dark pieces are always merged: one outline per separate
/// area, so a flash of a multi-primitive pad (KiCad's `RoundRect`) is one graphic. A single
/// dark piece is returned unchanged.
pub fn merge_pieces(pieces: Vec<Exposed>, budget: &mut Budget) -> Option<Vec<Exposed>> {
    resolve(pieces, true, budget)
}

/// Curves are flattened to 1 um before they are combined.
const FLATTEN_TOLERANCE: f64 = 1_000.0;
/// Most vertices one boolean operation may hold: the library keeps over 100 bytes for each.
pub const MAX_HELD_VERTICES: usize = 2_000_000;
/// Most points where edges meet in one boolean operation. Its work and memory follow them, and
/// a small aperture can have the square of its edges.
const MAX_CROSSINGS_AT_ONCE: usize = 1_000_000;

/// The work the boolean operations of one image or job may still take. Every change from dark
/// to clear inside an aperture is one more operation over what it touches, and edges can cross
/// all others, so a small file could otherwise ask for quadratic work. It is asked before the
/// work is done. Once spent, it stays spent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Budget {
    /// Vertices worked on.
    pub vertices: usize,
    /// Points where edges cross or touch.
    pub crossings: usize,
    /// Pairs of edges looked at to count the crossings.
    pub pairs: usize,
}

impl Budget {
    /// About ten seconds of work in a release build; real apertures use a few thousand.
    pub const MAX_VERTICES: usize = 50_000_000;
    /// A few seconds of work in a release build.
    pub const MAX_CROSSINGS: usize = 4_000_000;
    /// About a second of work in a release build.
    pub const MAX_PAIRS: usize = 400_000_000;

    /// A budget of `vertices`, with the default crossings.
    pub fn new(vertices: usize) -> Self {
        Self {
            vertices,
            crossings: Self::MAX_CROSSINGS,
            pairs: Self::MAX_PAIRS,
        }
    }

    /// Takes the work on `vertices`, or gives `None` when it is not left.
    pub fn spend(&mut self, vertices: usize) -> Option<()> {
        take(&mut self.vertices, vertices)
    }

    /// Takes the work of combining `areas`: `None` when their edges meet in more points than
    /// one operation, or this budget, allows. Finding that out is bounded too.
    pub fn spend_crossings(&mut self, areas: &[&[Area]]) -> Option<()> {
        let limit = self.crossings.min(MAX_CROSSINGS_AT_ONCE);
        let edges = edges(areas.iter().copied().flatten().flatten());
        let found = crossings(&edges, limit, &mut self.pairs)?;
        if found <= limit {
            return take(&mut self.crossings, found);
        }
        if limit == self.crossings {
            self.crossings = 0;
        }
        None
    }
}

/// An edge, its lower end (by the first coordinate, then the second) first.
type Edge = [[f64; 2]; 2];

/// The order of two points: by the first coordinate, then the second.
fn order(a: &[f64; 2], b: &[f64; 2]) -> std::cmp::Ordering {
    a[0].total_cmp(&b[0]).then(a[1].total_cmp(&b[1]))
}

/// The distinct edges of closed rings in the order of their lower end. The coordinates are
/// swapped when that spreads the edges better.
fn edges<'a>(rings: impl Iterator<Item = &'a Vec<[f64; 2]>>) -> Vec<Edge> {
    let mut edges: Vec<Edge> = Vec::new();
    // Length of the edges along each axis, and the range they lie in.
    let mut along = [0.0; 2];
    let mut low = [f64::MAX; 2];
    let mut high = [f64::MIN; 2];
    for ring in rings {
        let mut a = ring.last().copied().unwrap_or_default();
        for &b in ring {
            for k in 0..2 {
                along[k] += (b[k] - a[k]).abs();
                low[k] = low[k].min(b[k]);
                high[k] = high[k].max(b[k]);
            }
            if order(&a, &b).is_ne() {
                edges.push([a, b]);
            }
            a = b;
        }
    }
    let load = |k: usize| along[k] / (high[k] - low[k]).max(1.0);
    let swap = load(1) < load(0);
    for e in &mut edges {
        if swap {
            e[0].swap(0, 1);
            e[1].swap(0, 1);
        }
        if order(&e[1], &e[0]).is_lt() {
            e.swap(0, 1);
        }
    }
    edges.sort_unstable_by(|a, b| order(&a[0], &b[0]).then(order(&a[1], &b[1])));
    edges.dedup();
    edges
}

/// The pairs of `edges` (from [`edges`]) that cross, touch or lie on each other; two that only
/// share an end do not count. Stops above `limit`. `None` when more than `pairs` pairs have to
/// be looked at.
fn crossings(edges: &[Edge], limit: usize, pairs: &mut usize) -> Option<usize> {
    let mut found = 0;
    // The edges that the sweep line may still meet.
    let mut open: Vec<Edge> = Vec::new();
    for &e in edges {
        take(pairs, open.len())?;
        let (bottom, top) = (e[0][1].min(e[1][1]), e[0][1].max(e[1][1]));
        open.retain(|o| {
            if o[1][0] < e[0][0] {
                return false;
            }
            if o[0][1].max(o[1][1]) >= bottom && o[0][1].min(o[1][1]) <= top && meet(o, &e) {
                found += 1;
            }
            true
        });
        if found > limit {
            break;
        }
        open.push(e);
    }
    Some(found)
}

/// Whether two edges whose boxes overlap have a point in common, other than one shared end.
fn meet(a: &Edge, b: &Edge) -> bool {
    /// Nearer than this, in nanometres, a point is on a line.
    const NEAR: f64 = 1.0;
    // The distance of `p` from the line through `e`, positive on its left.
    let side = |e: &Edge, p: [f64; 2]| {
        let (dx, dy) = (e[1][0] - e[0][0], e[1][1] - e[0][1]);
        (dx * (p[1] - e[0][1]) - dy * (p[0] - e[0][0])) / dx.hypot(dy)
    };
    for (i, j) in [(0, 0), (0, 1), (1, 0), (1, 1)] {
        if order(&a[i], &b[j]).is_eq() {
            // They run on together only when both leave the shared end the same way.
            let (o, p, q) = (a[i], a[1 - i], b[1 - j]);
            let along = (p[0] - o[0]) * (q[0] - o[0]) + (p[1] - o[1]) * (q[1] - o[1]);
            return along > 0.0 && (side(a, q).abs() < NEAR || side(b, p).abs() < NEAR);
        }
    }
    let apart = |s: f64, t: f64| s > NEAR && t > NEAR || s < -NEAR && t < -NEAR;
    !apart(side(a, b[0]), side(a, b[1])) && !apart(side(b, a[0]), side(b, a[1]))
}

/// The points [`Contour::flatten`] gives at most, without flattening.
pub fn flat_len(c: &Contour, tolerance: f64) -> usize {
    let mut at = c.start;
    let mut n = 1_usize;
    for segment in &c.segments {
        n = n.saturating_add(match *segment {
            PathSegment::Line { .. } => 1,
            PathSegment::Arc { center, sweep, .. } => {
                arc_steps(at.distance(center), sweep.clamp(-360.0, 360.0), tolerance).max(1)
            }
        });
        at = segment.end();
    }
    n
}

/// [`flat_len`] of an outline and its holes.
pub fn flat_len_all(outline: &Contour, holes: &[Contour], tolerance: f64) -> usize {
    std::iter::once(outline)
        .chain(holes)
        .map(|c| flat_len(c, tolerance))
        .fold(0, usize::saturating_add)
}

/// A flattened area: the outline counter-clockwise, then the holes clockwise, so that under
/// the non-zero rule it covers exactly its own area.
pub type Area = Vec<Vec<[f64; 2]>>;

/// How many bounding box comparisons cost as much as one vertex of a boolean operation.
const BOXES_PER_VERTEX: usize = 128;

/// The corners `[min x, min y, max x, max y]` of an area's outline.
fn area_box(area: &Area) -> [f64; 4] {
    let mut b = [f64::MAX, f64::MAX, f64::MIN, f64::MIN];
    for &[x, y] in area.first().into_iter().flatten() {
        b = [b[0].min(x), b[1].min(y), b[2].max(x), b[3].max(y)];
    }
    b
}

/// Works through runs of consecutive pieces of the same exposure: a row of cutouts is one
/// operation, and it only touches the dark areas whose box meets the box of the cuts.
fn resolve(pieces: Vec<Exposed>, merge: bool, budget: &mut Budget) -> Option<Vec<Exposed>> {
    use i_overlay::core::{fill_rule::FillRule, overlay_rule::OverlayRule};
    use i_overlay::float::simplify::SimplifyShape;
    use i_overlay::float::single::SingleFloatOverlay;

    if (!merge || pieces.len() <= 1) && pieces.iter().all(|(_, dark)| *dark) {
        return Some(pieces);
    }
    let vertices = |areas: &[Area]| areas.iter().flatten().map(Vec::len).sum::<usize>();
    // Flattened vertices held, counted before a piece is flattened.
    let mut held = 0_usize;
    // The dark areas so far, which may overlap, and the box of each.
    let mut dark_areas: Vec<Area> = Vec::new();
    let mut boxes: Vec<[f64; 4]> = Vec::new();
    for run in pieces.chunk_by(|a, b| a.1 == b.1) {
        let dark = run[0].1;
        if !dark && dark_areas.is_empty() {
            continue;
        }
        let mut cuts: Vec<Area> = Vec::new();
        for (piece, _) in run {
            let len = piece.flat_len();
            budget.spend(len)?;
            held = held.saturating_add(len);
            if held > MAX_HELD_VERTICES {
                return None;
            }
            for a in areas(piece, budget)? {
                if dark {
                    boxes.push(area_box(&a));
                    dark_areas.push(a);
                } else {
                    cuts.push(a);
                }
            }
        }
        if dark {
            continue;
        }
        let mut hole = [f64::MAX, f64::MAX, f64::MIN, f64::MIN];
        for b in cuts.iter().map(area_box) {
            hole = [
                hole[0].min(b[0]),
                hole[1].min(b[1]),
                hole[2].max(b[2]),
                hole[3].max(b[3]),
            ];
        }
        budget.spend(boxes.len().div_ceil(BOXES_PER_VERTEX))?;
        let mut touched: Vec<Area> = Vec::new();
        let mut i = 0;
        while i < boxes.len() {
            let b = boxes[i];
            if b[0] <= hole[2] && b[2] >= hole[0] && b[1] <= hole[3] && b[3] >= hole[1] {
                boxes.swap_remove(i);
                touched.push(dark_areas.swap_remove(i));
            } else {
                i += 1;
            }
        }
        if touched.is_empty() {
            continue;
        }
        budget.spend(vertices(&touched).saturating_add(vertices(&cuts)))?;
        budget.spend_crossings(&[&touched, &cuts])?;
        for a in touched.overlay(&cuts, OverlayRule::Difference, FillRule::NonZero) {
            boxes.push(area_box(&a));
            dark_areas.push(a);
        }
        held = vertices(&dark_areas);
    }
    budget.spend(vertices(&dark_areas))?;
    budget.spend_crossings(&[&dark_areas])?;
    let merged = dark_areas.simplify_shape(FillRule::NonZero);
    Some(merged.iter().filter_map(area_piece).collect())
}

/// An area as a dark piece.
fn area_piece(area: &Area) -> Option<Exposed> {
    let contour = |r: &Vec<[f64; 2]>| {
        Contour::from_points(&r.iter().map(|&[x, y]| point(x, y)).collect::<Vec<_>>())
    };
    let (outer, holes) = area.split_first()?;
    Some((
        Piece::Outline {
            outline: contour(outer),
            holes: holes.iter().map(contour).collect(),
        },
        true,
    ))
}

/// A flattened contour, counter-clockwise or not.
fn ring(c: &Contour, counter_clockwise: bool) -> Vec<[f64; 2]> {
    let mut points = c.flatten(FLATTEN_TOLERANCE);
    if (signed_area(&points) > 0.0) != counter_clockwise {
        points.reverse();
    }
    points
        .into_iter()
        .map(|p| [p.x as f64, p.y as f64])
        .collect()
}

impl Piece {
    /// The points the piece has once flattened, at most.
    fn flat_len(&self) -> usize {
        match self {
            Piece::Circle { center, radius } => {
                flat_len(&Contour::circle(*center, *radius), FLATTEN_TOLERANCE)
            }
            Piece::Outline { outline, holes } => flat_len_all(outline, holes, FLATTEN_TOLERANCE),
        }
    }
}

/// The areas of a piece, one unless its outline crosses itself: the lobes of such an outline
/// may wind either way, and one that winds backwards would take away what overlaps it.
fn areas(piece: &Piece, budget: &mut Budget) -> Option<Vec<Area>> {
    use i_overlay::core::fill_rule::FillRule;
    use i_overlay::float::simplify::SimplifyShape;

    let area = match piece {
        Piece::Circle { center, radius } => {
            vec![ring(&Contour::circle(*center, *radius), true)]
        }
        Piece::Outline { outline, holes } => std::iter::once(ring(outline, true))
            .chain(holes.iter().map(|h| ring(h, false)))
            .collect(),
    };
    if area.first().is_none_or(|r| r.len() < 3) {
        return Some(Vec::new());
    }
    if area.len() > 1 || matches!(piece, Piece::Circle { .. }) || turns_once(&area[0]) {
        return Some(vec![area]);
    }
    let before = budget.crossings;
    let area = vec![area];
    budget.spend_crossings(&[&area])?;
    let meets_itself = budget.crossings != before;
    let turns = turning(&area[0][0]).abs() / std::f64::consts::TAU;
    if !meets_itself && (turns - 1.0).abs() < 0.5 {
        return Some(area);
    }
    budget.spend(area[0][0].len())?;
    Some(area.simplify_shape(FillRule::NonZero))
}

/// The angle a closed ring turns through, in radians: a full turn for one that does not cross
/// itself.
fn turning(ring: &[[f64; 2]]) -> f64 {
    corners(ring).map(|(cross, dot)| cross.atan2(dot)).sum()
}

/// Whether a closed ring is convex: it turns one way only, once around.
fn turns_once(ring: &[[f64; 2]]) -> bool {
    (corners(ring).all(|(cross, _)| cross >= 0.0) || corners(ring).all(|(cross, _)| cross <= 0.0))
        && turning(ring).abs() < std::f64::consts::TAU + 0.1
}

/// The cross and dot product of the edges at each corner of a closed ring.
fn corners(ring: &[[f64; 2]]) -> impl Iterator<Item = (f64, f64)> {
    let n = ring.len();
    (0..n).map(move |k| {
        let (a, b, c) = (ring[k], ring[(k + 1) % n], ring[(k + 2) % n]);
        let (u, v) = ([b[0] - a[0], b[1] - a[1]], [c[0] - b[0], c[1] - b[1]]);
        (u[0] * v[1] - u[1] * v[0], u[0] * v[0] + u[1] * v[1])
    })
}

/// The dark `pieces` with every outline that crosses itself replaced by the areas it encloses,
/// so that copies of it only ever add to each other. `None` past the budget.
pub fn untangle(pieces: Vec<Exposed>, budget: &mut Budget) -> Option<Vec<Exposed>> {
    let mut out = Vec::with_capacity(pieces.len());
    for (piece, dark) in pieces {
        let Piece::Outline { outline, holes } = &piece else {
            out.push((piece, dark));
            continue;
        };
        if !holes.is_empty() {
            out.push((piece, dark));
            continue;
        }
        let len = piece.flat_len();
        budget.spend(len)?;
        if len > MAX_HELD_VERTICES {
            return None;
        }
        let whole = ring(outline, true);
        if whole.len() < 3 || turns_once(&whole) {
            out.push((piece, dark));
            continue;
        }
        let areas = areas(&piece, budget)?;
        if let [area] = areas.as_slice()
            && area.as_slice() == [whole]
        {
            out.push((piece, dark));
        } else {
            out.extend(areas.iter().filter_map(area_piece));
        }
    }
    Some(out)
}

#[expect(
    clippy::needless_pass_by_value,
    reason = "callers build the points for it alone"
)]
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
            point(r * t.cos(), r * t.sin())
        };
        let mut pts = Vec::new();
        // Reserve half the model tolerance for this first approximation,
        // leaving room for later contour flattening in the viewer.
        let tolerance = ecad_model::outline::DEFAULT_TOLERANCE as f64 / 2.0;
        let steps = arc_steps(ro, a1 - a0, tolerance).max(16);
        for i in 0..=steps {
            pts.push(at(ro, a0 + (a1 - a0) * i as f64 / steps as f64));
        }
        if ri > half && base + 90.0 - off_i > base + off_i {
            let (b0, b1) = (base + off_i, base + 90.0 - off_i);
            for i in (0..=steps).rev() {
                pts.push(at(ri, b0 + (b1 - b0) * i as f64 / steps as f64));
            }
        } else {
            pts.push(point(half, half).rotated(Point::ZERO, base));
        }
        let pts: Vec<Point> = pts
            .into_iter()
            // The whole primitive, centre included, turns about the macro origin.
            .map(|q| (q + center).rotated(Point::ZERO, rotation))
            .collect();
        out.push(outline(pts));
    }
    out
}

/// Evaluates a macro arithmetic expression: numbers, `$n`, `+ - x X /`, unary minus and
/// parentheses. `None` when it is nested deeper than [`MAX_EXPRESSION_DEPTH`].
fn eval(expr: &str, vars: &HashMap<u32, f64>) -> Option<f64> {
    let tokens: Vec<u8> = expr.bytes().filter(|c| !c.is_ascii_whitespace()).collect();
    let mut e = Eval {
        t: &tokens,
        pos: 0,
        depth: 0,
        too_deep: false,
        vars,
    };
    let v = e.sum();
    if e.too_deep {
        None
    } else {
        Some(if v.is_finite() { v } else { 0.0 })
    }
}

struct Eval<'a> {
    t: &'a [u8],
    pos: usize,
    depth: usize,
    too_deep: bool,
    vars: &'a HashMap<u32, f64>,
}

impl Eval<'_> {
    fn sum(&mut self) -> f64 {
        let mut v = self.product();
        while let Some(&c) = self.t.get(self.pos) {
            match c {
                b'+' => {
                    self.pos += 1;
                    v += self.product();
                }
                b'-' => {
                    self.pos += 1;
                    v -= self.product();
                }
                _ => break,
            }
        }
        v
    }

    fn product(&mut self) -> f64 {
        let mut v = self.unary();
        while let Some(&c) = self.t.get(self.pos) {
            match c {
                b'x' | b'X' => {
                    self.pos += 1;
                    v *= self.unary();
                }
                b'/' => {
                    self.pos += 1;
                    v /= self.unary();
                }
                _ => break,
            }
        }
        v
    }

    fn unary(&mut self) -> f64 {
        if self.depth >= MAX_EXPRESSION_DEPTH {
            // Give up: skip the rest so the callers unwind at once.
            self.too_deep = true;
            self.pos = self.t.len();
            return 0.0;
        }
        self.depth += 1;
        let v = self.unary_inner();
        self.depth -= 1;
        v
    }

    fn unary_inner(&mut self) -> f64 {
        match self.t.get(self.pos) {
            Some(b'-') => {
                self.pos += 1;
                -self.unary()
            }
            Some(b'+') => {
                self.pos += 1;
                self.unary()
            }
            Some(b'(') => {
                self.pos += 1;
                let v = self.sum();
                if self.t.get(self.pos) == Some(&b')') {
                    self.pos += 1;
                }
                v
            }
            Some(b'$') => {
                self.pos += 1;
                let start = self.pos;
                while self.t.get(self.pos).is_some_and(u8::is_ascii_digit) {
                    self.pos += 1;
                }
                let n: u32 = crate::warning::int(&self.t[start..self.pos]).unwrap_or(0);
                self.vars.get(&n).copied().unwrap_or(0.0)
            }
            _ => {
                let start = self.pos;
                while self
                    .t
                    .get(self.pos)
                    .is_some_and(|c| c.is_ascii_digit() || *c == b'.')
                {
                    self.pos += 1;
                }
                crate::warning::int::<f64>(&self.t[start..self.pos]).unwrap_or(0.0)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ecad_model::geometry::BBox;

    #[test]
    fn expressions() {
        let vars: HashMap<u32, f64> = [(1, 2.0), (2, 3.0)].into();
        assert!((eval("$1x$2+1", &vars).unwrap() - 7.0).abs() < 1e-12);
        assert!((eval("-($1+$2)/2", &vars).unwrap() + 2.5).abs() < 1e-12);
        assert!((eval("1.5", &vars).unwrap() - 1.5).abs() < 1e-12);
    }

    fn evaluated(m: &Macro, params: &[f64]) -> Vec<Exposed> {
        let mut budget = MacroBudget {
            segments: 100_000,
            bytes: 100_000,
        };
        m.instantiate(params, 1e6, &mut Vec::new(), &mut budget)
            .unwrap()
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
        let pieces = evaluated(&m, &[1.0, 0.5]);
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

    fn piece_box(piece: &Piece) -> BBox {
        match piece {
            Piece::Circle { center, radius } => {
                let mut b = BBox::EMPTY;
                b.include_circle(*center, *radius);
                b
            }
            Piece::Outline { outline, .. } => outline.bbox(),
        }
    }

    /// Asserts that every piece, and so the whole shape, is centred near `at`.
    fn assert_centred(pieces: &[Exposed], at: Point) {
        let mut all = BBox::EMPTY;
        for (piece, _) in pieces {
            all.union(&piece_box(piece));
        }
        let c = all.center();
        assert!(
            (c.x - at.x).abs() < 1000 && (c.y - at.y).abs() < 1000,
            "centre {c:?}, want {at:?}"
        );
    }

    #[test]
    fn consecutive_cuts_overlap_and_later_exposure_can_refill_them() {
        let m = Macro {
            statements: [
                "1,0,10,0,0",
                "21,1,8,6,0,0,0",
                "1,0,2,-0.5,0",
                "1,0,2,0.5,0",
                "1,0,1,3,0",
                "1,1,0.5,0,0",
            ]
            .map(str::to_owned)
            .into(),
        };
        let pieces = merge_pieces(evaluated(&m, &[]), &mut Budget::new(1_000)).unwrap();
        assert_eq!(pieces.len(), 2);
        let mut counts = pieces
            .iter()
            .map(|(p, dark)| {
                assert!(*dark);
                let Piece::Outline { holes, .. } = p else {
                    panic!()
                };
                holes.len()
            })
            .collect::<Vec<_>>();
        counts.sort_unstable();
        assert_eq!(counts, [0, 2]);
    }

    /// G7-1: `n` dark discs, each followed by a clear one, `gap` nm to the right of the last.
    fn alternating(n: i64, gap: i64) -> Vec<Exposed> {
        let disc = |x: i64, y: i64| Piece::Circle {
            center: Point::new(x, y),
            radius: 100_000,
        };
        (0..n)
            .flat_map(|k| [(disc(k * gap, 0), true), (disc(k * gap, 300_000), false)])
            .collect()
    }

    #[test]
    fn alternating_exposures_do_not_rework_the_whole_shape() {
        let spent = |n: i64| {
            let mut budget = Budget::new(Budget::MAX_VERTICES);
            let out = merge_pieces(alternating(n, 300_000), &mut budget).unwrap();
            assert_eq!(out.len(), n as usize);
            Budget::MAX_VERTICES - budget.vertices
        };
        // Four times the pieces: linear work is four times as much, quadratic sixteen.
        let (small, large) = (spent(500), spent(2_000));
        assert!(large < 6 * small, "{small} then {large}");
    }

    #[test]
    fn overlapping_alternating_exposures_spend_the_budget() {
        // The clear discs reach into the one bar that all dark discs join.
        let mut pieces = alternating(200, 1_000);
        for (piece, dark) in &mut pieces {
            if let (Piece::Circle { center, .. }, false) = (piece, *dark) {
                center.y = 150_000;
            }
        }
        let mut budget = Budget::new(20_000);
        assert_eq!(merge_pieces(pieces.clone(), &mut budget), None);
        assert_eq!(budget.vertices, 0);
        let mut budget = Budget::new(Budget::MAX_VERTICES);
        assert!(resolve_exposure(pieces, &mut budget).is_some_and(|p| !p.is_empty()));
    }

    /// GB8-1
    #[test]
    fn crossings_count_where_edges_meet_but_not_shared_ends() {
        let count = |rings: &[&[[f64; 2]]]| {
            let rings: Vec<Vec<[f64; 2]>> = rings.iter().map(|r| r.to_vec()).collect();
            crossings(&edges(rings.iter()), 1_000, &mut 10_000).unwrap()
        };
        let square: &[[f64; 2]] = &[[0., 0.], [100., 0.], [100., 100.], [0., 100.]];
        assert_eq!(count(&[square]), 0);
        // The same edges again are one edge each.
        assert_eq!(count(&[square, square]), 0);
        // Two corners inside each other: two crossings.
        let moved = square
            .iter()
            .map(|p| [p[0] + 50., p[1] + 50.])
            .collect::<Vec<_>>();
        assert_eq!(count(&[square, &moved]), 2);
        // Side by side along part of an edge: the edges lie on each other, and the ends of one
        // touch the other.
        let beside: &[[f64; 2]] = &[[100., 20.], [200., 20.], [200., 80.], [100., 80.]];
        assert_eq!(count(&[square, beside]), 3);
        // A bow tie crosses itself once.
        assert_eq!(
            count(&[&[[0., 0.], [100., 100.], [100., 0.], [0., 100.]]]),
            1
        );
        // Both the count and the search for it stop.
        let bars: Vec<Vec<[f64; 2]>> = (0..50)
            .flat_map(|k| {
                let p = f64::from(k) * 10.;
                [
                    vec![[p, -5.], [p + 3., -5.], [p + 3., 600.], [p, 600.]],
                    vec![[-5., p], [600., p], [600., p + 3.], [-5., p + 3.]],
                ]
            })
            .collect();
        let edges = edges(bars.iter());
        assert_eq!(crossings(&edges, 100_000, &mut 1_000_000), Some(10_000));
        assert!(crossings(&edges, 100, &mut 1_000_000).is_some_and(|n| n > 100 && n < 400));
        assert_eq!(crossings(&edges, 100_000, &mut 500), None);
    }

    /// GB8-2
    #[test]
    fn resolving_stops_at_the_first_piece_past_the_budget() {
        let mut budget = Budget::new(1_000);
        let pieces = alternating(2_000, 300_000);
        assert_eq!(merge_pieces(pieces, &mut budget), None);
        assert_eq!(budget.vertices, 0);
        // Two pieces that both fit work.
        let mut budget = Budget::new(1_000);
        assert!(merge_pieces(alternating(1, 0), &mut budget).is_some());
        assert!(budget.vertices > 0);
    }

    /// G7-13: exact where a product of `f64` rounds, 100 m from the origin.
    #[test]
    fn convex_hulls_are_exact_far_from_the_origin() {
        let f = crate::warning::COORD_LIMIT / 2;
        // The turn at the middle point is one square nanometre.
        let (a, m, b) = (Point::ZERO, Point::new(f, f - 1), Point::new(f + 1, f));
        assert_eq!(convex_hull(vec![b, m, a, m]), [a, m, b]);
        assert_eq!(convex_hull(vec![b, a, b]), [a, b]);
        assert_eq!(convex_hull(vec![a, a]), [a]);
    }

    #[test]
    fn large_thermal_chords_stay_close_to_the_outer_circle() {
        let radius = 15_000_000.0;
        let pieces = thermal(Point::ZERO, radius, 9e6, 1e6, 0.0);
        let Piece::Outline { outline, .. } = &pieces[0] else {
            panic!()
        };
        let points = outline.flatten(1.0);
        let sum = points[0] + points[1];
        assert!(radius - sum.distance(Point::ZERO) / 2.0 < 5_001.0);
    }

    #[test]
    fn rotated_thermal_turns_its_centre_about_the_macro_origin() {
        let m = Macro {
            statements: vec!["7,2,0,1,0.6,0.1,90".into()],
        };
        let pieces = evaluated(&m, &[]);
        assert_eq!(pieces.len(), 4);
        assert_centred(&pieces, Point::from_mm(0.0, 2.0));
    }

    #[test]
    fn rotated_moire_keeps_rings_and_cross_hair_together() {
        let m = Macro {
            statements: vec!["6,2,0,1,0.1,0.1,1,0.05,1.2,90".into()],
        };
        let pieces = evaluated(&m, &[]);
        assert_eq!(pieces.len(), 3);
        for piece in &pieces {
            assert_centred(std::slice::from_ref(piece), Point::from_mm(0.0, 2.0));
        }
    }

    #[test]
    fn thermal_has_four_spokes_gaps() {
        let m = Macro {
            statements: vec!["7,0,0,1.0,0.6,0.2,0".into()],
        };
        assert_eq!(evaluated(&m, &[]).len(), 4);
    }
}
