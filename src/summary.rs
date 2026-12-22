//! Test support: describes what the reader decided about an image or a design in a text of its
//! own, so that the guard tests do not depend on another crate's `Debug` output or on the
//! vertex order of a merged outline.

use std::fmt::Write as _;

use ecad_model::Design;
use ecad_model::geometry::{Contour, PathSegment, Point, Shape};

use crate::gerber::Image;

/// FNV-1a of a summary.
pub(crate) fn hash(text: &str) -> u64 {
    text.bytes().fold(0xcbf2_9ce4_8422_2325, |h, b| {
        (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3)
    })
}

/// The box of a contour's vertices, their number, and the enclosed area in square micrometres.
fn contour(c: &Contour) -> String {
    let (mut min, mut max) = (c.start, c.start);
    // Twice the area, with vertices relative to the start to keep the products small.
    let mut doubled = 0.0;
    let mut from = c.start;
    for s in &c.segments {
        let to = s.end();
        min = Point::new(min.x.min(to.x), min.y.min(to.y));
        max = Point::new(max.x.max(to.x), max.y.max(to.y));
        let (a, b) = (from - c.start, to - c.start);
        doubled += a.x as f64 * b.y as f64 - a.y as f64 * b.x as f64;
        if let PathSegment::Arc { center, sweep, .. } = s {
            let (r, sweep) = (from.distance(*center), sweep.to_radians());
            doubled += r * r * (sweep - sweep.sin());
        }
        from = to;
    }
    format!(
        "{} vertices {},{}..{},{} {:.0} um2",
        c.segments.len(),
        min.x,
        min.y,
        max.x,
        max.y,
        doubled.abs() / 2e6
    )
}

fn shape(s: &Shape) -> String {
    match s {
        Shape::Line { start, end } => {
            format!("line {},{} {},{}", start.x, start.y, end.x, end.y)
        }
        Shape::Arc {
            center,
            radius,
            start_angle,
            sweep,
        } => format!(
            "arc {},{} r{radius} {start_angle:.3} {sweep:.3}",
            center.x, center.y
        ),
        Shape::Circle { center, radius } => format!("circle {},{} r{radius}", center.x, center.y),
        Shape::Polygon(p) => {
            let mut holes: Vec<String> = p.holes.iter().map(contour).collect();
            holes.sort();
            format!("polygon {} holes {holes:?}", contour(&p.outline))
        }
        other => {
            let b = other.bbox();
            format!("other {},{}..{},{}", b.min.x, b.min.y, b.max.x, b.max.y)
        }
    }
}

/// One line per plotted object, then the attributes and the warnings.
pub(crate) fn image(img: &Image) -> String {
    let mut out = String::new();
    for i in &img.items {
        writeln!(
            out,
            "{} width {} filled {} region {} clear {} net {:?} path {:?}",
            shape(&i.shape),
            i.width,
            i.filled,
            i.region,
            i.clear,
            i.net,
            i.path.as_ref().map(shape)
        )
        .unwrap();
    }
    for (name, values) in &img.file_attributes {
        writeln!(out, "{name} {values:?}").unwrap();
    }
    writeln!(out, "negative {}", img.image_negative).unwrap();
    for w in &img.warnings {
        writeln!(out, "{} {}", w.code, w.text()).unwrap();
    }
    out
}

/// One line per layer, graphic, hole, outline, net and diagnostic of a design read from
/// fabrication files.
pub(crate) fn design(d: &Design) -> String {
    let mut out = String::new();
    if let Some(b) = &d.board {
        writeln!(
            out,
            "{} copper, planes {:?}",
            b.copper_layer_count, b.negative_planes
        )
        .unwrap();
        for l in &b.layers {
            writeln!(out, "layer {:?} {}", l.layer, l.name).unwrap();
        }
        for g in &b.graphics {
            let net = g.net.and_then(|n| b.nets.get(n)).map(|n| &n.name);
            writeln!(
                out,
                "{:?} {} width {} filled {} clear {} net {net:?}",
                g.layer,
                shape(&g.shape),
                g.stroke.width,
                g.filled,
                g.clear
            )
            .unwrap();
        }
        for h in &b.holes {
            writeln!(
                out,
                "hole {},{} d{} slot {:?} {:.3} plated {} span {:?}",
                h.position.x,
                h.position.y,
                h.drill.diameter,
                h.drill.slot_length,
                h.drill.slot_rotation,
                h.drill.plated,
                h.span.map(|s| (s.from, s.to))
            )
            .unwrap();
        }
        for c in &b.outlines {
            writeln!(out, "outline {}", contour(c)).unwrap();
        }
        for c in &b.cutouts {
            writeln!(out, "cutout {}", contour(c)).unwrap();
        }
    }
    for x in &d.diagnostics {
        writeln!(out, "{} {}", x.code, x.message).unwrap();
    }
    out
}
