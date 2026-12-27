//! Closed outlines as lists of edges, and holes joined to their outline by cut-ins.

use std::borrow::Cow;

use ecad_model::geometry::{
    Contour, Coord, PathSegment, Point, Polygon, normalize_degrees, signed_area,
};

use super::TOLERANCE;
use crate::aperture::{Budget, Piece, resolve_exposure};

/// A line or an arc and where it starts.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct Edge {
    pub(super) from: Point,
    pub(super) to: PathSegment,
}

impl Edge {
    fn line(from: Point, to: Point) -> Self {
        let to = PathSegment::Line { to };
        Self { from, to }
    }

    fn is_dot(&self) -> bool {
        self.to.end() == self.from
            && match self.to {
                PathSegment::Line { .. } => true,
                PathSegment::Arc { sweep, .. } => sweep.abs() < 180.0,
            }
    }

    /// The edge in the other direction.
    fn reversed(self) -> Self {
        let from = self.to.end();
        let to = match self.to {
            PathSegment::Line { .. } => PathSegment::Line { to: self.from },
            PathSegment::Arc { center, sweep, .. } => PathSegment::Arc {
                center,
                to: self.from,
                sweep: -sweep,
            },
        };
        Self { from, to }
    }

    /// Both parts of the edge on either side of `at`, a point on it. An arc has gone `turn`
    /// degrees there, counted in its own direction.
    fn split(self, at: Point, turn: f64) -> [Self; 2] {
        match self.to {
            PathSegment::Line { to } => [Self::line(self.from, at), Self::line(at, to)],
            PathSegment::Arc { center, to, sweep } => {
                let first = turn.copysign(sweep);
                [(self.from, at, first), (at, to, sweep - first)].map(|(from, to, sweep)| Self {
                    from,
                    to: PathSegment::Arc { center, to, sweep },
                })
            }
        }
    }

    /// How far an arc with this centre and sweep has turned where it reaches `degrees`, or
    /// `None` when it does not get there.
    fn turn_at(&self, center: Point, sweep: f64, degrees: f64) -> Option<f64> {
        // Ends on whole nanometres are not quite at the angles that the sweep says.
        let slack = (1.0 / self.from.distance(center)).to_degrees() + 1e-6;
        let start = self.from.angle_from(center);
        let turn = if sweep > 0.0 {
            normalize_degrees(degrees - start)
        } else {
            normalize_degrees(start - degrees)
        };
        if turn > 360.0 - slack && sweep.abs() < 360.0 - slack {
            return Some(0.0);
        }
        (turn <= sweep.abs() + slack).then_some(turn.min(sweep.abs()))
    }
}

/// The centre of an arc is no further out: from there on it is a line within a nanometre.
const FARTHEST_CENTER: u64 = 100_000_000_000_000_000;

/// The edges of a contour, closed and without lines of no length. An arc whose sweep is no
/// number is a line.
pub(super) fn edges(contour: &Contour) -> Vec<Edge> {
    let mut from = contour.start;
    let mut out = Vec::with_capacity(contour.segments.len() + 1);
    for &segment in &contour.segments {
        let end = segment.end();
        out.push(match segment {
            PathSegment::Arc { center, to, sweep }
                if sweep.is_finite()
                    && center.x.unsigned_abs() < FARTHEST_CENTER
                    && center.y.unsigned_abs() < FARTHEST_CENTER =>
            {
                Edge {
                    from,
                    to: PathSegment::Arc {
                        center,
                        to,
                        sweep: sweep.clamp(-360.0, 360.0),
                    },
                }
            }
            _ => Edge::line(from, end),
        });
        from = end;
    }
    out.push(Edge::line(from, contour.start));
    out.retain(|e| !e.is_dot());
    out
}

fn contour(edges: &[Edge]) -> Contour {
    Contour {
        start: edges.first().map_or(Point::ZERO, |e| e.from),
        segments: edges.iter().map(|e| e.to).collect(),
    }
}

/// The edges of a contour with arcs that go on around the same centre joined, also across its
/// start.
pub(super) fn joined(outline: &Contour) -> Contour {
    let arc = |e: &Edge| match e.to {
        PathSegment::Arc { center, sweep, .. } => Some((center, sweep)),
        PathSegment::Line { .. } => None,
    };
    let goes_on = |a: &Edge, b: &Edge| {
        let (Some((c, s)), Some((d, t))) = (arc(a), arc(b)) else {
            return None;
        };
        (c == d && (s > 0.0) == (t > 0.0) && (s + t).abs() < 360.1).then_some(s + t)
    };
    let mut ring = edges(outline);
    // Start where one curve ends, so that none runs across the start.
    if let Some(k) = (1..ring.len()).find(|&k| goes_on(&ring[k - 1], &ring[k]).is_none()) {
        ring.rotate_left(k);
    }
    let mut out: Vec<Edge> = Vec::with_capacity(ring.len());
    for edge in ring {
        if let Some(last) = out.last_mut()
            && let Some(sweep) = goes_on(last, &edge)
            && let PathSegment::Arc { center, to, .. } = edge.to
        {
            last.to = PathSegment::Arc { center, to, sweep };
        } else {
            out.push(edge);
        }
    }
    contour(&out)
}

/// The edges of a hole in the direction against its outline, from its rightmost point on.
fn hole_edges(hole: &Contour, counter_clockwise: bool) -> Vec<Edge> {
    let mut ring: Vec<Edge> = Vec::new();
    for edge in edges(hole) {
        // A curve can reach furthest right between its ends.
        if let PathSegment::Arc { center, sweep, .. } = edge.to
            && let Some(turn) = edge.turn_at(center, sweep, 0.0)
        {
            let radius = edge.from.distance(center).round() as Coord;
            let at = center + Point::new(radius, 0);
            if at != edge.from && at != edge.to.end() {
                ring.extend(edge.split(at, turn));
                continue;
            }
        }
        ring.push(edge);
    }
    if (hole.signed_area() > 0.0) == counter_clockwise {
        ring.reverse();
        ring = ring.into_iter().map(Edge::reversed).collect();
    }
    let first = (0..ring.len()).max_by_key(|&k| ring[k].from.x).unwrap_or(0);
    ring.rotate_left(first);
    ring
}

/// The areas that are left of a polygon where its holes overlap each other or cross its outline:
/// their edges are lines. A polygon whose holes lie inside and apart stays as it is. `None` when
/// finding that out takes too much work.
pub(super) fn with_holes_apart(polygon: &Polygon) -> Option<Cow<'_, [Polygon]>> {
    let whole = Cow::Borrowed(std::slice::from_ref(polygon));
    if polygon.holes.is_empty() {
        return Some(whole);
    }
    let piece = |outline: &Contour| Piece::Outline {
        outline: outline.clone(),
        holes: Vec::new(),
    };
    let pieces = std::iter::once((piece(&polygon.outline), true))
        .chain(polygon.holes.iter().map(|hole| (piece(hole), false)))
        .collect();
    let left = resolve_exposure(pieces, &mut Budget::new(Budget::MAX_VERTICES))?;
    let left: Vec<Polygon> = left
        .into_iter()
        .filter_map(|(piece, _)| match piece {
            Piece::Outline { outline, holes } => Some(Polygon { outline, holes }),
            Piece::Circle { .. } => None,
        })
        .collect();
    let area = |c: &Contour| signed_area(&c.flatten(TOLERANCE)).abs();
    let all = area(&polygon.outline);
    let apart = all - polygon.holes.iter().map(area).sum::<f64>();
    let found: f64 = left
        .iter()
        .map(|p| area(&p.outline) - p.holes.iter().map(area).sum::<f64>())
        .sum();
    // Whole nanometres give the same area again, but for the rounding of the sums.
    let same = (found - apart).abs() < 1e6 + all * 1e-11;
    Some(if same { whole } else { Cow::Owned(left) })
}

/// The outline of a polygon with its holes, joined by cut-ins: horizontal lines there and back
/// from the rightmost point of a hole to the next edge on the right. Curves stay curves. Holes
/// lie inside the outline and apart; one with nothing on its right is dropped.
pub(super) fn with_cut_ins(polygon: &Polygon) -> Contour {
    if polygon.holes.is_empty() {
        return contour(&edges(&polygon.outline));
    }
    let counter_clockwise = polygon.outline.signed_area() > 0.0;
    let mut holes: Vec<Vec<Edge>> = polygon
        .holes
        .iter()
        .map(|h| hole_edges(h, counter_clockwise))
        .filter(|ring| !ring.is_empty())
        .collect();
    // Whatever lies on the right of a hole is part of the outline before it.
    holes.sort_by_key(|ring| std::cmp::Reverse(ring[0].from.x));
    let count = holes.iter().map(Vec::len).sum::<usize>();
    let mut ring = Ring::new(edges(&polygon.outline), count);
    for hole in holes {
        ring.cut_in(&hole);
    }
    ring.contour()
}

/// A closed outline that grows by detours, with its edges by height.
struct Ring {
    edges: Vec<Edge>,
    /// The edge after each edge.
    next: Vec<usize>,
    /// The edges that reach into each of the horizontal strips the outline is cut into.
    strips: Vec<Vec<usize>>,
    bottom: Coord,
    strip_height: Coord,
}

impl Ring {
    /// Most strips: a tall edge is in all of them.
    const MAX_STRIPS: usize = 256;

    fn new(outline: Vec<Edge>, more: usize) -> Self {
        let bounds = contour(&outline).bbox();
        let strips = (outline.len() + more).isqrt().clamp(1, Self::MAX_STRIPS);
        let mut ring = Self {
            edges: Vec::with_capacity(outline.len() + 4 * more),
            next: Vec::new(),
            strips: vec![Vec::new(); strips],
            bottom: bounds.min.y,
            strip_height: bounds.height() / strips as Coord + 1,
        };
        let count = outline.len();
        for (k, edge) in outline.into_iter().enumerate() {
            ring.push(edge, (k + 1) % count);
        }
        ring
    }

    fn strip(&self, y: Coord) -> usize {
        let strip = y.saturating_sub(self.bottom) / self.strip_height;
        usize::try_from(strip).map_or(0, |s| s.min(self.strips.len() - 1))
    }

    fn push(&mut self, edge: Edge, next: usize) {
        let (a, b) = (edge.from.y, edge.to.end().y);
        let (low, high) = match edge.to {
            PathSegment::Line { .. } => (a.min(b), a.max(b)),
            PathSegment::Arc { center, .. } => {
                let radius = edge.from.distance(center).ceil() as Coord;
                (
                    center.y.saturating_sub(radius).min(b),
                    center.y.saturating_add(radius).max(b),
                )
            }
        };
        for strip in self.strip(low)..=self.strip(high) {
            self.strips[strip].push(self.edges.len());
        }
        self.edges.push(edge);
        self.next.push(next);
    }

    /// Puts a hole into the outline behind the nearest edge on the right of its first point.
    fn cut_in(&mut self, hole: &[Edge]) {
        let Some(from) = hole.first().map(|e| e.from) else {
            return;
        };
        let candidates = &self.strips[self.strip(from.y)];
        let nearest = candidates
            .iter()
            .filter_map(|&k| crossing(&self.edges[k], from).map(|(x, turn)| (x, turn, k)))
            .min_by(|a, b| a.0.total_cmp(&b.0));
        let Some((x, turn, k)) = nearest else {
            return;
        };
        let at = Point::new(x.round() as Coord, from.y);
        let [before, after] = self.edges[k].split(at, turn);
        let behind = self.next[k];
        self.edges[k] = before;
        self.next[k] = self.edges.len();
        let detour = std::iter::once(Edge::line(at, from))
            .chain(hole.iter().copied())
            .chain([Edge::line(from, at)]);
        for edge in detour {
            self.push(edge, self.edges.len() + 1);
        }
        self.push(after, behind);
    }

    fn contour(&self) -> Contour {
        let mut out = Vec::with_capacity(self.edges.len());
        let mut k = 0;
        for _ in 0..self.edges.len() {
            out.push(self.edges[k]);
            k = self.next[k];
        }
        out.retain(|e| !e.is_dot());
        contour(&out)
    }
}

/// Where an edge first meets the horizontal line to the right of `from`: the X there, and how
/// far an arc has turned.
fn crossing(edge: &Edge, from: Point) -> Option<(f64, f64)> {
    let (a, y, x0) = (edge.from, from.y, from.x as f64);
    match edge.to {
        PathSegment::Line { to } if a.y == to.y => {
            let (low, high) = (a.x.min(to.x) as f64, a.x.max(to.x) as f64);
            (y == a.y && high >= x0).then_some((low.max(x0), 0.0))
        }
        PathSegment::Line { to } => {
            if !(a.y.min(to.y)..=a.y.max(to.y)).contains(&y) {
                return None;
            }
            let part = (y - a.y) as f64 / (to.y - a.y) as f64;
            let x = a.x as f64 + part * (to.x - a.x) as f64;
            (x >= x0).then_some((x, 0.0))
        }
        PathSegment::Arc { center, sweep, .. } => {
            let up = (y - center.y) as f64;
            let across = (a.distance(center).powi(2) - up * up).sqrt();
            [-across, across]
                .into_iter()
                .filter(|dx| center.x as f64 + dx >= x0)
                .find_map(|dx| {
                    let turn = edge.turn_at(center, sweep, up.atan2(dx).to_degrees())?;
                    Some((center.x as f64 + dx, turn))
                })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn square(min: Coord, max: Coord) -> Contour {
        Contour::rect(Point::new(min, min), Point::new(max, max))
    }

    fn area(c: &Contour) -> f64 {
        ecad_model::geometry::signed_area(&c.flatten(10.0)).abs()
    }

    /// GT-WRITE-4.2: one outline has the area of the polygon, whatever way the rings turn.
    #[test]
    fn holes_become_part_of_the_outline() {
        let circle = |x, y| Contour::circle(Point::new(x, y), 1_000_000);
        let mut holes = vec![square(1_000_000, 2_000_000), circle(5_000_000, 5_000_000)];
        // Behind the first one, and at the same height as another.
        holes.push(circle(8_000_000, 5_000_000));
        holes.push(Contour::circle(Point::new(3_000_000, 8_000_000), 500_000));
        let outlines = [
            square(0, 10_000_000),
            Contour::circle(Point::new(5_000_000, 5_000_000), 8_000_000),
        ];
        for outline in outlines {
            let expected = area(&outline) - holes.iter().map(area).sum::<f64>();
            for turned in [false, true] {
                let mut polygon = Polygon {
                    outline: outline.clone(),
                    holes: holes.clone(),
                };
                if turned {
                    let ring: Vec<Edge> = edges(&outline)
                        .into_iter()
                        .rev()
                        .map(Edge::reversed)
                        .collect();
                    polygon.outline = contour(&ring);
                }
                let cut = with_cut_ins(&polygon);
                assert!((area(&cut) - expected).abs() < 1e9, "{cut:?}");
                let arcs = |c: &Contour| {
                    let arc = |s: &&PathSegment| matches!(s, PathSegment::Arc { .. });
                    c.segments.iter().filter(arc).count()
                };
                assert!(arcs(&cut) >= 6, "curves stay curves");
            }
        }
    }

    /// The arcs of a rounded rectangle meet without lines between them when it is an oval.
    #[test]
    fn quarter_turns_around_one_centre_are_one_arc() {
        let oval = |w: Coord, h: Coord| {
            let r = w.min(h) / 2;
            joined(&Contour::rounded_rect(Point::ZERO, Point::new(w, h), r))
        };
        for (w, h, segments) in [(400, 200, 4), (200, 400, 4), (300, 300, 1)] {
            assert_eq!(oval(w, h).segments.len(), segments, "{w} by {h}");
        }
    }
}
