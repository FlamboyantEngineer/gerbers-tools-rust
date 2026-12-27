//! Which aperture flashes a shape: a standard one where one fits, else a macro.

use std::fmt::Write as _;

use ecad_model::geometry::{Contour, Coord, PathSegment, Point, Polygon, Shape, signed_area};
use ecad_model::outline::point_in_polygon;

use super::outline::{edges, joined, with_holes_apart};
use super::{Format, TOLERANCE};
use crate::aperture::{Budget, MAX_HELD_VERTICES, Piece, merge_pieces};

/// An aperture, by its sizes in nanometres.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(super) enum Aperture {
    Circle(Coord),
    Rect(Coord, Coord),
    Obround(Coord, Coord),
    /// The primitives of a macro without variables.
    Macro(String),
}

/// Most corners of an outline primitive that the format allows.
const MAX_MACRO_CORNERS: usize = 5_000;
/// Most edges of an outline whose arcs are looked at one by one.
const MAX_CURVED_EDGES: usize = 64;

/// The standard aperture that has exactly this outline, and where its centre is.
pub(super) fn standard(outline: &Contour) -> Option<(Aperture, Point)> {
    let outline = joined(outline);
    let bounds = outline.bbox();
    let (w, h) = (bounds.width(), bounds.height());
    // The centre has to be a whole number of nanometres.
    if w % 2 != 0 || h % 2 != 0 || w == 0 || h == 0 {
        return None;
    }
    let mut from = outline.start;
    let mut sides = outline.segments.iter().map(|s| {
        let start = std::mem::replace(&mut from, s.end());
        matches!(s, PathSegment::Line { to } if start.x == to.x || start.y == to.y)
    });
    // Four sides along the axes, with four corners: the box itself.
    if outline.segments.len() == 4 && sides.all(|along| along) {
        let area = signed_area(&outline.flatten(TOLERANCE)).abs();
        let full = w as f64 * h as f64;
        return ((area - full).abs() < 1.0).then_some((Aperture::Rect(w, h), bounds.center()));
    }
    let (a, b, width) = crate::stadium_axis(&Shape::Polygon(Polygon::simple(outline)))?;
    let aperture = if a == b {
        Aperture::Circle(width)
    } else if (a.x == b.x && width == w) || (a.y == b.y && width == h) {
        Aperture::Obround(w, h)
    } else {
        return None;
    };
    Some((aperture, bounds.center()))
}

/// The aperture that flashes all these areas at once, and where. A macro is flashed at
/// `origin`. `None` when it would be larger than a macro may be, or has no area.
pub(super) fn flash(
    polygons: &[Polygon],
    origin: Point,
    format: Format,
) -> Option<(Aperture, Point)> {
    if let [polygon] = polygons {
        if polygon.holes.is_empty()
            && let Some(found) = standard(&polygon.outline)
        {
            return Some(found);
        }
        return macro_of(polygons, origin, format).map(|m| (m, origin));
    }
    if polygons.iter().all(|p| p.holes.is_empty()) {
        return macro_of(polygons, origin, format).map(|m| (m, origin));
    }
    // A hole of one area must not cut another.
    let mut pieces = Vec::new();
    for polygon in polygons {
        pieces.extend(with_holes_apart(polygon)?.iter().map(|p| {
            let (outline, holes) = (p.outline.clone(), p.holes.clone());
            (Piece::Outline { outline, holes }, true)
        }));
    }
    let merged = merge_pieces(pieces, &mut Budget::new(MAX_HELD_VERTICES))?;
    let mut apart: Vec<Polygon> = merged
        .into_iter()
        .map(|(piece, _)| match piece {
            Piece::Circle { center, radius } => Polygon::simple(Contour::circle(center, radius)),
            Piece::Outline { outline, holes } => Polygon { outline, holes },
        })
        .collect();
    // What lies in a hole of another area is smaller, and drawn after the hole.
    apart.sort_by(|a, b| {
        let area = |p: &Polygon| p.outline.signed_area().abs();
        area(b).total_cmp(&area(a))
    });
    macro_of(&apart, origin, format).map(|m| (m, origin))
}

fn macro_of(polygons: &[Polygon], origin: Point, format: Format) -> Option<Aperture> {
    let mut text = String::new();
    for polygon in polygons {
        let (corners, discs) = body(&polygon.outline);
        outline_primitive(&mut text, 1, &corners, origin, format)?;
        for (center, radius) in discs {
            let at = center - origin;
            let [d, x, y] = [2 * radius, at.x, at.y].map(|v| format.size(v));
            // Writing to a `String` cannot fail.
            let _ = writeln!(text, "1,1,{d},{x},{y}*");
        }
        for hole in &polygon.holes {
            outline_primitive(&mut text, 0, &hole.flatten(TOLERANCE), origin, format)?;
        }
    }
    (!text.is_empty()).then_some(Aperture::Macro(text))
}

/// Adds an outline of lines. One without an area adds nothing.
fn outline_primitive(
    text: &mut String,
    exposure: u8,
    corners: &[Point],
    origin: Point,
    format: Format,
) -> Option<()> {
    if corners.len() > MAX_MACRO_CORNERS {
        return None;
    }
    if signed_area(corners) == 0.0 {
        return Some(());
    }
    let _ = write!(text, "4,{exposure},{}", corners.len());
    for &corner in corners.iter().chain(corners.first()) {
        let at = corner - origin;
        let _ = write!(text, ",\n{},{}", format.size(at.x), format.size(at.y));
    }
    text.push_str(",0*\n");
    Some(())
}

/// An outline as corners and the discs that round them: a disc stands for an arc where all of
/// it lies inside the outline. Other arcs are chains of corners.
fn body(outline: &Contour) -> (Vec<Point>, Vec<(Point, Coord)>) {
    let flat = outline.flatten(TOLERANCE);
    let ring = edges(outline);
    if ring.len() > MAX_CURVED_EDGES {
        return (flat, Vec::new());
    }
    let left = signed_area(&flat) > 0.0;
    let inside = |center: Point, radius: f64| {
        let walls = flat.iter().zip(flat.iter().cycle().skip(1));
        point_in_polygon(center, &flat)
            && walls
                .map(|(&a, &b)| distance(center, a, b))
                .all(|d| d > radius - TOLERANCE - 2.0)
    };
    let mut corners = Vec::new();
    let mut discs = Vec::new();
    for edge in ring {
        corners.push(edge.from);
        let PathSegment::Arc { center, sweep, .. } = edge.to else {
            continue;
        };
        let radius = edge.from.distance(center);
        if (sweep > 0.0) == left && sweep.abs() < 180.1 && inside(center, radius) {
            let disc = (center, radius.round() as Coord);
            if !discs.contains(&disc) {
                discs.push(disc);
            }
        } else {
            let arc = Contour {
                start: edge.from,
                segments: vec![edge.to],
            };
            corners.extend(arc.flatten(TOLERANCE).into_iter().skip(1));
        }
    }
    corners.dedup();
    (corners, discs)
}

/// How far a point is from the line between two others.
fn distance(p: Point, a: Point, b: Point) -> f64 {
    let (dx, dy) = ((b.x - a.x) as f64, (b.y - a.y) as f64);
    let (px, py) = ((p.x - a.x) as f64, (p.y - a.y) as f64);
    let length = dx * dx + dy * dy;
    let along = if length > 0.0 {
        ((px * dx + py * dy) / length).clamp(0.0, 1.0)
    } else {
        0.0
    };
    (px - along * dx).hypot(py - along * dy)
}
