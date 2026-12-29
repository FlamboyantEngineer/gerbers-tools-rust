//! The board as a program for layout would have it: pins, vias and tracks are objects of their own.

use ecad_model::board::{
    Component, Drill, Graphic, Hole, Net, Pad, PadCopper, PadKind, PadShape, Track, Via,
    ViaProtection, Zone,
};
use ecad_model::fabrication::{
    DiameterBasis, Evidence, HoleFunction, HoleRecord, LandFunction, LandRecord,
};
use ecad_model::geometry::{Contour, Polygon, Shape, Size, Stroke};
use ecad_model::layer::{Layer, LayerInfo, LayerSpan, Side, StackEntry, StackMaterial};
use ecad_model::{Board, Design, Owner, Point};

use super::{Art, At, Bore, Form, Kind, MASK, Plain, Slab, Use, at, mm};

/// The layer of a kind on a side.
type OfSide = fn(Side) -> Layer;

/// Copper layer `n` of `count`, counted from 0.
pub fn layer_of(n: usize, count: usize) -> Layer {
    match n {
        0 => Layer::TOP_COPPER,
        n if n + 1 == count => Layer::BOTTOM_COPPER,
        n => Layer::Copper(u8::try_from(n).unwrap()),
    }
}

fn rectangle(low: At, high: At) -> Contour {
    let corners = [low, (high.0, low.1), high, (low.0, high.1)];
    Contour::from_points(&corners.map(at))
}

fn graphic(layer: Layer, art: &Art, net: Option<usize>) -> Graphic {
    let (shape, width) = match art.form {
        Form::Rect((x, y), w, h) => {
            let (w, h) = (w / 2.0, h / 2.0);
            let outline = rectangle((x - w, y - h), (x + w, y + h));
            (Shape::Polygon(Polygon::simple(outline)), None)
        }
        Form::Area(low, high) => (Shape::Polygon(Polygon::simple(rectangle(low, high))), None),
        Form::Disc(center, diameter) => {
            let radius = mm(diameter / 2.0);
            let center = at(center);
            (Shape::Circle { center, radius }, None)
        }
        Form::Line(width, start, end) => {
            let (start, end) = (at(start), at(end));
            (Shape::Line { start, end }, Some(width))
        }
    };
    Graphic {
        layer,
        shape,
        stroke: Stroke {
            width: width.map_or(-1, mm),
            ..Stroke::default()
        },
        filled: width.is_none(),
        component: None,
        net,
        clear: art.clear,
        keepout: None,
        id: None,
    }
}

fn land_shape(form: Form) -> (PadShape, Size) {
    match form {
        Form::Rect(_, w, h) => (PadShape::Rect, Size::new(mm(w), mm(h))),
        Form::Disc(_, d) => (PadShape::Circle, Size::new(mm(d), mm(d))),
        Form::Line(..) | Form::Area(..) => panic!("no land: {form:?}"),
    }
}

fn drill_of(bore: &Bore) -> (Point, Drill) {
    let [a, b] = bore.ends;
    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
    let length = dx.hypot(dy);
    let drill = Drill {
        diameter: mm(bore.diameter),
        slot_length: (length > 0.0).then(|| mm(length + bore.diameter)),
        slot_rotation: dy.atan2(dx).to_degrees(),
        plated: bore.plated.unwrap_or(true),
        ..Drill::default()
    };
    (at(Form::Line(0.0, a, b).place()), drill)
}

/// The native form.
pub fn native(plain: &Plain) -> Design {
    let count = plain.copper.len();
    let layer = |n: usize| layer_of(n, count);
    let mut b = Board {
        outlines: vec![rectangle((0.0, 0.0), plain.size)],
        nets: plain.nets().into_iter().map(Net::new).collect(),
        ..Board::new(u8::try_from(count).unwrap())
    };
    let net = |name: &str| plain.nets().iter().position(|n| *n == name);
    if let Some(thickness) = plain.thickness {
        b.thickness = mm(thickness);
        b.fabrication.thickness = Some(b.thickness);
    } else if !plain.stack.is_empty() {
        // Beside a stack-up the usual one of a new board would count as declared.
        b.thickness = 0;
    }
    let mut number = 0;
    let coating = |side: Side| {
        let rows = [
            (
                &plain.legend,
                Layer::Silkscreen(side),
                StackMaterial::Silkscreen,
                0.0,
            ),
            (
                &plain.mask,
                Layer::SolderMask(side),
                StackMaterial::SolderMask,
                MASK,
            ),
        ];
        let rows = rows
            .into_iter()
            .filter(|(sides, ..)| sides[side as usize].is_some());
        let rows = rows.map(|(_, layer, material, thickness)| StackEntry {
            layer: Some(layer),
            material,
            thickness: mm(thickness),
            ..StackEntry::default()
        });
        rows.collect::<Vec<_>>()
    };
    b.stackup = coating(Side::Top);
    for slab in &plain.stack {
        let (material, thickness) = match slab {
            Slab::Copper(t) => (StackMaterial::Copper, *t),
            Slab::Dielectric(t) => (StackMaterial::Dielectric, *t),
        };
        let is_copper = material == StackMaterial::Copper;
        b.stackup.push(StackEntry {
            layer: is_copper.then(|| layer(number)),
            material,
            thickness: mm(thickness),
            ..StackEntry::default()
        });
        number += usize::from(is_copper);
    }
    b.stackup.extend(coating(Side::Bottom).into_iter().rev());
    if plain.stack.is_empty() {
        b.stackup.clear();
    }
    b.layers = (0..count)
        .map(|n| LayerInfo::new(layer(n), format!("L{}", n + 1)))
        .collect();
    let coatings: [(_, OfSide); 3] = [
        (&plain.mask, Layer::SolderMask),
        (&plain.legend, Layer::Silkscreen),
        (&plain.paste, Layer::SolderPaste),
    ];
    for (sides, layer) in coatings {
        for (art, side) in sides.iter().zip([Side::Top, Side::Bottom]) {
            let Some(art) = art else {
                continue;
            };
            let layer = layer(side);
            b.layers.push(LayerInfo::new(layer, format!("{layer:?}")));
            b.graphics
                .extend(art.iter().map(|a| graphic(layer, a, None)));
        }
    }
    let parts = plain.parts();
    b.components = parts
        .iter()
        .map(|name| Component {
            designator: (*name).to_owned(),
            ..Component::default()
        })
        .collect();
    let land = |owner, function| LandRecord {
        function: Some(function),
        ..LandRecord::new(owner)
    };
    let record = |owner, bore: &Bore, function| HoleRecord {
        function,
        basis: if plain.is_finished {
            DiameterBasis::Finished
        } else {
            DiameterBasis::Unspecified
        },
        plating: match bore.plated {
            Some(_) => Evidence::Stated,
            None => Evidence::Unknown,
        },
        span: match bore.span {
            Some(_) => Evidence::Stated,
            None => Evidence::Unknown,
        },
        ..HoleRecord::new(owner)
    };
    for (part, found) in plain.pins() {
        let owner = Owner::Pad(b.pads.len());
        let is_own =
            |b: &&Bore| matches!(b.kind, Kind::Pin(p, n, _) if (p, n) == (part, found.number));
        let bore = plain.bores.iter().find(is_own);
        let (shape, size) = land_shape(found.art.form);
        let copper = PadCopper {
            shape,
            size,
            offset: Point::ZERO,
        };
        let own = layer(found.layer);
        b.fabrication.lands.push(land(
            owner,
            match bore {
                Some(_) => LandFunction::ThroughHole,
                None => LandFunction::SurfaceMount,
            },
        ));
        if let Some(bore) = bore {
            let function = Some(HoleFunction::Component);
            b.fabrication.holes.push(record(owner, bore, function));
        }
        b.pads.push(Pad {
            component: parts.iter().position(|p| *p == part),
            number: found.number.to_owned(),
            position: at(found.art.form.place()),
            kind: match bore {
                Some(_) => PadKind::ThroughHole,
                None => PadKind::Smd,
            },
            shape: copper.shape,
            size: copper.size,
            copper: match bore {
                Some(_) => Some(LayerSpan::THROUGH),
                None => Some(LayerSpan { from: own, to: own }),
            },
            drill: bore.map(|b| drill_of(b).1),
            net: found.art.net.and_then(net),
            ..Pad::default()
        });
    }
    for bore in &plain.bores {
        let span = bore.span.map(|(from, to)| LayerSpan {
            from: layer(from - 1),
            to: layer(to - 1),
        });
        let protection = ViaProtection {
            filled: bore.filled,
            capped: bore.capped,
            ..ViaProtection::default()
        };
        let (position, drill) = drill_of(bore);
        let mut repeats = bore.records;
        if let Kind::Via(name) = bore.kind {
            repeats -= 1;
            let owner = Owner::Via(b.vias.len());
            let is_land = |a: &&Art| a.role == Use::Via && at(a.form.place()) == position;
            let (from, to) = bore.span.unwrap_or((1, count));
            let sizes: Vec<_> = (from - 1..to)
                .map(|n| {
                    let art = plain.copper[n].iter().find(is_land);
                    (layer(n), art.map_or(0, |a| land_shape(a.form).1.width))
                })
                .collect();
            let widest = sizes.iter().map(|s| s.1).max().unwrap();
            b.vias.push(Via {
                net: net(name),
                span: span.unwrap_or_default(),
                protection,
                layer_diameters: sizes.into_iter().filter(|s| s.1 != widest).collect(),
                ..Via::new(position, widest, drill.diameter)
            });
            b.fabrication.lands.push(land(owner, LandFunction::Via));
            let function = Some(HoleFunction::Via);
            b.fabrication.holes.push(record(owner, bore, function));
        }
        if matches!(bore.kind, Kind::Pin(..)) {
            repeats -= 1;
        }
        for _ in 0..repeats {
            let function = match bore.kind {
                Kind::Via(_) => Some(HoleFunction::Via),
                Kind::Pin(..) => Some(HoleFunction::Component),
                Kind::Mechanical => Some(HoleFunction::Mechanical),
                Kind::Back => Some(HoleFunction::BackDrill),
                Kind::Silent => None,
            };
            let owner = Owner::Hole(b.holes.len());
            b.fabrication.holes.push(record(owner, bore, function));
            b.holes.push(Hole {
                position,
                drill: Drill {
                    slot_rotation: drill.slot_rotation + 180.0,
                    ..drill
                },
                span: span.filter(|s| *s != LayerSpan::THROUGH),
                protection,
                ..Hole::default()
            });
        }
    }
    for (n, art) in plain.copper.iter().enumerate() {
        if let Some(name) = plain.plane(n + 1) {
            b.negative_planes.push(layer(n));
            // All gaps are drawn.
            b.plane_clearance = Some(0);
            b.zones.push(Zone {
                settings: None,
                layer: layer(n),
                net: net(name),
                outline: rectangle((0.0, 0.0), plain.size),
                holes: Vec::new(),
                fill: Vec::new(),
                priority: 0,
                keepout: None,
                component: None,
                name: None,
                id: None,
            });
        }
        for art in art.iter().filter(|a| a.role == Use::Drawn) {
            let own = art.net.and_then(net);
            match art.form {
                Form::Line(width, start, end) if own.is_some() => b.tracks.push(Track {
                    layer: layer(n),
                    width: mm(width),
                    shape: Shape::Line {
                        start: at(start),
                        end: at(end),
                    },
                    net: own,
                    component: None,
                    id: None,
                }),
                _ => b.graphics.push(graphic(layer(n), art, own)),
            }
        }
    }
    Design {
        board: Some(b),
        ..Design::default()
    }
}
