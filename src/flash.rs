//! Which objects of a Gerber image one flash made, and the simple shape of its aperture. A land of the board is
//! mostly one flash, but the image has no more than the areas it covers.

use std::rc::Rc;

use ecad_model::board::PadShape;
use ecad_model::geometry::{Contour, Coord, PathSegment, Point, Shape, Size, normalize_degrees};

use crate::aperture::{Aperture, Exposed, Piece};

/// A dark flash (`D03`) of an aperture that can be a land.
#[derive(Debug, Clone)]
pub(crate) struct Flashed {
    /// The first of its objects, by index in the image, and how many follow each other.
    pub(crate) first: usize,
    pub(crate) count: usize,
    pub(crate) at: Point,
    /// Degrees counter-clockwise.
    pub(crate) rotation: f64,
    /// The factor of `%LS`, without a sign.
    pub(crate) scale: f64,
    pub(crate) look: Rc<Look>,
}

impl Flashed {
    /// The shape and the size as they were flashed, before the rotation.
    pub(crate) fn form(&self) -> (Option<PadShape>, Size) {
        let scaled = |v: Coord| (v as f64 * self.scale).round() as Coord;
        let size = Size::new(scaled(self.look.size.width), scaled(self.look.size.height));
        let shape = self.look.shape.clone().map(|shape| match shape {
            PadShape::RoundRect { corner_radius } => PadShape::RoundRect {
                corner_radius: scaled(corner_radius),
            },
            other => other,
        });
        (shape, size)
    }
}

/// The simple shape of an aperture around its origin.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Look {
    /// `None` for a shape that has no name.
    pub(crate) shape: Option<PadShape>,
    pub(crate) size: Size,
    /// How far the aperture itself is turned, degrees counter-clockwise.
    pub(crate) angle: f64,
}

/// Largest distance between the origin of an aperture and the middle of a shape with a name: 1 um.
const OFF_CENTRE: f64 = 1_000.0;
/// Largest share by which the area of a macro may differ from that of the shape it is taken for.
const SAME_AREA: f64 = 0.005;

impl Look {
    /// The look of `aperture`, whose flash covers `shapes`.
    pub(crate) fn of(aperture: &Aperture, shapes: &[Shape]) -> Self {
        let plain = |shape, w, h| Self {
            shape: Some(shape),
            size: Size::new(w, h),
            angle: 0.0,
        };
        let found = match aperture {
            Aperture::Circle { diameter, .. } => {
                Some(plain(PadShape::Circle, *diameter, *diameter))
            }
            Aperture::Rect { w, h, .. } => Some(plain(PadShape::Rect, *w, *h)),
            Aperture::Obround { w, h, .. } => Some(plain(PadShape::Oval, *w, *h)),
            Aperture::Macro(pieces) => named(pieces, shapes),
            Aperture::Polygon { .. } | Aperture::Block(_) => None,
        };
        found.unwrap_or_else(|| {
            let mut bounds = ecad_model::geometry::BBox::EMPTY;
            for shape in shapes {
                bounds.union(&shape.bbox());
            }
            let size = if bounds.is_empty() {
                Size::new(0, 0)
            } else {
                Size::new(bounds.width(), bounds.height())
            };
            Self {
                shape: None,
                size,
                angle: 0.0,
            }
        })
    }
}

/// The area that merged shapes cover, square nanometres.
fn area(shapes: &[Shape]) -> f64 {
    let of = |c: &Contour| ecad_model::geometry::signed_area(&c.flatten(500.0)).abs();
    let shapes = shapes.iter().map(|shape| match shape {
        Shape::Circle { radius, .. } => std::f64::consts::PI * (*radius as f64).powi(2),
        Shape::Polygon(p) => of(&p.outline) - p.holes.iter().map(of).sum::<f64>(),
        _ => 0.0,
    });
    shapes.sum()
}

/// The rectangle, oval, circle or rounded rectangle a macro makes. Programs write these as a box
/// with a disc at each corner or end.
fn named(pieces: &[Exposed], shapes: &[Shape]) -> Option<Look> {
    let mut discs: Vec<(Point, Coord)> = Vec::new();
    for (piece, dark) in pieces {
        if !dark {
            return None;
        }
        match piece {
            Piece::Circle { center, radius } if *radius > 0 => {
                if !discs.contains(&(*center, *radius)) {
                    // No supported shape needs more than four distinct discs.
                    if discs.len() == 4 {
                        return None;
                    }
                    discs.push((*center, *radius));
                }
            }
            Piece::Outline { holes, .. } if !holes.is_empty() => return None,
            _ => {}
        }
    }
    let radius = discs.first().map_or(0, |d| d.1);
    if discs.iter().any(|d| (d.1 - radius).abs() > 1_000) {
        return None;
    }
    let (a, b, c, d) = match discs[..] {
        [] => {
            let mut boxes = pieces.iter().filter_map(|(piece, _)| match piece {
                Piece::Outline { outline, .. } => corners(outline),
                Piece::Circle { .. } => None,
            });
            let [a, b, c, d] = boxes.next()?;
            if boxes.next().is_some() {
                return None;
            }
            (a, b, c, d)
        }
        [(a, _)] => (a, a, a, a),
        [(a, _), (b, _)] => (a, b, b, a),
        // The discs may be listed in any order: the farthest from the first lies across.
        [(a, _), (b, _), (c, _), (d, _)] => {
            let far = |p: Point| a.distance(p);
            if far(c) >= far(b) && far(c) >= far(d) {
                (a, b, c, d)
            } else if far(b) >= far(d) {
                (a, c, b, d)
            } else {
                (a, b, d, c)
            }
        }
        _ => return None,
    };
    rounded(a, b, c, d, radius)
        .filter(|(_, expected)| (expected - area(shapes)).abs() <= expected * SAME_AREA)
        .map(|(look, _)| look)
}

/// The corners of an outline of four straight sides.
fn corners(outline: &Contour) -> Option<[Point; 4]> {
    let mut points = [outline.start; 4];
    let mut count = 1;
    for segment in &outline.segments {
        let PathSegment::Line { to } = segment else {
            return None;
        };
        if points[count - 1] != *to && *to != outline.start {
            *points.get_mut(count)? = *to;
            count += 1;
        }
    }
    (count == points.len()).then_some(points)
}

/// The shape that a disc of `radius` covers inside and along the rectangle of these corners, and its area. `None` when
/// they are no rectangle around the origin.
fn rounded(a: Point, b: Point, c: Point, d: Point, radius: Coord) -> Option<(Look, f64)> {
    let middle = |p: Point, q: Point| {
        ((p.x + q.x) as f64 / 2.0).hypot((p.y + q.y) as f64 / 2.0) <= OFF_CENTRE
    };
    let (w, h) = (a.distance(b), b.distance(c));
    // The diagonals of a rectangle halve each other and are equally long.
    let square = (a.distance(c) - b.distance(d)).abs() <= OFF_CENTRE;
    if !middle(a, c) || !middle(b, d) || !square {
        return None;
    }
    let side = if w >= h { b - a } else { c - b };
    let along = (side.y as f64)
        .atan2(side.x as f64)
        .to_degrees()
        .rem_euclid(180.0);
    // The width is the side nearer to the X axis.
    let is_flat = !(45.0..135.0).contains(&along);
    let (long, short) = (w.max(h), w.min(h));
    let (width, height) = if is_flat {
        (long, short)
    } else {
        (short, long)
    };
    let angle = if is_flat { along } else { along - 90.0 };
    let angle = if angle > 90.0 { angle - 180.0 } else { angle };
    let r = radius as f64;
    let size = Size::new(
        (width + 2.0 * r).round() as Coord,
        (height + 2.0 * r).round() as Coord,
    );
    let shape = if radius == 0 {
        PadShape::Rect
    } else if long <= 1.0 {
        PadShape::Circle
    } else if short <= 1.0 {
        PadShape::Oval
    } else {
        PadShape::RoundRect {
            corner_radius: radius,
        }
    };
    let area = long * short + 2.0 * r * (long + short) + std::f64::consts::PI * r * r;
    let look = Look {
        angle: if shape == PadShape::Circle || angle.abs() < 1e-3 {
            0.0
        } else {
            normalize_degrees(angle)
        },
        shape: Some(shape),
        size,
    };
    (area > 0.0).then_some((look, area))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn look(define: &str) -> Look {
        let text = format!("%FSLAX46Y46*%%MOMM*%{define}D10*X1000000Y2000000D03*M02*");
        let (image, flashes) = crate::gerber::read_flashes(text.as_bytes());
        assert!(!image.items.is_empty(), "{:?}", image.warnings);
        assert_eq!(flashes.len(), 1);
        assert_eq!(flashes[0].at, Point::new(1_000_000, 2_000_000));
        (*flashes[0].look).clone()
    }

    /// GT-LAYER-9.3: the macros of the usual programs give the shape they stand for.
    #[test]
    fn macros_of_simple_shapes_are_named() {
        let r = look(&crate::gerber_macro::round_rect(0.45, 0.2625));
        let round = PadShape::RoundRect {
            corner_radius: 250_000,
        };
        assert_eq!((r.shape, r.angle), (Some(round), 0.0));
        assert_eq!(r.size, Size::new(1_400_000, 1_025_000));

        let r = look("%AMRot*21,1,$1,$2,0,0,$3*%%ADD10Rot,2X1X30*%");
        assert_eq!(r.shape, Some(PadShape::Rect));
        assert!((r.size.width - 2_000_000).abs() <= 2 && (r.size.height - 1_000_000).abs() <= 2);
        assert!((r.angle - 30.0).abs() < 1e-3, "{}", r.angle);

        let r = look("%AMOv*20,1,1,-0.5,0,0.5,0,0*1,1,1,-0.5,0*1,1,1,0.5,0*%%ADD10Ov*%");
        assert_eq!((r.shape, r.angle), (Some(PadShape::Oval), 0.0));
        assert_eq!(r.size, Size::new(2_000_000, 1_000_000));
    }

    /// GT-LAYER-9.3: a shape without a name has its box.
    #[test]
    fn other_macros_have_only_a_size() {
        // A triangle, a box beside the origin, and four discs that nothing joins.
        for (define, size) in [
            (
                "%AMA*4,1,3,0,0,2,0,0,1,0,0,0*%%ADD10A*%",
                (2_000_000, 1_000_000),
            ),
            ("%AMA*21,1,1,1,3,0,0*%%ADD10A*%", (1_000_000, 1_000_000)),
            (
                "%AMA*1,1,1,-1,-1*1,1,1,1,-1*1,1,1,1,1*1,1,1,-1,1*%%ADD10A*%",
                (3_000_000, 3_000_000),
            ),
        ] {
            let r = look(define);
            assert_eq!(r.shape, None, "{define}");
            // Curves that were merged are chords, a little inside the disc.
            let near = |a: Coord, b: Coord| (a - b).abs() <= 3_000;
            assert!(
                near(r.size.width, size.0) && near(r.size.height, size.1),
                "{define}"
            );
        }
    }
}
