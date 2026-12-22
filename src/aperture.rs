//! Apertures: standard templates, aperture macros, and the geometry they flash.
//!
//! Geometry here is in nanometres, relative to the flash point, before the aperture
//! transformations (`LM`, `LR`, `LS`) are applied.

use std::collections::HashMap;

use ecad_model::geometry::{Contour, Coord, PathSegment, Point, signed_area};

use crate::warning::{point, to_coord};

/// Deepest nesting of parentheses and signs in a macro expression.
const MAX_EXPRESSION_DEPTH: usize = 64;

fn too_deep() -> String {
    format!("expression nested deeper than {MAX_EXPRESSION_DEPTH} levels is read as 0")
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

    /// The flashed geometry.
    pub fn pieces(&self) -> Vec<Exposed> {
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
    /// to `problems`.
    pub fn instantiate(
        &self,
        params: &[f64],
        to_nm: f64,
        problems: &mut Vec<String>,
    ) -> Vec<Exposed> {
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
                    // Code, exposure, n, n + 1 points and the rotation: never read more points
                    // than the statement holds.
                    let declared = a(2).max(0.0) as usize;
                    let n = declared.min(args.len().saturating_sub(6) / 2);
                    if n < declared {
                        problems.push(format!(
                            "outline declares {declared} vertices but gives {n}"
                        ));
                    }
                    let pts: Vec<Point> = (0..=n).map(|i| p(a(3 + 2 * i), a(4 + 2 * i))).collect();
                    let rot = a(5 + 2 * n);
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
        out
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

/// The vertices the boolean operations of one image or job may still work on. Every change
/// from dark to clear inside an aperture is one more operation over what it touches, so a
/// small file could otherwise ask for quadratic work. Once spent, it stays spent.
#[derive(Debug)]
pub struct Budget(usize);

impl Budget {
    /// About ten seconds of work in a release build; real apertures use a few thousand.
    pub const MAX_VERTICES: usize = 50_000_000;

    /// A budget of `vertices`.
    pub fn new(vertices: usize) -> Self {
        Self(vertices)
    }

    fn spend(&mut self, vertices: usize) -> Option<()> {
        let left = self.0.checked_sub(vertices);
        self.0 = left.unwrap_or(0);
        left.map(|_| ())
    }
}

/// A flattened area: the outline counter-clockwise, then the holes clockwise, so that under
/// the non-zero rule it covers exactly its own area.
type Area = Vec<Vec<[f64; 2]>>;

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
    // Arcs are flattened to 1 um.
    let ring = |c: &Contour, outer: bool| {
        let mut points = c.flatten(1_000.0);
        if (signed_area(&points) > 0.0) != outer {
            points.reverse();
        }
        points
            .into_iter()
            .map(|p| [p.x as f64, p.y as f64])
            .collect::<Vec<_>>()
    };
    let area = |piece: &Piece| -> Area {
        match piece {
            Piece::Circle { center, radius } => {
                vec![ring(&Contour::circle(*center, *radius), true)]
            }
            Piece::Outline { outline, holes } => std::iter::once(ring(outline, true))
                .chain(holes.iter().map(|h| ring(h, false)))
                .collect(),
        }
    };
    let vertices = |areas: &[Area]| areas.iter().flatten().map(Vec::len).sum::<usize>();
    // The dark areas so far, which may overlap, and the box of each.
    let mut dark_areas: Vec<Area> = Vec::new();
    let mut boxes: Vec<[f64; 4]> = Vec::new();
    for run in pieces.chunk_by(|a, b| a.1 == b.1) {
        let dark = run[0].1;
        if !dark && dark_areas.is_empty() {
            continue;
        }
        let areas = run
            .iter()
            .map(|(piece, _)| area(piece))
            .filter(|s| s.first().is_some_and(|r| r.len() >= 3));
        if dark {
            for a in areas {
                boxes.push(area_box(&a));
                dark_areas.push(a);
            }
            continue;
        }
        let cuts: Vec<Area> = areas.collect();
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
        for a in touched.overlay(&cuts, OverlayRule::Difference, FillRule::NonZero) {
            boxes.push(area_box(&a));
            dark_areas.push(a);
        }
    }
    budget.spend(vertices(&dark_areas))?;
    let contour = |r: &Vec<[f64; 2]>| {
        Contour::from_points(&r.iter().map(|&[x, y]| point(x, y)).collect::<Vec<_>>())
    };
    let merged = dark_areas.simplify_shape(FillRule::NonZero);
    let resolved = merged.iter().filter_map(|area| {
        let (outer, holes) = area.split_first()?;
        Some((
            Piece::Outline {
                outline: contour(outer),
                holes: holes.iter().map(contour).collect(),
            },
            true,
        ))
    });
    Some(resolved.collect())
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
            point(r * t.cos(), r * t.sin())
        };
        let mut pts = Vec::new();
        // Reserve half the model tolerance for this first approximation,
        // leaving room for later contour flattening in the viewer.
        let tolerance = ecad_model::outline::DEFAULT_TOLERANCE as f64 / 2.0;
        let steps = ecad_model::geometry::arc_steps(ro, a1 - a0, tolerance).max(16);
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

    #[test]
    fn macro_circle_and_outline() {
        let m = Macro {
            statements: vec![
                "0 comment".into(),
                "1,1,$1,0,0".into(),
                "21,0,$2,$2,0,0,45".into(),
            ],
        };
        let pieces = m.instantiate(&[1.0, 0.5], 1e6, &mut Vec::new());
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
        let pieces = merge_pieces(
            m.instantiate(&[], 1e6, &mut Vec::new()),
            &mut Budget::new(1_000),
        )
        .unwrap();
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
            Budget::MAX_VERTICES - budget.0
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
        assert_eq!(budget.0, 0);
        let mut budget = Budget::new(Budget::MAX_VERTICES);
        assert!(resolve_exposure(pieces, &mut budget).is_some_and(|p| !p.is_empty()));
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
        let pieces = m.instantiate(&[], 1e6, &mut Vec::new());
        assert_eq!(pieces.len(), 4);
        assert_centred(&pieces, Point::from_mm(0.0, 2.0));
    }

    #[test]
    fn rotated_moire_keeps_rings_and_cross_hair_together() {
        let m = Macro {
            statements: vec!["6,2,0,1,0.1,0.1,1,0.05,1.2,90".into()],
        };
        let pieces = m.instantiate(&[], 1e6, &mut Vec::new());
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
        assert_eq!(m.instantiate(&[], 1e6, &mut Vec::new()).len(), 4);
    }
}
