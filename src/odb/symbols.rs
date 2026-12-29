//! ODB++ standard symbols: names such as `r10`, `rect20x10xr2`, `donut_r30x20` or
//! `thr40x30x45x4x5`, turned into geometry and, where the model has one, a pad shape.

use std::f64::consts::{PI, SQRT_2};

use ecad_model::board::PadShape;
use ecad_model::geometry::{Contour, Coord, PathSegment, Point, Size};

use super::parse::Units;
use crate::aperture::{Budget, Exposed, Piece, obround, resolve_exposure};
use crate::warning::{finite, point};

/// Corner treatment of a rectangle: which corners, in the model's order top-left, top-right,
/// bottom-left, bottom-right.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Corners {
    /// Square corners.
    Square,
    /// Rounded corners of this radius.
    Round(Coord, [bool; 4]),
    /// Chamfered corners of this leg.
    Chamfer(Coord, [bool; 4]),
}

/// A standard symbol, sizes in nanometres.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Std {
    /// `r<d>`.
    Round(Coord),
    /// `s<s>`.
    Square(Coord),
    /// `rect<w>x<h>[xr<r>|xc<c>[x<corners>]]`.
    Rect(Coord, Coord, Corners),
    /// `oval<w>x<h>`.
    Oval(Coord, Coord),
    /// `di<w>x<h>`.
    Diamond(Coord, Coord),
    /// `oct<w>x<h>x<r>`.
    Octagon(Coord, Coord, Coord),
    /// `donut_r<od>x<id>`.
    DonutRound(Coord, Coord),
    /// `donut_s<od>x<id>`.
    DonutSquare(Coord, Coord),
    /// `donut_sr<od>x<id>`: a square outside with a round hole.
    DonutSquareRound(Coord, Coord),
    /// `donut_rc<w>x<h>x<lw>`: a rectangular ring of line width `lw`.
    DonutRect(Coord, Coord, Coord),
    /// `donut_o<w>x<h>x<lw>`: an oval ring.
    DonutOval(Coord, Coord, Coord),
    /// `hex_l<w>x<h>x<r>` (points left and right) and `hex_s` (points up and down).
    Hexagon(Coord, Coord, Coord, bool),
    /// `bfr<d>` and `bfs<s>`: butterflies (two opposite quarters), round or square.
    Butterfly(Coord, bool),
    /// `tri<base>x<h>`.
    Triangle(Coord, Coord),
    /// `oval_h<w>x<h>`: half oval (flat left side).
    HalfOval(Coord, Coord),
    /// `el<w>x<h>`.
    Ellipse(Coord, Coord),
    /// Round thermals `thr`/`ths`: outer and inner diameter, angle, spokes, gap.
    ThermalRound(Coord, Coord, f64, u32, Coord),
    /// Square thermals `s_ths`/`s_tho`: outer and inner size, angle, spokes, gap.
    ThermalSquare(Coord, Coord, f64, u32, Coord),
    /// `sr_ths`: a square thermal with a round inside.
    ThermalSquareRound(Coord, Coord, f64, u32, Coord),
    /// Rectangular thermals `rc_ths`/`rc_tho`: width, height, angle, spokes, gap, ring width.
    ThermalRect(Coord, Coord, f64, u32, Coord, Coord),
    /// `moire<ring w>x<ring gap>x<rings>x<line w>x<line len>x<angle>`.
    Moire(Coord, Coord, u32, Coord, Coord, f64),
    /// `hole<d>x<p>x<tp>x<tm>`: a hole symbol, drawn as its diameter, with its plating
    /// letter (`p` plated, `v` via, `n` not plated) when it has one.
    Hole(Coord, Option<bool>),
    /// `null<n>`: draws nothing.
    Null,
}

fn number(text: &str) -> Option<f64> {
    finite(text).filter(|v| *v >= 0.0)
}

fn numbers(text: &str) -> Option<Vec<f64>> {
    text.split('x').map(number).collect()
}

/// The diameter and plating of a hole symbol after its `hole` prefix: `<d>` alone, or
/// `<d>x<p>x<tp>x<tm>` with a plating letter (`p`, `v` or `n`) and the plus and minus
/// tolerances. Older writers put a number in place of the letter.
fn hole(rest: &str) -> Option<(f64, Option<bool>)> {
    let mut parts = rest.split('x');
    let d = number(parts.next()?)?;
    let plated = match parts.next() {
        None => None,
        Some("p" | "v") => Some(true),
        Some("n") => Some(false),
        Some(other) => {
            number(other)?;
            None
        }
    };
    for tolerance in parts {
        tolerance.parse::<f64>().ok().filter(|v| v.is_finite())?;
    }
    Some((d, plated))
}

/// ODB++ numbers rectangle corners 1 top-right, 2 top-left, 3 bottom-left, 4 bottom-right.
fn corner_set(digits: Option<&str>) -> Option<[bool; 4]> {
    let Some(d) = digits else {
        return Some([true; 4]);
    };
    let mut c = [false; 4];
    for ch in d.chars() {
        match ch {
            '1' => c[1] = true,
            '2' => c[0] = true,
            '3' => c[2] = true,
            '4' => c[3] = true,
            _ => return None,
        }
    }
    Some(c)
}

impl Std {
    /// Parses a standard symbol name (lower case). `units` gives the size unit.
    pub fn parse(name: &str, units: Units) -> Option<Std> {
        let s = |v: f64| units.size(v);
        let n = |rest: &str, count: usize| numbers(rest).filter(|v| v.len() == count);
        let n_at_least = |rest: &str, count: usize| numbers(rest).filter(|v| v.len() >= count);
        let spokes = |v: f64| (v.round() as u32).min(64);
        if let Some(rest) = name.strip_prefix("rect") {
            let parts: Vec<&str> = rest.split('x').collect();
            if parts.len() < 2 {
                return None;
            }
            let w = number(parts[0])?;
            let h = number(parts[1])?;
            let corners = match parts.get(2) {
                None => Corners::Square,
                Some(p) => {
                    let set = corner_set(parts.get(3).copied())?;
                    if let Some(r) = p.strip_prefix('r') {
                        Corners::Round(s(number(r)?), set)
                    } else {
                        Corners::Chamfer(s(number(p.strip_prefix('c')?)?), set)
                    }
                }
            };
            return Some(Std::Rect(s(w), s(h), corners));
        }
        if let Some(rest) = name.strip_prefix("hole") {
            return hole(rest).map(|(d, plated)| Std::Hole(s(d), plated));
        }
        let table: &[(&str, usize)] = &[
            ("donut_rc", 3),
            ("donut_sr", 2),
            ("donut_r", 2),
            ("donut_s", 2),
            ("donut_o", 3),
            ("oval_h", 2),
            ("oval", 2),
            ("rc_ths", 6),
            ("rc_tho", 6),
            ("s_ths", 5),
            ("s_tho", 5),
            ("sr_ths", 5),
            ("thr", 5),
            ("ths", 5),
            ("hex_l", 3),
            ("hex_s", 3),
            ("bfr", 1),
            ("bfs", 1),
            ("tri", 2),
            ("oct", 3),
            ("moire", 6),
            ("null", 1),
            ("di", 2),
            ("el", 2),
            ("r", 1),
            ("s", 1),
        ];
        for &(prefix, count) in table {
            let Some(rest) = name.strip_prefix(prefix) else {
                continue;
            };
            let v = if prefix == "null" {
                n_at_least(rest, count)?
            } else {
                n(rest, count)?
            };
            return Some(match prefix {
                "donut_rc" => Std::DonutRect(s(v[0]), s(v[1]), s(v[2])),
                "donut_sr" => Std::DonutSquareRound(s(v[0]), s(v[1])),
                "donut_s" => Std::DonutSquare(s(v[0]), s(v[1])),
                "donut_r" => Std::DonutRound(s(v[0]), s(v[1])),
                "donut_o" => Std::DonutOval(s(v[0]), s(v[1]), s(v[2])),
                "oval_h" => Std::HalfOval(s(v[0]), s(v[1])),
                "oval" => Std::Oval(s(v[0]), s(v[1])),
                "rc_ths" | "rc_tho" => {
                    Std::ThermalRect(s(v[0]), s(v[1]), v[2], spokes(v[3]), s(v[4]), s(v[5]))
                }
                "s_ths" | "s_tho" => {
                    Std::ThermalSquare(s(v[0]), s(v[1]), v[2], spokes(v[3]), s(v[4]))
                }
                "sr_ths" => Std::ThermalSquareRound(s(v[0]), s(v[1]), v[2], spokes(v[3]), s(v[4])),
                "thr" | "ths" => Std::ThermalRound(s(v[0]), s(v[1]), v[2], spokes(v[3]), s(v[4])),
                "hex_l" => Std::Hexagon(s(v[0]), s(v[1]), s(v[2]), true),
                "hex_s" => Std::Hexagon(s(v[0]), s(v[1]), s(v[2]), false),
                "bfr" => Std::Butterfly(s(v[0]), true),
                "bfs" => Std::Butterfly(s(v[0]), false),
                "tri" => Std::Triangle(s(v[0]), s(v[1])),
                "oct" => Std::Octagon(s(v[0]), s(v[1]), s(v[2])),
                "moire" => Std::Moire(s(v[0]), s(v[1]), spokes(v[2]), s(v[3]), s(v[4]), v[5]),
                "null" => Std::Null,
                "di" => Std::Diamond(s(v[0]), s(v[1])),
                "el" => Std::Ellipse(s(v[0]), s(v[1])),
                "r" => Std::Round(s(v[0])),
                _ => Std::Square(s(v[0])),
            });
        }
        None
    }

    /// The width a line drawn with this symbol has, and whether its ends are square: only
    /// round and square symbols draw lines.
    pub fn line_width(self) -> Option<(Coord, bool)> {
        match self {
            Std::Round(d) | Std::Hole(d, _) => Some((d, false)),
            Std::Square(s) => Some((s, true)),
            _ => None,
        }
    }

    /// The pad shape and size in the symbol's own frame. The caller must
    /// mirror any asymmetric chamfers when placing the symbol.
    pub fn pad_shape(self) -> Option<(PadShape, Size)> {
        let all = [true; 4];
        Some(match self {
            Std::Round(d) | Std::Hole(d, _) => (PadShape::Circle, Size::new(d, d)),
            Std::Square(s) => (PadShape::Rect, Size::new(s, s)),
            Std::Rect(w, h, Corners::Square) => (PadShape::Rect, Size::new(w, h)),
            Std::Rect(w, h, Corners::Round(r, c)) if c == all => {
                (PadShape::RoundRect { corner_radius: r }, Size::new(w, h))
            }
            Std::Rect(w, h, Corners::Chamfer(k, corners)) => (
                PadShape::Chamfered {
                    chamfer: k,
                    corners,
                    corner_radius: 0,
                },
                Size::new(w, h),
            ),
            Std::Oval(w, h) => (PadShape::Oval, Size::new(w, h)),
            Std::Octagon(w, h, r) => (
                PadShape::Chamfered {
                    chamfer: r,
                    corners: all,
                    corner_radius: 0,
                },
                Size::new(w, h),
            ),
            _ => return None,
        })
    }

    /// Whether it joins copper or marks a place, and is no land.
    pub fn is_thermal(self) -> bool {
        matches!(
            self,
            Std::ThermalRound(..)
                | Std::ThermalSquare(..)
                | Std::ThermalSquareRound(..)
                | Std::ThermalRect(..)
                | Std::Moire(..)
                | Std::Null
        )
    }

    /// The symbol's geometry around its origin: dark pieces only.
    pub fn pieces(self) -> Vec<Exposed> {
        let outline = |c: Contour| {
            (
                Piece::Outline {
                    outline: c,
                    holes: Vec::new(),
                },
                true,
            )
        };
        let ring = |outer: Contour, inner: Contour| {
            (
                Piece::Outline {
                    outline: outer,
                    holes: vec![inner],
                },
                true,
            )
        };
        let rect = |w: Coord, h: Coord| {
            Contour::rect(Point::new(-w / 2, -h / 2), Point::new(w / 2, h / 2))
        };
        // A hole without a size leaves the outline solid. A hole that covers the outline
        // leaves nothing.
        let round = |od: Coord, id: Coord| {
            let outer = Contour::circle(Point::ZERO, od / 2);
            if id <= 0 {
                vec![outline(outer)]
            } else if id >= od {
                Vec::new()
            } else {
                vec![ring(outer, Contour::circle(Point::ZERO, id / 2))]
            }
        };
        let square_round = |od: Coord, id: Coord| {
            if id <= 0 {
                vec![outline(rect(od, od))]
            } else if id as f64 >= od as f64 * SQRT_2 {
                Vec::new()
            } else {
                vec![ring(rect(od, od), Contour::circle(Point::ZERO, id / 2))]
            }
        };
        let square = |w: Coord, h: Coord, (iw, ih): (Coord, Coord)| {
            if iw <= 0 || ih <= 0 {
                vec![outline(rect(w, h))]
            } else if iw >= w && ih >= h {
                Vec::new()
            } else {
                vec![ring(rect(w, h), rect(iw, ih))]
            }
        };
        match self {
            Std::Null => Vec::new(),
            Std::Round(d) | Std::Hole(d, _) => vec![(
                Piece::Circle {
                    center: Point::ZERO,
                    radius: d / 2,
                },
                true,
            )],
            Std::Square(s) => vec![outline(rect(s, s))],
            Std::Rect(w, h, corners) => vec![outline(rect_contour(w, h, corners))],
            Std::Oval(w, h) => vec![outline(obround(w, h))],
            Std::Diamond(w, h) => vec![outline(Contour::from_points(&[
                Point::new(w / 2, 0),
                Point::new(0, h / 2),
                Point::new(-w / 2, 0),
                Point::new(0, -h / 2),
            ]))],
            Std::Octagon(w, h, r) => {
                vec![outline(rect_contour(w, h, Corners::Chamfer(r, [true; 4])))]
            }
            Std::DonutRound(od, id) if id <= 0 => Std::Round(od).pieces(),
            Std::DonutRound(od, id) => round(od, id),
            Std::DonutSquare(od, id) => square(od, od, (id, id)),
            Std::DonutSquareRound(od, id) => square_round(od, id),
            Std::DonutRect(w, h, lw) => square(w, h, (w - 2 * lw, h - 2 * lw)),
            Std::DonutOval(w, h, lw) => {
                let (iw, ih) = (w - 2 * lw, h - 2 * lw);
                if iw <= 0 || ih <= 0 {
                    vec![outline(obround(w, h))]
                } else if lw <= 0 {
                    Vec::new()
                } else {
                    vec![ring(obround(w, h), obround(iw, ih))]
                }
            }
            Std::Hexagon(w, h, r, horizontal) => {
                let (w, h) = if horizontal { (w, h) } else { (h, w) };
                let pts = [
                    Point::new(-w / 2, 0),
                    Point::new(-w / 2 + r, h / 2),
                    Point::new(w / 2 - r, h / 2),
                    Point::new(w / 2, 0),
                    Point::new(w / 2 - r, -h / 2),
                    Point::new(-w / 2 + r, -h / 2),
                ];
                let pts: Vec<Point> = if horizontal {
                    pts.to_vec()
                } else {
                    pts.iter().map(|p| Point::new(p.y, p.x)).collect()
                };
                vec![outline(Contour::from_points(&pts))]
            }
            Std::Butterfly(d, round) => {
                let r = d / 2;
                // The top-left and bottom-right quarters.
                [(-1, 1), (1, -1)]
                    .into_iter()
                    .map(|(sx, sy)| {
                        let corner = Point::new(sx * r, sy * r);
                        let c = if round {
                            let a = Point::new(sx * r, 0);
                            Contour {
                                start: Point::ZERO,
                                segments: vec![
                                    PathSegment::Line { to: a },
                                    PathSegment::Arc {
                                        center: Point::ZERO,
                                        to: Point::new(0, sy * r),
                                        sweep: if sx * sy > 0 { 90.0 } else { -90.0 },
                                    },
                                ],
                            }
                        } else {
                            Contour::from_points(&[
                                Point::ZERO,
                                Point::new(sx * r, 0),
                                corner,
                                Point::new(0, sy * r),
                            ])
                        };
                        outline(c)
                    })
                    .collect()
            }
            Std::Triangle(b, h) => vec![outline(Contour::from_points(&[
                Point::new(-b / 2, -h / 2),
                Point::new(b / 2, -h / 2),
                Point::new(0, h / 2),
            ]))],
            Std::HalfOval(w, h) => {
                // Flat on the left, round on the right.
                let r = h / 2;
                let x = w / 2 - r;
                vec![outline(Contour {
                    start: Point::new(-w / 2, -r),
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
                            to: Point::new(-w / 2, r),
                        },
                    ],
                })]
            }
            Std::Ellipse(w, h) => {
                let pts: Vec<Point> = (0..72)
                    .map(|i| {
                        let a = f64::from(i) * PI / 36.0;
                        point(w as f64 / 2.0 * a.cos(), h as f64 / 2.0 * a.sin())
                    })
                    .collect();
                vec![outline(Contour::from_points(&pts))]
            }
            Std::ThermalRound(od, id, angle, n, gap) => thermal(round(od, id), od, angle, n, gap),
            Std::ThermalSquare(os, is, angle, n, gap) => {
                thermal(square(os, os, (is, is)), os, angle, n, gap)
            }
            Std::ThermalSquareRound(os, id, angle, n, gap) => {
                thermal(square_round(os, id), os, angle, n, gap)
            }
            Std::ThermalRect(w, h, angle, n, gap, air) => thermal(
                square(w, h, (w - 2 * air, h - 2 * air)),
                w.max(h),
                angle,
                n,
                gap,
            ),
            Std::Moire(rw, rg, rings, lw, ll, angle) => {
                let mut out = Vec::new();
                for k in 0..rings {
                    let k = Coord::from(k);
                    let outer = ll / 2 - k * (rw + rg);
                    let inner = outer - rw;
                    if outer <= 0 {
                        break;
                    }
                    if inner <= 0 {
                        out.push((
                            Piece::Circle {
                                center: Point::ZERO,
                                radius: outer,
                            },
                            true,
                        ));
                    } else {
                        out.push(ring(
                            Contour::circle(Point::ZERO, outer),
                            Contour::circle(Point::ZERO, inner),
                        ));
                    }
                }
                for a in [angle, angle + 90.0] {
                    let pts: Vec<Point> = rect(ll, lw)
                        .flatten(1.0)
                        .into_iter()
                        .map(|p| p.rotated(Point::ZERO, a))
                        .collect();
                    out.push(outline(Contour::from_points(&pts)));
                }
                out
            }
        }
    }
}

/// A ring with `n` straight gaps of width `gap`, the first at `angle` degrees
/// (counter-clockwise from +X, as ODB++ measures spoke angles).
fn thermal(mut pieces: Vec<Exposed>, size: Coord, angle: f64, n: u32, gap: Coord) -> Vec<Exposed> {
    if n > 0 && gap > 0 {
        let len = size;
        for k in 0..n {
            let a = angle + 360.0 * f64::from(k) / f64::from(n);
            let pts: Vec<Point> = [
                Point::new(0, -gap / 2),
                Point::new(len, -gap / 2),
                Point::new(len, gap / 2),
                Point::new(0, gap / 2),
            ]
            .iter()
            .map(|p| p.rotated(Point::ZERO, a))
            .collect();
            pieces.push((
                Piece::Outline {
                    outline: Contour::from_points(&pts),
                    holes: Vec::new(),
                },
                false,
            ));
        }
    }
    // One small operation: a ring and at most 64 spokes.
    let mut budget = Budget::new(Budget::MAX_VERTICES);
    resolve_exposure(pieces, &mut budget).unwrap_or_default()
}

/// A `w` by `h` rectangle around the origin with the given corners.
fn rect_contour(w: Coord, h: Coord, corners: Corners) -> Contour {
    let (x, y) = (w / 2, h / 2);
    let (k, set, round) = match corners {
        Corners::Square => return Contour::rect(Point::new(-x, -y), Point::new(x, y)),
        Corners::Round(r, set) => (r.clamp(0, x.min(y)), set, true),
        Corners::Chamfer(c, set) => (c.clamp(0, x.min(y)), set, false),
    };
    if k == 0 {
        return Contour::rect(Point::new(-x, -y), Point::new(x, y));
    }
    let [tl, tr, bl, br] = set;
    // Counter-clockwise from the bottom-left corner: each corner is (point, cut, incoming
    // direction, outgoing direction).
    let list = [
        (Point::new(-x, -y), bl, (0, -1), (1, 0)),
        (Point::new(x, -y), br, (1, 0), (0, 1)),
        (Point::new(x, y), tr, (0, 1), (-1, 0)),
        (Point::new(-x, y), tl, (-1, 0), (0, -1)),
    ];
    let mut pts: Vec<(Point, Option<Point>)> = Vec::new();
    for (p, cut, (ix, iy), (ox, oy)) in list {
        if cut {
            // Back along the incoming edge, then forward along the outgoing one.
            let a = Point::new(p.x - ix * k, p.y - iy * k);
            let b = Point::new(p.x + ox * k, p.y + oy * k);
            let center = round.then(|| Point::new(p.x - ix * k + ox * k, p.y - iy * k + oy * k));
            pts.push((a, None));
            pts.push((b, center));
        } else {
            pts.push((p, None));
        }
    }
    let mut segments = Vec::new();
    for &(p, center) in &pts[1..] {
        segments.push(match center {
            Some(center) => PathSegment::Arc {
                center,
                to: p,
                sweep: 90.0,
            },
            None => PathSegment::Line { to: p },
        });
    }
    let start = pts[0].0;
    Contour { start, segments }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ecad_model::geometry::signed_area;

    #[test]
    fn names_parse_in_mils_and_microns() {
        assert_eq!(Std::parse("r10", Units::Inch), Some(Std::Round(254_000)));
        assert_eq!(Std::parse("r10", Units::Mm), Some(Std::Round(10_000)));
        assert_eq!(
            Std::parse("rect20x10xr2", Units::Mm),
            Some(Std::Rect(20_000, 10_000, Corners::Round(2_000, [true; 4])))
        );
        assert_eq!(
            Std::parse("rect20x10xc2x12", Units::Mm),
            Some(Std::Rect(
                20_000,
                10_000,
                Corners::Chamfer(2_000, [true, true, false, false])
            ))
        );
        assert_eq!(
            Std::parse("donut_r30x20", Units::Mm),
            Some(Std::DonutRound(30_000, 20_000))
        );
        assert!(matches!(
            Std::parse("thr40x30x45x4x5", Units::Mm),
            Some(Std::ThermalRound(40_000, 30_000, _, 4, 5_000))
        ));
        // O6-6: the hole symbol's second field is a plating letter.
        assert_eq!(
            Std::parse("hole300xpx0x0", Units::Mm),
            Some(Std::Hole(300_000, Some(true)))
        );
        assert_eq!(
            Std::parse("hole1000xnx50x50", Units::Inch),
            Some(Std::Hole(25_400_000, Some(false)))
        );
        assert_eq!(
            Std::parse("hole12xvx1x1", Units::Inch),
            Some(Std::Hole(304_800, Some(true)))
        );
        assert_eq!(
            Std::parse("hole300", Units::Mm),
            Some(Std::Hole(300_000, None))
        );
        assert_eq!(Std::parse("hole300xq", Units::Mm), None);
        assert_eq!(Std::parse("special_pad", Units::Mm), None);
        assert_eq!(Std::parse("s", Units::Mm), None);
        for bad in [
            "rect-1x10xr1",
            "rect10xNaN",
            "rect10x10xc-2",
            "rect10x10xrinf",
        ] {
            assert_eq!(Std::parse(bad, Units::Mm), None, "{bad}");
        }
    }

    #[test]
    fn rounded_corners_close_the_outline() {
        let c = rect_contour(20, 10, Corners::Round(2, [true; 4]));
        let pts = c.flatten(0.1);
        let (mut minx, mut maxx) = (Coord::MAX, Coord::MIN);
        for p in &pts {
            minx = minx.min(p.x);
            maxx = maxx.max(p.x);
        }
        assert_eq!((minx, maxx), (-10, 10));
        assert!(c.signed_area() > 0.0);
        // Partial chamfer: only the top two corners are cut.
        let c = rect_contour(20, 10, Corners::Chamfer(2, [true, true, false, false]));
        assert_eq!(c.flatten(0.1).len(), 6);
    }

    /// O6-8: `donut_sr` is a square outside with a round hole, `donut_s` square in both.
    #[test]
    fn square_donuts_have_their_own_holes() {
        let hole_area = |name: &str| {
            let std = Std::parse(name, Units::Mm).unwrap();
            let pieces = std.pieces();
            let [(Piece::Outline { outline, holes }, true)] = pieces.as_slice() else {
                panic!("{pieces:?}")
            };
            let area = |c: &Contour| signed_area(&c.flatten(1.0)).abs();
            assert!((area(outline) - 1e12).abs() < 1.0);
            area(&holes[0])
        };
        let round = hole_area("donut_sr1000x500");
        let square = hole_area("donut_s1000x500");
        assert!((square - 2.5e11).abs() < 1.0, "{square}");
        let circle = PI * 2.5e5 * 2.5e5;
        assert!((round - circle).abs() < circle * 0.01, "{round}");
    }

    /// The area the pieces of a symbol cover, in square micrometres.
    fn area(name: &str) -> f64 {
        let pieces = Std::parse(name, Units::Mm).unwrap().pieces();
        let one = |c: &Contour| signed_area(&c.flatten(10.0)).abs();
        pieces
            .iter()
            .map(|(p, _)| match p {
                Piece::Circle { radius, .. } => PI * (*radius as f64).powi(2),
                Piece::Outline { outline, holes } => {
                    one(outline) - holes.iter().map(one).sum::<f64>()
                }
            })
            .sum::<f64>()
            / 1e6
    }

    /// GO8-18 (b): no hole of negative size, and none larger than the outline.
    #[test]
    fn rings_without_room_for_a_hole_are_solid() {
        let near = |name: &str, want: f64| {
            let got = area(name);
            assert!((got - want).abs() <= want * 0.001, "{name}: {got} {want}");
        };
        near("donut_rc1000x200x150", 200_000.0);
        near("rc_ths1000x200x0x0x0x150", 200_000.0);
        near("donut_rc1000x500x100", 500_000.0 - 800.0 * 300.0);
        near("donut_o1000x200x150", 800.0 * 200.0 + PI * 1e4);
        for empty in [
            "donut_r500x1000",
            "donut_s500x1000",
            "donut_sr500x1000",
            "donut_r500x500",
            "thr500x1000x0x4x50",
            "s_ths500x1000x0x4x50",
            "sr_ths500x1000x0x4x50",
        ] {
            let pieces = Std::parse(empty, Units::Mm).unwrap().pieces();
            assert!(pieces.is_empty(), "{empty}: {pieces:?}");
        }
    }

    /// GO8-18 (c): the square-round thermal has a round inside, as `donut_sr` has.
    #[test]
    fn a_square_round_thermal_is_round_inside() {
        let ring = area("sr_ths1000x600x0x0x0");
        let want = 1e6 - PI * 9e4;
        assert!((ring - want).abs() < 1_000.0, "{ring} {want}");
        let square = area("s_ths1000x600x0x0x0");
        assert!((square - 640_000.0).abs() < 1.0, "{square}");
    }

    #[test]
    fn thermals_have_gaps() {
        let p = Std::ThermalRound(40_000, 30_000, 45.0, 4, 5_000).pieces();
        assert_eq!(p.len(), 4);
        assert!(p.iter().all(|(_, dark)| *dark));
    }
}
