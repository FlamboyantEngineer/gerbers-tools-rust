//! Written Gerber and Excellon files, read back by this crate (specs/WRITE.md).

use std::path::{Path, PathBuf};

use ecad_model::board::{
    Component, Drill, Graphic, Hole, KeepOut, Net, Pad, PadCopper, PadKind, PadShape, Track, Via,
    ViaMask, ViaProtection, Zone,
};
use ecad_model::geometry::{
    Contour, Coord, Dash, LineEnding, PathSegment, Point, Polygon, Shape, Size, Stroke, Text, mm,
    signed_area,
};
use ecad_model::layer::{Layer, LayerSpan, Side};
use ecad_model::outline::{arc_points, flatten_bezier};
use ecad_model::{Board, Design};
use gerber_tools::odb::{self, OdbFile, Options as OdbOptions};
use gerber_tools::write::{
    Format, Options, Unit, WriteError, Written, drill, drill_sets, layer as write_layer,
};
use gerber_tools::{SourceFile, gerber, read_file, read_set};
use i_overlay::core::fill_rule::FillRule;
use i_overlay::core::overlay_rule::OverlayRule;
use i_overlay::float::single::SingleFloatOverlay;

type Ring = Vec<[f64; 2]>;
type Areas = Vec<Vec<Ring>>;

/// How closely the test follows curves, in nanometres.
const FINE: f64 = 500.0;

/// What a layer shows, worked out from the board alone.
#[derive(Default)]
struct Ink {
    areas: Areas,
    /// Dark rings not yet joined to `areas`.
    dark: Vec<Ring>,
}

impl Ink {
    fn ring(points: &[Point], left: bool) -> Ring {
        let mut ring: Ring = points.iter().map(|p| [p.x as f64, p.y as f64]).collect();
        if (signed_area(points) > 0.0) != left {
            ring.reverse();
        }
        ring
    }

    fn join(&mut self) {
        let dark = std::mem::take(&mut self.dark);
        if !dark.is_empty() {
            self.areas = self
                .areas
                .overlay(&dark, OverlayRule::Union, FillRule::NonZero);
        }
    }

    fn add(&mut self, rings: Vec<Ring>, clear: bool) {
        if clear {
            self.join();
            self.areas = self
                .areas
                .overlay(&rings, OverlayRule::Difference, FillRule::NonZero);
        } else {
            self.dark.extend(rings);
        }
    }

    fn polygon(&mut self, polygon: &Polygon, clear: bool) {
        let mut rings = vec![Self::ring(&polygon.outline.flatten(FINE), true)];
        rings.extend(
            polygon
                .holes
                .iter()
                .map(|h| Self::ring(&h.flatten(FINE), false)),
        );
        self.add(rings, clear);
    }

    fn disc(&mut self, center: Point, diameter: Coord, clear: bool) {
        let disc = Contour::circle(center, diameter / 2);
        self.polygon(&Polygon::simple(disc), clear);
    }

    /// A round pen along points.
    fn pen(&mut self, points: &[Point], width: Coord, clear: bool) {
        for pair in points.windows(2) {
            let stadium = Drill {
                diameter: width,
                slot_length: Some(pair[0].distance(pair[1]).round() as Coord + width),
                slot_rotation: pair[1].angle_from(pair[0]),
                ..Drill::default()
            };
            let middle = pair[0].lerp(pair[1], 0.5);
            self.polygon(&Polygon::simple(stadium.contour(middle, 0.0)), clear);
        }
    }

    fn shape(&mut self, shape: &Shape, filled: bool, width: Coord, clear: bool) {
        let around = |c: &Contour| {
            let mut points = c.flatten(FINE);
            points.push(c.start);
            points
        };
        let polygon = match shape {
            Shape::Line { start, end } => return self.pen(&[*start, *end], width, clear),
            Shape::Polyline { points } => return self.pen(points, width, clear),
            Shape::Bezier { points } => {
                return self.pen(&flatten_bezier(points, 200), width, clear);
            }
            Shape::Arc {
                center,
                radius,
                start_angle,
                sweep,
            } => {
                let points = arc_points(*center, *radius, *start_angle, *sweep, FINE);
                return self.pen(&points, width, clear);
            }
            Shape::Circle { center, radius } => Polygon::simple(Contour::circle(*center, *radius)),
            Shape::Rect {
                min,
                max,
                corner_radius,
            } => Polygon::simple(Contour::rounded_rect(*min, *max, *corner_radius)),
            Shape::Ellipse {
                center,
                radius_x,
                radius_y,
                rotation,
            } => {
                let points: Vec<Point> = (0..720)
                    .map(|k| {
                        let (sin, cos) = (f64::from(k) / 2.0).to_radians().sin_cos();
                        let at = Point::from_f64(*radius_x as f64 * cos, *radius_y as f64 * sin);
                        *center + at.rotated(Point::ZERO, *rotation)
                    })
                    .collect();
                Polygon::simple(Contour::from_points(&points))
            }
            Shape::Polygon(polygon) => polygon.clone(),
        };
        if filled {
            self.polygon(&polygon, clear);
        }
        if width > 0 {
            for contour in std::iter::once(&polygon.outline).chain(&polygon.holes) {
                self.pen(&around(contour), width, clear);
            }
        }
    }

    fn of(board: &Board, layer: Layer) -> Areas {
        let mut ink = Self::default();
        for zone in board.zones.iter().filter(|z| z.layer == layer) {
            zone.fill.iter().for_each(|p| ink.polygon(p, false));
        }
        for t in board.tracks.iter().filter(|t| t.layer == layer) {
            ink.shape(&t.shape, false, t.width, false);
        }
        for g in board
            .graphics
            .iter()
            .filter(|g| g.layer == layer && g.keepout.is_none())
        {
            let width = match g.stroke.width {
                0 if !g.filled => Options::default().hairline,
                width => width,
            };
            ink.shape(&g.shape, g.filled, width, g.clear);
        }
        for p in &board.pads {
            let polygons = match layer {
                Layer::Copper(_) => p
                    .copper_on(layer)
                    .map(|c| p.placed_polygons(&c, 0))
                    .unwrap_or_default(),
                Layer::SolderMask(side) if p.mask_open(side) => {
                    p.placed_polygons(&p.mask_geometry(side), p.mask_margin.unwrap_or(0))
                }
                Layer::SolderPaste(side) => p.paste_polygons(side),
                _ => Vec::new(),
            };
            for polygon in &polygons {
                ink.polygon(polygon, false);
            }
        }
        for v in &board.vias {
            let land = match layer {
                Layer::SolderMask(side) => v.mask_opening(side),
                _ => v.land_on(layer),
            };
            if let Some(diameter) = land {
                ink.disc(v.position, diameter, false);
            }
        }
        ink.join();
        ink.areas
    }
}

fn area(areas: &Areas) -> f64 {
    let ring = |r: &Ring| -> f64 {
        let next = r.iter().cycle().skip(1);
        r.iter()
            .zip(next)
            .map(|(a, b)| (a[0] * b[1] - b[0] * a[1]) / 2.0)
            .sum()
    };
    areas.iter().flatten().map(ring).sum::<f64>().abs()
}

fn around(areas: &Areas) -> f64 {
    let ring = |r: &Ring| -> f64 {
        let next = r.iter().cycle().skip(1);
        r.iter()
            .zip(next)
            .map(|(a, b)| (a[0] - b[0]).hypot(a[1] - b[1]))
            .sum()
    };
    areas.iter().flatten().map(ring).sum()
}

/// The two show the same, up to `slack` nanometres along every edge.
#[track_caller]
fn assert_same_ink(expected: &Areas, found: &Areas, slack: f64, what: &str) {
    let apart = area(&expected.overlay(found, OverlayRule::Xor, FillRule::NonZero));
    let allowed = around(expected) * slack;
    assert!(
        apart <= allowed,
        "{what}: {apart} nm² apart, {allowed} allowed, of {}",
        area(expected)
    );
}

/// Reads a file that has to be free of notes.
#[track_caller]
fn read_back(name: &str, written: &Written) -> Board {
    let design = read_file(name, &written.text);
    assert_eq!(design.diagnostics, [], "{name}\n{}", written.text);
    design.board.unwrap()
}

/// Writes a layer, reads it and compares both.
#[track_caller]
fn round_trip(board: &Board, layer: Layer, options: &Options) -> (Written, Board) {
    let written = write_layer(board, layer, options).unwrap();
    assert_eq!(written.diagnostics, []);
    let image = gerber::read(&written.text);
    assert_eq!(image.warnings, [], "{}", written.text);
    let read = read_file("written.gbr", &written.text).board.unwrap();
    let on = read.graphics.first().map_or(layer, |g| g.layer);
    // A micrometre for curves, half a step for the digits.
    assert_same_ink(
        &Ink::of(board, layer),
        &Ink::of(&read, on),
        1_300.0,
        &layer.key(),
    );
    (written, read)
}

fn files_in(folder: &str, extension: &str) -> Vec<PathBuf> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join(folder);
    let mut folders = vec![root];
    let mut files = Vec::new();
    while let Some(folder) = folders.pop() {
        for entry in std::fs::read_dir(folder).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                folders.push(path);
            } else if extension.is_empty() || path.extension().is_some_and(|e| e == extension) {
                files.push(path);
            }
        }
    }
    files.sort();
    files
}

fn demo_job() -> Design {
    let files: Vec<(String, Vec<u8>)> = files_in("tests/odb/demo", "")
        .into_iter()
        .map(|path| {
            let name = path.strip_prefix(env!("CARGO_MANIFEST_DIR")).unwrap();
            let name = name.to_str().unwrap().replace('\\', "/");
            (name, std::fs::read(path).unwrap())
        })
        .collect();
    let files: Vec<OdbFile<'_>> = files
        .iter()
        .map(|(path, data)| OdbFile { path, data })
        .collect();
    odb::read_files("demo", &files, &OdbOptions::default()).unwrap()
}

/// GT-WRITE-1.1, 1.2, 5.1: a whole board as a set of files gives the same layers, holes, outline
/// and nets.
#[test]
fn a_board_survives_as_a_set_of_files() {
    let mut board = demo_job().board.unwrap();
    // Lettering is up to the caller.
    assert_eq!(std::mem::take(&mut board.texts).len(), 1);
    let mut files = Vec::new();
    for info in &board.layers {
        let layer = info.layer;
        if layer == Layer::Drill || layer == Layer::BoardOutline {
            continue;
        }
        if board.negative_planes.contains(&layer) {
            let error = write_layer(&board, layer, &Options::default()).unwrap_err();
            assert_eq!(error, WriteError::NegativePlane(layer));
            continue;
        }
        let (written, _) = round_trip(&board, layer, &Options::default());
        files.push((format!("demo-{}.gbr", layer.key()), written.text));
    }
    let outline = write_layer(&board, Layer::BoardOutline, &Options::default()).unwrap();
    assert_eq!(outline.objects, board.outlines.len() + board.cutouts.len());
    files.push(("demo-outline.gbr".to_owned(), outline.text));
    let sets = drill_sets(&board);
    assert_eq!(sets.len(), 2);
    let mut holes = 0;
    for (k, set) in sets.into_iter().enumerate() {
        let written = drill(&board, set, &Options::default()).unwrap();
        holes += written.objects;
        files.push((format!("demo-{k}.drl"), written.text));
    }
    let files: Vec<SourceFile<'_>> = files
        .iter()
        .map(|(name, text)| SourceFile { name, text })
        .collect();
    let design = read_set(&files);
    assert_eq!(design.diagnostics, []);
    let read = design.board.unwrap();
    assert_eq!(read.copper_layer_count, board.copper_layer_count);
    assert_eq!(read.holes.len(), holes);
    let contours = |board: &Board| {
        let areas = |c: &[Contour]| -> f64 { c.iter().map(|c| c.signed_area().abs()).sum() };
        (areas(&board.outlines), areas(&board.cutouts))
    };
    let (expected, found) = (contours(&board), contours(&read));
    assert!((expected.0 - found.0).abs() < 1e9 && (expected.1 - found.1).abs() < 1e9);
    let mut nets: Vec<&str> = read.nets.iter().map(|n| n.name.as_str()).collect();
    nets.sort_unstable();
    let used = |net: &str| {
        let id = board.net_by_name(net);
        board.pads.iter().any(|p| p.net == id) || board.tracks.iter().any(|t| t.net == id)
    };
    assert!(!nets.is_empty() && nets.iter().all(|n| used(n)), "{nets:?}");
}

/// GT-WRITE-1.3: what was read from Gerber and written again is the same picture, with steps,
/// macros, clear objects and strokes of any aperture, in every format.
#[test]
fn every_gerber_sample_is_the_same_picture_again() {
    let mut files = files_in("tests/fixtures", "gbr");
    files.extend(files_in("tests/ipc356", "gbr"));
    assert!(files.len() > 60);
    let formats = [
        (Unit::Millimetres, 4, 6),
        (Unit::Millimetres, 4, 5),
        (Unit::Inches, 3, 6),
    ];
    for (path, (unit, integers, decimals)) in files.iter().zip(formats.iter().cycle()) {
        let text = std::fs::read_to_string(path).unwrap();
        let mut board = read_file("sample.gtl", &text).board.unwrap();
        let layer = Layer::TOP_COPPER;
        for g in &mut board.graphics {
            g.layer = layer;
        }
        let options = Options {
            format: Format {
                unit: *unit,
                integers: *integers,
                decimals: *decimals,
            },
            ..Options::default()
        };
        let (_, read) = round_trip(&board, layer, &options);
        let nets = |b: &Board| -> Vec<Option<String>> {
            let drawn = b.graphics.iter().filter(|g| g.stroke.width >= 0);
            drawn
                .map(|g| g.net.map(|n| b.nets[n].name.clone()))
                .collect()
        };
        assert_eq!(nets(&read), nets(&board), "{path:?}");
    }
}

fn pad_shapes() -> Vec<PadShape> {
    let ring = Polygon {
        outline: Contour::rounded_rect(
            Point::from_mm(-1.0, -0.6),
            Point::from_mm(1.0, 0.6),
            mm(0.3),
        ),
        holes: vec![Contour::circle(Point::from_mm(0.3, 0.0), mm(0.3))],
    };
    let bar = Polygon::simple(Contour::rect(
        Point::from_mm(0.2, -1.5),
        Point::from_mm(0.4, 1.5),
    ));
    let notched = Contour {
        start: Point::from_mm(-1.0, -1.0),
        segments: vec![
            PathSegment::Line {
                to: Point::from_mm(1.0, -1.0),
            },
            PathSegment::Arc {
                center: Point::from_mm(1.0, 0.0),
                to: Point::from_mm(1.0, 1.0),
                sweep: -180.0,
            },
            PathSegment::Line {
                to: Point::from_mm(-1.0, 1.0),
            },
        ],
    };
    vec![
        PadShape::Circle,
        PadShape::Rect,
        PadShape::Oval,
        PadShape::RoundRect {
            corner_radius: mm(0.2),
        },
        PadShape::Chamfered {
            chamfer: mm(0.3),
            corners: [true, false, false, true],
            corner_radius: mm(0.1),
        },
        PadShape::Octagon,
        PadShape::Trapezoid {
            delta: Size::new(mm(0.4), 0),
        },
        PadShape::Custom {
            polygons: vec![ring.clone()],
        },
        // The bar runs through the hole of the ring.
        PadShape::Custom {
            polygons: vec![bar, ring],
        },
        PadShape::Custom {
            polygons: vec![Polygon::simple(notched)],
        },
    ]
}

/// GT-WRITE-3.1, 3.2: pads of every shape and angle are one flash each, on copper, mask and paste.
#[test]
fn pads_are_flashes() {
    let mut board = Board::new(2);
    for (row, shape) in pad_shapes().into_iter().enumerate() {
        for (column, rotation) in [0.0, 90.0, 33.3, 180.0].into_iter().enumerate() {
            board.pads.push(Pad {
                shape: shape.clone(),
                size: Size::new(mm(1.6), mm(1.0)),
                position: Point::from_mm(4.0 * column as f64, 4.0 * row as f64),
                rotation,
                mask: [true; 2],
                paste: [true, false],
                mask_margin: Some(mm(0.05)),
                paste_margin: Some(mm(-0.04)),
                paste_margin_ratio: Some(-0.05),
                ..Pad::default()
            });
        }
    }
    for layer in [
        Layer::TOP_COPPER,
        Layer::SolderMask(Side::Bottom),
        Layer::SolderPaste(Side::Top),
    ] {
        let (written, read) = round_trip(&board, layer, &Options::default());
        assert_eq!(written.objects, board.pads.len());
        assert_eq!(written.text.matches("D03*").count(), board.pads.len());
        assert!(!written.text.contains("G36"));
        assert!(read.graphics.iter().all(|g| g.layer == layer && g.filled));
        for standard in ["C,", "R,", "O,"] {
            let defined = |l: &str| l.starts_with("%ADD") && l[6..].starts_with(standard);
            assert!(written.text.lines().any(defined), "{layer:?} {standard}");
        }
    }
    let paste = write_layer(
        &board,
        Layer::SolderPaste(Side::Bottom),
        &Options::default(),
    );
    assert_eq!(paste.unwrap().objects, 0);
}

/// GT-WRITE-3.3: a pad with more corners than a macro may have is a region.
#[test]
fn a_pad_too_large_for_a_macro_is_a_region() {
    let points: Vec<Point> = (0..6_000)
        .map(|k| {
            let radius = if k % 2 == 0 { 10.0 } else { 9.0 };
            let (sin, cos) = (f64::from(k) * 0.06).to_radians().sin_cos();
            Point::from_mm(radius * cos, radius * sin)
        })
        .collect();
    let mut board = Board::new(1);
    board.pads.push(Pad {
        shape: PadShape::Custom {
            polygons: vec![Polygon::simple(Contour::from_points(&points))],
        },
        ..Pad::default()
    });
    let (written, _) = round_trip(&board, Layer::TOP_COPPER, &Options::default());
    assert!(written.text.contains("G36*") && !written.text.contains("%AM"));
}

fn dark(layer: Layer, shape: Shape) -> Graphic {
    Graphic {
        filled: true,
        ..Graphic::new(layer, shape, Stroke::default())
    }
}

fn pen(width: Coord) -> Stroke {
    Stroke {
        width,
        ..Stroke::default()
    }
}

/// GT-WRITE-3.1: a filled rectangle is one flash wherever it lies on the sheet.
#[test]
fn a_rectangle_far_from_the_origin_is_a_flash() {
    let half = Point::new(150_001, 250_003);
    let places = [
        (0, 0),
        (123_456_789, -98_765_431),
        (-499_999_999, 499_999_997),
        (300_000_001, 280_000_003),
    ];
    let mut board = Board::new(2);
    board.graphics = places
        .map(|(x, y)| {
            let at = Point::new(x, y);
            let shape = Shape::Rect {
                min: at - half,
                max: at + half,
                corner_radius: 0,
            };
            dark(Layer::TOP_COPPER, shape)
        })
        .into();
    let (written, _) = round_trip(&board, Layer::TOP_COPPER, &Options::default());
    assert_eq!(
        written.text.matches("D03*").count(),
        places.len(),
        "{}",
        written.text
    );
    assert!(!written.text.contains("G36*"), "{}", written.text);
}

/// GT-WRITE-2.1, 2.3, 3.1: the exact file for the openings of a stencil.
#[test]
fn equal_openings_share_an_aperture() {
    let layer = Layer::SolderPaste(Side::Bottom);
    let rect = |x: Coord, y: Coord| {
        let half = Point::new(125_001, 500_020);
        let at = Point::new(x, y);
        dark(
            layer,
            Shape::Rect {
                min: at - half,
                max: at + half,
                corner_radius: 0,
            },
        )
    };
    let mut board = Board::new(2);
    board.graphics = vec![
        rect(1_250_003, -2_000_500),
        rect(-700_000, 2),
        dark(
            layer,
            Shape::Circle {
                center: Point::new(0, -50),
                radius: 166_666,
            },
        ),
    ];
    let options = Options {
        generator: Some(["A, B", "Stencil", "1*2"].map(String::from)),
        created: Some("2026-05-01T12:00:00Z".to_owned()),
        ..Options::default()
    };
    let written = write_layer(&board, layer, &options).unwrap();
    assert_eq!(
        written.text,
        concat!(
            "%TF.GenerationSoftware,A\\u002C B,Stencil,1\\u002A2*%\n",
            "%TF.CreationDate,2026-05-01T12:00:00Z*%\n",
            "%TF.FileFunction,Paste,Bot*%\n",
            "%TF.FilePolarity,Positive*%\n",
            "%FSLAX46Y46*%\n",
            "%MOMM*%\n",
            "G75*\n",
            "%LPD*%\n",
            "%ADD10R,0.250002X1.00004*%\n",
            "%ADD11C,0.333332*%\n",
            "G01*\n",
            "D10*\n",
            "X1250003Y-2000500D03*\n",
            "X-700000Y2D03*\n",
            "D11*\n",
            "X0Y-50D03*\n",
            "M02*\n",
        )
    );
    let read = read_back("misleading.gtl", &written);
    let shape = Shape::Circle {
        center: Point::new(0, -50),
        radius: 166_666,
    };
    assert_eq!(
        (read.graphics[2].layer, &read.graphics[2].shape),
        (layer, &shape)
    );
    let bounds = |b: &Board| {
        let boxes = b.graphics.iter().map(|g| g.shape.bbox());
        boxes.map(|b| (b.min, b.max)).collect::<Vec<_>>()
    };
    assert_eq!(bounds(&read), bounds(&board));
}

/// GT-WRITE-4.1, 4.2, 4.3: an island in the hole of another zone stays, a clear object cuts what
/// lies under it alone, and curves stay curves.
#[test]
fn holes_and_clear_objects_cut_only_what_they_should() {
    let layer = Layer::TOP_COPPER;
    let mut board = Board::new(1);
    let square =
        |half: f64| Contour::rect(Point::from_mm(-half, -half), Point::from_mm(half, half));
    let zone = |fill: Polygon| Zone {
        fill: vec![fill],
        ..Zone::new(layer, square(20.0))
    };
    board.zones = vec![
        zone(Polygon::simple(square(3.0))),
        zone(Polygon {
            outline: square(20.0),
            holes: vec![
                Contour::circle(Point::ZERO, mm(6.0)),
                Contour::circle(Point::from_mm(-13.0, 0.0), mm(2.0)),
                square(1.0).mapped(|p| p + Point::from_mm(10.0, 12.0), false),
            ],
        }),
    ];
    board.graphics = vec![
        Graphic {
            clear: true,
            ..dark(
                layer,
                Shape::Circle {
                    center: Point::from_mm(15.0, -15.0),
                    radius: mm(3.0),
                },
            )
        },
        Graphic::new(
            layer,
            Shape::Arc {
                center: Point::from_mm(15.0, -15.0),
                radius: mm(2.0),
                start_angle: 40.0,
                sweep: -250.0,
            },
            pen(mm(0.5)),
        ),
        Graphic {
            stroke: pen(mm(0.4)),
            ..dark(
                layer,
                Shape::Ellipse {
                    center: Point::from_mm(-10.0, 10.0),
                    radius_x: mm(3.0),
                    radius_y: mm(1.0),
                    rotation: 30.0,
                },
            )
        },
    ];
    // Drawn after the clear object.
    board
        .vias
        .push(Via::new(Point::from_mm(13.5, -15.0), mm(0.6), mm(0.3)));
    let (written, read) = round_trip(&board, layer, &Options::default());
    let dark_again = written.text.rfind("%LPD*%").unwrap();
    assert!(written.text.find("%LPC*%").unwrap() < dark_again);
    let Shape::Polygon(cut) = &read.graphics[1].shape else {
        panic!("the zone is one region");
    };
    let arcs = |s: &&PathSegment| matches!(s, PathSegment::Arc { .. });
    assert_eq!(cut.outline.segments.iter().filter(arcs).count(), 4);
    let Shape::Arc { radius, sweep, .. } = read.graphics[3].shape else {
        panic!("the arc is one stroke");
    };
    assert_eq!(radius, mm(2.0));
    assert!((sweep + 250.0).abs() < 1e-4);
}

/// GT-WRITE-4.2: holes that overlap, lie in each other or cross the outline take their area away
/// once, and can leave several areas.
#[test]
fn overlapping_holes_are_one_hole() {
    let layer = Layer::TOP_COPPER;
    let rect = |x: f64, y: f64, w: f64, h: f64| {
        Contour::rect(Point::from_mm(x, y), Point::from_mm(x + w, y + h))
    };
    // The outline, the holes, and what is left: areas and square millimetres.
    let cases = [
        (
            vec![rect(1.0, 1.0, 4.0, 4.0), rect(3.0, 3.0, 4.0, 4.0)],
            1,
            72.0,
        ),
        (
            vec![rect(1.0, 1.0, 6.0, 6.0), rect(2.0, 2.0, 1.0, 1.0)],
            1,
            64.0,
        ),
        (vec![rect(2.0, 2.0, 2.0, 2.0); 2], 1, 96.0),
        (vec![rect(8.0, 4.0, 4.0, 2.0)], 1, 96.0),
        (
            vec![rect(-1.0, 4.0, 7.0, 2.0), rect(5.0, 4.0, 7.0, 2.0)],
            2,
            80.0,
        ),
        (vec![rect(-1.0, -1.0, 12.0, 12.0)], 0, 0.0),
        (
            vec![rect(1.0, 1.0, 2.0, 2.0), rect(3.0, 1.0, 2.0, 2.0)],
            1,
            92.0,
        ),
    ];
    for (holes, areas, left) in cases {
        let what = format!("{holes:?}");
        let mut board = Board::new(1);
        let outline = rect(0.0, 0.0, 10.0, 10.0);
        board.zones = vec![Zone {
            fill: vec![Polygon {
                outline: outline.clone(),
                holes,
            }],
            ..Zone::new(layer, outline)
        }];
        let written = write_layer(&board, layer, &Options::default()).unwrap();
        assert_eq!(
            (written.objects, &written.diagnostics[..]),
            (areas, &[][..])
        );
        let found = area(&Ink::of(&read_back("a-F_Cu.gbr", &written), layer)) / 1e12;
        assert!((found - left).abs() < 1e-6, "{what}: {found} mm²");
    }
}

/// GT-WRITE-4.2, 6.3: an area whose holes cross too often to combine is written as it is, and
/// reported.
#[test]
fn holes_that_cannot_be_checked_are_reported() {
    let layer = Layer::TOP_COPPER;
    let square = Contour::rect(Point::ZERO, Point::from_mm(120.0, 120.0));
    let bars = (0..600).flat_map(|k| {
        let at = 1.0 + 0.15 * f64::from(k);
        let (near, far) = (Point::from_mm(at, 0.5), Point::from_mm(at + 0.1, 119.5));
        let turned = |p: Point| Point::new(p.y, p.x);
        [
            Contour::rect(near, far),
            Contour::rect(turned(near), turned(far)),
        ]
    });
    let mut board = Board::new(1);
    board.zones = vec![Zone {
        fill: vec![Polygon {
            outline: square.clone(),
            holes: bars.collect(),
        }],
        ..Zone::new(layer, square)
    }];
    let written = write_layer(&board, layer, &Options::default()).unwrap();
    let codes: Vec<_> = written
        .diagnostics
        .iter()
        .map(|d| (d.code.as_str(), d.count))
        .collect();
    assert_eq!(codes, [("gerber.write.unchecked-holes", Some(1))]);
}

/// GT-WRITE-4.4, 6.1: strokes of every shape, and lines without a width.
#[test]
fn every_shape_can_be_stroked() {
    let layer = Layer::Silkscreen(Side::Top);
    let at = Point::from_mm;
    let shapes = [
        Shape::Line {
            start: at(0.0, 0.0),
            end: at(0.0, 0.0),
        },
        Shape::Polyline {
            points: vec![at(1.0, 1.0), at(4.0, 1.0), at(2.0, 3.0)],
        },
        Shape::Bezier {
            points: [at(5.0, 0.0), at(6.0, 5.0), at(9.0, -5.0), at(10.0, 0.0)],
        },
        Shape::Rect {
            min: at(12.0, 0.0),
            max: at(15.0, 2.0),
            corner_radius: mm(0.5),
        },
        Shape::Circle {
            center: at(18.0, 1.0),
            radius: mm(1.0),
        },
        // Nearly closed: its ends are the same point in a coarse format.
        Shape::Arc {
            center: at(22.0, 1.0),
            radius: mm(1.0),
            start_angle: 0.0,
            sweep: 0.000_1,
        },
        // Almost a line: the centre is out of reach of the coordinates.
        Shape::Arc {
            center: at(30.0, -90_000.0),
            radius: mm(90_000.0),
            start_angle: 90.0,
            sweep: 0.01,
        },
    ];
    let mut board = Board::new(2);
    board.graphics = shapes
        .into_iter()
        .map(|s| Graphic::new(layer, s, pen(mm(0.2))))
        .collect();
    for decimals in [3, 6] {
        let format = Format {
            decimals,
            ..Format::default()
        };
        let options = Options {
            format,
            ..Options::default()
        };
        round_trip(&board, layer, &options);
    }
    for g in &mut board.graphics {
        g.stroke.width = 0;
    }
    let options = Options {
        hairline: 50_000,
        ..Options::default()
    };
    let thin = write_layer(&board, layer, &options).unwrap();
    assert!(thin.text.contains("%ADD10C,0.05*%") && !thin.text.contains("D11"));
    for g in &mut board.graphics {
        g.stroke.width = -1;
    }
    assert_eq!(write_layer(&board, layer, &options).unwrap().objects, 0);
}

fn named_board() -> Board {
    let mut board = Board::new(4);
    board.nets = vec![Net::new("GND"), Net::new("A,ä*😀")];
    board.components.push(Component {
        designator: "U1".to_owned(),
        ..Component::default()
    });
    board.pads.push(Pad {
        component: Some(0),
        number: "A3".to_owned(),
        size: Size::new(mm(1.0), mm(1.0)),
        net: Some(1),
        mask_margin: Some(-1_000),
        mask: [true, false],
        ..Pad::default()
    });
    let line = Shape::Line {
        start: Point::ZERO,
        end: Point::from_mm(5.0, 0.0),
    };
    board.tracks.push(Track {
        net: Some(0),
        ..Track::new(Layer::TOP_COPPER, mm(0.2), line.clone())
    });
    board.vias.push(Via {
        net: Some(0),
        mask: [ViaMask::Open { diameter: mm(0.7) }, ViaMask::Covered],
        ..Via::new(Point::from_mm(5.0, 0.0), mm(0.6), mm(0.3))
    });
    board.graphics.push(Graphic {
        component: Some(0),
        ..Graphic::new(Layer::Silkscreen(Side::Top), line, pen(mm(0.1)))
    });
    board
}

/// GT-WRITE-2.4, 2.5: nets, pads, parts and functions of apertures, in ASCII.
#[test]
fn objects_carry_their_names() {
    let board = named_board();
    let copper = write_layer(&board, Layer::TOP_COPPER, &Options::default()).unwrap();
    assert!(copper.text.is_ascii());
    for part in [
        "%TA.AperFunction,Conductor*%\n%ADD10C,0.2*%\n%TD.AperFunction*%\n",
        "%TA.AperFunction,SMDPad,SMDef*%\n%ADD11C,1*%\n",
        "%TA.AperFunction,ViaPad*%\n%ADD12C,0.6*%\n",
        "%TO.N,GND*%\nD10*\nX0Y0D02*\nX5000000Y0D01*\n",
        "%TO.N,A\\u002C\\u00E4\\u002A\\U0001F600*%\n%TO.P,U1,A3*%\nD11*\nX0Y0D03*\n",
        "%TO.N,GND*%\n%TD.P*%\nD12*\n",
    ] {
        assert!(copper.text.contains(part), "{part}\n{}", copper.text);
    }
    let read = read_back("x.gbr", &copper);
    let nets = |b: &Board| b.nets.iter().map(|n| n.name.clone()).collect::<Vec<_>>();
    assert_eq!(nets(&read), nets(&board));
    let silk = write_layer(&board, Layer::Silkscreen(Side::Top), &Options::default()).unwrap();
    assert!(silk.text.contains("%TO.C,U1*%\nD10*\n"));
    let mask = write_layer(&board, Layer::SolderMask(Side::Top), &Options::default()).unwrap();
    assert_eq!(mask.objects, 2);
    assert!(!mask.text.contains("TO.N") && !mask.text.contains("AperFunction"));
}

/// GT-WRITE-2.2: the function and polarity of every kind of layer.
#[test]
fn a_file_says_which_layer_it_is() {
    let mut board = Board::new(4);
    let head = |board: &Board, layer: Layer| {
        let written = write_layer(board, layer, &Options::default()).unwrap();
        let mut values = written.text.lines().take(2).map(|line| {
            let (_, value) = line.split_once(',').unwrap();
            value.trim_end_matches("*%").to_owned()
        });
        (values.next().unwrap(), values.next().unwrap())
    };
    for (layer, function, polarity) in [
        (Layer::TOP_COPPER, "Copper,L1,Top", "Positive"),
        (Layer::Copper(2), "Copper,L3,Inr", "Positive"),
        (Layer::BOTTOM_COPPER, "Copper,L4,Bot", "Positive"),
        (Layer::SolderMask(Side::Top), "Soldermask,Top", "Negative"),
        (Layer::Silkscreen(Side::Bottom), "Legend,Bot", "Positive"),
        (Layer::Adhesive(Side::Top), "Glue,Top", "Positive"),
        (Layer::BoardOutline, "Profile,NP", "Positive"),
        (Layer::Mechanical(3), "OtherDrawing,mechanical3", "Positive"),
    ] {
        let expected = (function.to_owned(), polarity.to_owned());
        assert_eq!(head(&board, layer), expected, "{layer:?}");
    }
    board.negative_planes.push(Layer::Copper(1));
    let expected = ("Copper,L2,Inr".to_owned(), "Negative".to_owned());
    assert_eq!(head(&board, Layer::Copper(1)), expected);
    let options = Options {
        function: Some("Other,V score".to_owned()),
        ..Options::default()
    };
    let score = write_layer(&board, Layer::Mechanical(3), &options).unwrap();
    assert!(score.text.starts_with("%TF.FileFunction,Other,V score*%"));
}

/// GT-WRITE-4.5: drawings on the outline layer count only without an outline.
#[test]
fn the_outline_comes_from_the_board() {
    let layer = Layer::BoardOutline;
    let corner = Point::from_mm(20.0, 10.0);
    let mut board = Board::new(2);
    let frame = Shape::Rect {
        min: Point::ZERO,
        max: corner,
        corner_radius: mm(1.0),
    };
    board
        .graphics
        .push(Graphic::new(layer, frame, pen(mm(0.2))));
    let drawn = write_layer(&board, layer, &Options::default()).unwrap();
    assert!(drawn.text.contains("%ADD10C,0.2*%"));
    let outline = read_back("x.gbr", &drawn).outlines;
    assert_eq!(outline[0].bbox().max, corner);
    board.outlines = vec![Contour::rounded_rect(Point::ZERO, corner, mm(2.0))];
    board.cutouts = vec![Contour::circle(Point::from_mm(5.0, 5.0), mm(1.0))];
    let written = write_layer(&board, layer, &Options::default()).unwrap();
    assert!(
        written
            .text
            .contains("%TA.AperFunction,Profile*%\n%ADD10C,0.1*%")
    );
    let read = read_back("x.gbr", &written);
    assert_eq!(
        (written.objects, read.outlines.len(), read.cutouts.len()),
        (2, 1, 1)
    );
    let same = read.outlines[0].signed_area() - board.outlines[0].signed_area();
    assert!(same.abs() < 1e9);
}

/// GT-WRITE-3.4: a plane that is only an inverted picture stays one, any other is refused.
#[test]
fn a_negative_plane_is_inverted_or_refused() {
    let layer = Layer::Copper(1);
    let mut board = Board::new(4);
    board.negative_planes.push(layer);
    let antipad = Shape::Circle {
        center: Point::from_mm(1.0, 1.0),
        radius: mm(0.5),
    };
    board.graphics.push(dark(layer, antipad));
    let written = write_layer(&board, layer, &Options::default()).unwrap();
    let read = read_back("plane.gbr", &written);
    assert_eq!(read.negative_planes, [layer]);
    assert_eq!(read.graphics, board.graphics);
    board
        .vias
        .push(Via::new(Point::from_mm(1.0, 1.0), mm(0.6), mm(0.3)));
    let error = write_layer(&board, layer, &Options::default()).unwrap_err();
    assert_eq!(error, WriteError::NegativePlane(layer));
    assert!(
        error
            .to_string()
            .contains("inner1_copper is a negative plane")
    );
}

/// GT-WRITE-1.4: a coordinate the digits do not hold is an error, never another place.
#[test]
fn coordinates_have_to_fit_the_format() {
    let layer = Layer::SolderPaste(Side::Top);
    let try_at = |at: Point, format: Format| {
        let mut board = Board::new(2);
        let shape = Shape::Circle {
            center: at,
            radius: 100,
        };
        board.graphics.push(dark(layer, shape));
        let options = Options {
            format,
            ..Options::default()
        };
        write_layer(&board, layer, &options)
    };
    let format = Format::default();
    let edge = 9_999_999_899;
    assert!(try_at(Point::new(-edge, edge), format).is_ok());
    for far in [Point::new(edge + 1_000, 0), Point::new(0, i64::MIN)] {
        let error = try_at(far, format).unwrap_err();
        assert!(matches!(error, WriteError::OutOfRange { .. }), "{error}");
    }
    let small = Format {
        unit: Unit::Inches,
        integers: 1,
        decimals: 5,
    };
    assert!(try_at(Point::from_mm(253.0, 0.0), small).is_ok());
    assert!(try_at(Point::from_mm(255.0, 0.0), small).is_err());
    for (integers, decimals) in [(0, 6), (7, 6), (4, 2), (4, 7)] {
        let format = Format {
            integers,
            decimals,
            ..format
        };
        let error = try_at(Point::ZERO, format).unwrap_err();
        assert_eq!(error, WriteError::Digits(format));
    }
}

/// GT-WRITE-6.2, 6.3: what is not in the file is named and counted.
#[test]
fn what_is_missing_is_reported() {
    let layer = Layer::TOP_COPPER;
    let mut board = Board::new(2);
    let square = Contour::rect(Point::ZERO, Point::from_mm(5.0, 5.0));
    board.zones.push(Zone::new(layer, square.clone()));
    board.zones.push(Zone {
        keepout: Some(KeepOut::ALL),
        ..Zone::new(layer, square)
    });
    let text = Text::new("REV A", Point::ZERO);
    for _ in 0..2 {
        let text = ecad_model::board::BoardText::new(layer, text.clone());
        board.texts.push(text);
    }
    let line = Shape::Line {
        start: Point::ZERO,
        end: Point::from_mm(1.0, 0.0),
    };
    board.graphics.push(Graphic::new(
        layer,
        line,
        Stroke {
            width: mm(0.1),
            dash: Dash::Dot,
            end_ending: Some(LineEnding::default()),
            ..Stroke::default()
        },
    ));
    let written = write_layer(&board, layer, &Options::default()).unwrap();
    assert_eq!(written.objects, 1);
    let found: Vec<_> = written
        .diagnostics
        .iter()
        .map(|d| (d.code.as_str(), d.count, d.layer.as_deref()))
        .collect();
    let on = Some("top_copper");
    assert_eq!(
        found,
        [
            ("gerber.write.text", Some(2), on),
            ("gerber.write.unfilled-zone", Some(1), on),
            ("gerber.write.dashed-line", Some(1), on),
            ("gerber.write.line-ending", Some(1), on),
        ]
    );
}

/// GT-WRITE-5.1 to 5.5: one file for each span and plating, slots, via types and doubles.
#[test]
fn holes_are_written_by_plating_and_span() {
    let mut board = named_board();
    board.vias[0].protection = ViaProtection {
        filled: true,
        capped: true,
        ..ViaProtection::default()
    };
    board.vias.push(Via {
        span: LayerSpan {
            from: Layer::Copper(1),
            to: Layer::TOP_COPPER,
        },
        ..Via::new(Point::from_mm(7.0, 0.0), mm(0.4), mm(0.2))
    });
    let slot = Pad {
        kind: PadKind::ThroughHole,
        position: Point::from_mm(10.0, 10.0),
        rotation: 30.0,
        size: Size::new(mm(3.0), mm(3.0)),
        drill: Some(Drill {
            diameter: mm(1.0),
            slot_length: Some(mm(2.0)),
            slot_rotation: 60.0,
            offset: Point::new(mm(1.0), 0),
            plated: true,
        }),
        ..Pad::default()
    };
    board.pads.extend([slot.clone(), slot]);
    board.holes.push(Hole {
        position: Point::from_mm(-1.0, 2.5),
        drill: Drill {
            diameter: mm(3.2),
            ..Drill::default()
        },
        ..Hole::default()
    });
    let sets = drill_sets(&board);
    let blind = LayerSpan {
        from: Layer::TOP_COPPER,
        to: Layer::Copper(1),
    };
    let found: Vec<_> = sets.iter().map(|s| (s.plated, s.span)).collect();
    let through = LayerSpan::THROUGH;
    assert_eq!(found, [(true, through), (true, blind), (false, through)]);
    let options = Options {
        generator: Some(["V", "A", "1"].map(String::from)),
        ..Options::default()
    };
    let files = [0, 1, 2].map(|k| drill(&board, sets[k], &options).unwrap());
    assert_eq!(
        files[0].text,
        concat!(
            "M48\n",
            "; #@! TF.GenerationSoftware,V,A,1\n",
            "; #@! TF.FileFunction,Plated,1,4,PTH\n",
            "FMAT,2\n",
            "METRIC\n",
            "; #@! TA.AperFunction,Plated,PTH,ViaDrill,VII\n",
            "T1C0.3\n",
            "; #@! TD.AperFunction\n",
            "; #@! TA.AperFunction,Plated,PTH,ComponentDrill\n",
            "T2C1\n",
            "; #@! TD.AperFunction\n",
            "%\n",
            "G90\n",
            "G05\n",
            "T1\n",
            "X5.000000Y0.000000\n",
            "T2\n",
            "G00X10.866025Y10.000000\n",
            "M15\n",
            "G01X10.866025Y11.000000\n",
            "M16\n",
            "G05\n",
            "M30\n",
        )
    );
    let inches = Options {
        format: Format {
            unit: Unit::Inches,
            ..Format::default()
        },
        ..options
    };
    let again = [0, 1, 2].map(|k| drill(&board, sets[k], &inches).unwrap());
    for files in [files, again] {
        let names = ["a.drl", "b.drl", "c.drl"];
        let set: Vec<SourceFile<'_>> = names
            .iter()
            .zip(&files)
            .map(|(name, f)| SourceFile {
                name,
                text: &f.text,
            })
            .collect();
        let design = read_set(&set);
        assert_eq!(design.diagnostics, []);
        let read = design.board.unwrap().holes;
        assert_eq!(read.len(), 4);
        assert_eq!(
            read[0].protection.ipc4761([false; 2]),
            board.vias[0].ipc4761()
        );
        let slot = &read[1];
        let near = |a: Coord, b: Coord| (a - b).abs() <= 30;
        assert!(near(slot.position.x, 10_866_025) && near(slot.position.y, mm(10.5)));
        assert!(near(slot.drill.slot_length.unwrap(), mm(2.0)));
        assert!(near(slot.drill.diameter, mm(1.0)));
        assert!((slot.drill.slot_rotation.rem_euclid(180.0) - 90.0).abs() < 0.01);
        assert_eq!((read[2].span, read[2].drill.plated), (Some(blind), true));
        assert_eq!((read[3].span, read[3].drill.plated), (None, false));
        assert!(near(read[3].drill.diameter, mm(3.2)));
    }
}

/// GT-WRITE-1.5: the overrides of a pad count on the layer they are for.
#[test]
fn a_pad_can_differ_from_layer_to_layer() {
    let small = PadCopper {
        shape: PadShape::Rect,
        size: Size::new(mm(0.6), mm(0.6)),
        offset: Point::new(mm(0.1), 0),
    };
    let mut board = Board::new(4);
    board.pads.push(Pad {
        size: Size::new(mm(2.0), mm(2.0)),
        layer_overrides: vec![(Layer::Copper(1), small)],
        rotation: 90.0,
        ..Pad::default()
    });
    let (inner, _) = round_trip(&board, Layer::Copper(1), &Options::default());
    assert!(inner.text.contains("%ADD10R,0.6X0.6*%"));
    assert!(inner.text.contains("X0Y100000D03*"));
    let (outer, _) = round_trip(&board, Layer::TOP_COPPER, &Options::default());
    assert!(outer.text.contains("%ADD10C,2*%"));
}
