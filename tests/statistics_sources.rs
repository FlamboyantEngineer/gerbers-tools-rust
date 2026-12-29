//! One board as a native model, a Gerber set and an ODB++ job, which give the same statistics.
use std::collections::BTreeMap;
use std::fmt::Write as _;

use ecad_model::board::{
    Component, Drill, Graphic, Hole, Net, Pad, PadCopper, PadKind, PadShape, Track, Via,
};
use ecad_model::fabrication::{DiameterBasis, HoleFunction, HoleRecord, LandFunction, LandRecord};
use ecad_model::geometry::{Contour, Shape, Size, Stroke};
use ecad_model::layer::{Layer, LayerSpan, Side, StackEntry, StackMaterial};
use ecad_model::{Board, Design, Owner, Point};
use gerber_tools::odb::{self, OdbFile, Options};
use gerber_tools::statistics::{self, BoardStatistics, DetailedStatistics, Distribution, Located};
use gerber_tools::{SetOptions, group_files, open_group_with};

const TOP: Layer = Layer::TOP_COPPER;
const BOTTOM: Layer = Layer::BOTTOM_COPPER;

fn mm(v: f64) -> i64 {
    (v * 1e6).round() as i64
}

fn at(x: f64, y: f64) -> Point {
    Point::new(mm(x), mm(y))
}

fn line(from: (f64, f64), to: (f64, f64)) -> Shape {
    Shape::Line {
        start: at(from.0, from.1),
        end: at(to.0, to.1),
    }
}

/// 20 mm by 10 mm: two pads of U1 on the top, a pin of J1 through the board, a via, three tracks, an unplated hole and a
/// line on the silkscreen.
fn native() -> Design {
    let mut b = Board {
        outlines: vec![Contour::from_points(
            &[(0.0, 0.0), (20.0, 0.0), (20.0, 10.0), (0.0, 10.0)].map(|(x, y)| at(x, y)),
        )],
        nets: ["A", "B"].map(Net::new).to_vec(),
        thickness: mm(1.58),
        ..Board::new(2)
    };
    b.stackup = [
        (StackMaterial::Copper, Some(TOP), 0.035),
        (StackMaterial::Dielectric, None, 1.51),
        (StackMaterial::Copper, Some(BOTTOM), 0.035),
    ]
    .map(|(material, layer, thickness)| StackEntry {
        layer,
        material,
        thickness: mm(thickness),
        ..StackEntry::default()
    })
    .to_vec();
    b.components = ["U1", "J1"]
        .map(|name| Component {
            designator: name.to_owned(),
            ..Component::default()
        })
        .to_vec();
    for (number, x, net) in [("1", 3.0, 0), ("2", 7.0, 1)] {
        let copper = PadCopper {
            shape: PadShape::Rect,
            size: Size::new(mm(2.0), mm(1.0)),
            offset: Point::ZERO,
        };
        b.pads.push(Pad {
            component: Some(0),
            number: number.to_owned(),
            position: at(x, 5.0),
            kind: PadKind::Smd,
            shape: copper.shape,
            size: copper.size,
            copper: Some(LayerSpan { from: TOP, to: TOP }),
            net: Some(net),
            ..Pad::default()
        });
    }
    b.pads.push(Pad {
        component: Some(1),
        number: "1".to_owned(),
        position: at(15.0, 3.0),
        kind: PadKind::ThroughHole,
        shape: PadShape::Circle,
        size: Size::new(mm(1.6), mm(1.6)),
        drill: Some(Drill {
            diameter: mm(0.9),
            plated: true,
            ..Drill::default()
        }),
        net: Some(0),
        ..Pad::default()
    });
    b.vias.push(Via {
        net: Some(0),
        ..Via::new(at(10.0, 8.0), mm(0.8), mm(0.4))
    });
    for (layer, width, shape) in [
        (TOP, 0.3, line((3.0, 5.0), (3.0, 8.0))),
        (TOP, 0.3, line((3.0, 8.0), (10.0, 8.0))),
        (BOTTOM, 0.25, line((10.0, 8.0), (15.0, 3.0))),
    ] {
        b.tracks.push(Track {
            layer,
            width: mm(width),
            shape,
            net: Some(0),
            component: None,
            id: None,
        });
    }
    b.holes.push(Hole {
        position: at(18.0, 8.0),
        drill: Drill {
            diameter: mm(1.0),
            plated: false,
            ..Drill::default()
        },
        ..Hole::default()
    });
    let drawn = |layer, shape, width: Option<f64>| Graphic {
        layer,
        shape,
        stroke: Stroke {
            width: width.map_or(-1, mm),
            ..Stroke::default()
        },
        filled: width.is_none(),
        component: None,
        net: None,
        clear: false,
        keepout: None,
        id: None,
    };
    let window = |x: f64, w: f64, h: f64| {
        let (left, right) = (x - w / 2.0, x + w / 2.0);
        let (low, high) = (5.0 - h / 2.0, 5.0 + h / 2.0);
        let corners = [(left, low), (right, low), (right, high), (left, high)];
        Shape::Polygon(ecad_model::geometry::Polygon::simple(Contour::from_points(
            &corners.map(|(x, y)| at(x, y)),
        )))
    };
    for x in [3.0, 7.0] {
        let mask = Layer::SolderMask(Side::Top);
        b.graphics.push(drawn(mask, window(x, 2.1, 1.1), None));
        let paste = Layer::SolderPaste(Side::Top);
        b.graphics.push(drawn(paste, window(x, 1.9, 0.9), None));
    }
    for side in [Side::Top, Side::Bottom] {
        let open = Shape::Circle {
            center: at(15.0, 3.0),
            radius: mm(0.85),
        };
        b.graphics.push(drawn(Layer::SolderMask(side), open, None));
    }
    let ink = line((2.0, 2.0), (8.0, 2.0));
    b.graphics
        .push(drawn(Layer::Silkscreen(Side::Top), ink, Some(0.15)));
    let land = |i, function| LandRecord {
        function: Some(function),
        ..LandRecord::new(Owner::Pad(i))
    };
    b.fabrication.lands = vec![
        land(0, LandFunction::SurfaceMount),
        land(1, LandFunction::SurfaceMount),
        land(2, LandFunction::ThroughHole),
    ];
    let hole = |owner, function| HoleRecord {
        function: Some(function),
        basis: DiameterBasis::Finished,
        ..HoleRecord::new(owner)
    };
    b.fabrication.holes = vec![
        hole(Owner::Pad(2), HoleFunction::Component),
        hole(Owner::Via(0), HoleFunction::Via),
        hole(Owner::Hole(0), HoleFunction::Mechanical),
    ];
    Design {
        board: Some(b),
        ..Design::default()
    }
}

fn layer(function: &str, body: &str) -> String {
    format!("%TF.FileFunction,{function}*%%FSLAX46Y46*%%MOMM*%{body}M02*")
}

fn gerber() -> Design {
    let flash = |net: &str, pin: &str, x: f64, y: f64| {
        format!("%TO.N,{net}*%%TO.P,{pin}*%X{}Y{}D03*%TD*%", mm(x), mm(y))
    };
    let top = layer(
        "Copper,L1,Top",
        &format!(
            "%TA.AperFunction,SMDPad,CuDef*%%ADD10R,2X1*%%TA.AperFunction,ComponentPad*%%ADD11C,1.6*%\
             %TA.AperFunction,ViaPad*%%ADD12C,0.8*%%TA.AperFunction,Conductor*%%ADD13C,0.3*%%TD*%\
             D10*{}{}D11*{}D12*%TO.N,A*%X10000000Y8000000D03*D13*X3000000Y5000000D02*Y8000000D01*\
             X10000000D01*",
            flash("A", "U1,1", 3.0, 5.0),
            flash("B", "U1,2", 7.0, 5.0),
            flash("A", "J1,1", 15.0, 3.0)
        ),
    );
    let bottom = layer(
        "Copper,L2,Bot",
        &format!(
            "%TA.AperFunction,ComponentPad*%%ADD11C,1.6*%%TA.AperFunction,ViaPad*%%ADD12C,0.8*%\
             %TA.AperFunction,Conductor*%%ADD13C,0.25*%%TD*%D11*{}D12*%TO.N,A*%\
             X10000000Y8000000D03*D13*X10000000Y8000000D02*X15000000Y3000000D01*",
            flash("A", "J1,1", 15.0, 3.0)
        ),
    );
    let files = [
        ("b.gtl", top),
        ("b.gbl", bottom),
        (
            "b.gts",
            layer(
                "Soldermask,Top",
                "%ADD10R,2.1X1.1*%%ADD11C,1.7*%D10*X3000000Y5000000D03*X7000000D03*D11*\
                 X15000000Y3000000D03*",
            ),
        ),
        (
            "b.gbs",
            layer("Soldermask,Bot", "%ADD11C,1.7*%D11*X15000000Y3000000D03*"),
        ),
        (
            "b.gtp",
            layer(
                "Paste,Top",
                "%ADD10R,1.9X0.9*%D10*X3000000Y5000000D03*X7000000D03*",
            ),
        ),
        (
            "b.gto",
            layer(
                "Legend,Top",
                "%ADD10C,0.15*%D10*X2000000Y2000000D02*X8000000D01*",
            ),
        ),
        (
            "b.gko",
            layer(
                "Profile,NP",
                "%ADD10C,0.1*%D10*X0Y0D02*X20000000D01*Y10000000D01*X0D01*Y0D01*",
            ),
        ),
        (
            "b-PTH.drl",
            "M48\n; #@! TF.FileFunction,Plated,1,2,PTH\nMETRIC\n; #@! TA.AperFunction,Plated,PTH,ViaDrill\n\
             T1C0.4\n; #@! TA.AperFunction,Plated,PTH,ComponentDrill\nT2C0.9\n%\nT1\nX10.0Y8.0\nT2\nX15.0Y3.0\nM30\n"
                .to_owned(),
        ),
        (
            "b-NPTH.drl",
            "M48\n; #@! TF.FileFunction,NonPlated,1,2,NPTH\nMETRIC\n\
             ; #@! TA.AperFunction,NonPlated,NPTH,MechanicalDrill\nT1C1.0\n%\nT1\nX18.0Y8.0\nM30\n"
                .to_owned(),
        ),
        (
            "b.gbrjob",
            r#"{"GeneralSpecs":{"LayerNumber":2,"BoardThickness":1.58},
                "MaterialStackup":[
                {"Type":"Copper","Thickness":0.035,"Name":"F.Cu"},
                {"Type":"Dielectric","Thickness":1.51,"Name":"F.Cu/B.Cu"},
                {"Type":"Copper","Thickness":0.035,"Name":"B.Cu"}],
                "FilesAttributes":[
                {"Path":"b.gtl","FileFunction":"Copper,L1,Top"},{"Path":"b.gbl","FileFunction":"Copper,L2,Bot"},
                {"Path":"b.gts"},{"Path":"b.gbs"},{"Path":"b.gtp"},{"Path":"b.gto"},{"Path":"b.gko"},
                {"Path":"b-PTH.drl"},{"Path":"b-NPTH.drl"}]}"#
                .to_owned(),
        ),
    ];
    let mut files: BTreeMap<String, Vec<u8>> = files
        .map(|(name, text)| (name.to_owned(), text.into_bytes()))
        .into();
    let paths: Vec<String> = files.keys().cloned().collect();
    let groups = group_files(&paths, &mut files);
    let set = open_group_with(&groups[0], &mut files, &SetOptions::default()).unwrap();
    set.design
}

fn job() -> Design {
    let mut matrix = "STEP {\nCOL=1\nNAME=PCB\n}\n".to_owned();
    for (i, (name, kind, more)) in [
        ("COMP_+_TOP", "COMPONENT", ""),
        ("SPT", "SOLDER_PASTE", ""),
        ("SST", "SILK_SCREEN", ""),
        ("SMT", "SOLDER_MASK", ""),
        ("TOP", "SIGNAL", ""),
        ("CORE", "DIELECTRIC", ""),
        ("BOT", "SIGNAL", ""),
        ("SMB", "SOLDER_MASK", ""),
        ("DRILL", "DRILL", "START_NAME=TOP\nEND_NAME=BOT\n"),
    ]
    .iter()
    .enumerate()
    {
        writeln!(
            matrix,
            "LAYER {{\nROW={}\nCONTEXT=BOARD\nTYPE={kind}\nNAME={name}\n{more}}}",
            i + 1
        )
        .unwrap();
    }
    let step = [
        (
            "profile",
            "UNITS=MM\nS P 0\nOB 0 0 I\nOS 20 0\nOS 20 10\nOS 0 10\nOS 0 0\nOE\nSE\n",
        ),
        ("attrlist", "UNITS=MM\n.board_thickness=1580\n"),
        (
            "eda/data",
            "HDR test\nUNITS=MM\nLYR top bot drill\n\
             NET A\nSNT TOP T 0 0\nFID C 0 0\nSNT TOP T 1 0\nFID C 0 2\nFID C 1 0\nFID H 2 1\n\
             SNT TRC\nFID C 0 4\nFID C 0 5\nFID C 1 2\nSNT VIA\nFID C 0 3\nFID C 1 1\nFID H 2 0\n\
             NET B\nSNT TOP T 0 1\nFID C 0 1\n\
             PKG SOT2 2 -3 -0.5 3 0.5\nRC -3 -0.5 6 1\nPIN 1 S -2 0 0 U U\nRC -3 -0.5 2 1\nPIN 2 S 2 0 0 U U\nRC 1 -0.5 2 1\n\
             PKG HDR1 0 -0.8 -0.8 0.8 0.8\nCR 0 0 0.8\nPIN 1 T 0 0 0 U U\nCR 0 0 0.8\n",
        ),
        (
            "layers/comp_+_top/components",
            "UNITS=MM\nCMP 0 5 5 0 N U1 PART\nTOP 0 3 5 0 N 0 0 1\nTOP 1 7 5 0 N 1 0 2\n\
             CMP 1 15 3 0 N J1 PIN\nTOP 0 15 3 0 N 0 0 1\n",
        ),
        (
            "layers/top/features",
            "UNITS=MM\n$0 rect2000x1000\n$1 r1600\n$2 r800\n$3 r300\nP 3 5 0 P 0 0\nP 7 5 0 P 0 0\nP 15 3 1 P 0 0\n\
             P 10 8 2 P 0 0\nL 3 5 3 8 3 P 0\nL 3 8 10 8 3 P 0\n",
        ),
        (
            "layers/bot/features",
            "UNITS=MM\n$0 r1600\n$1 r800\n$2 r250\nP 15 3 0 P 0 0\nP 10 8 1 P 0 0\nL 10 8 15 3 2 P 0\n",
        ),
        (
            "layers/smt/features",
            "UNITS=MM\n$0 rect2100x1100\n$1 r1700\nP 3 5 0 P 0 0\nP 7 5 0 P 0 0\nP 15 3 1 P 0 0\n",
        ),
        (
            "layers/smb/features",
            "UNITS=MM\n$0 r1700\nP 15 3 0 P 0 0\n",
        ),
        (
            "layers/spt/features",
            "UNITS=MM\n$0 rect1900x900\nP 3 5 0 P 0 0\nP 7 5 0 P 0 0\n",
        ),
        (
            "layers/sst/features",
            "UNITS=MM\n$0 r150\nL 2 2 8 2 0 P 0\n",
        ),
        (
            "layers/drill/features",
            "UNITS=MM\n$0 r400\n$1 r900\n$2 r1000\n@0 .pad_usage\n\
             P 10 8 0 P 1 0\nP 15 3 1 P 2 0\nP 18 8 2 P 3 0;0=4\n",
        ),
        (
            "layers/drill/tools",
            "UNITS=MM\nTOOLS {\nNUM=1\nTYPE=VIA\nFINISH_SIZE=400\n}\nTOOLS {\nNUM=2\nTYPE=PLATED\nFINISH_SIZE=900\n}\n\
             TOOLS {\nNUM=3\nTYPE=NON_PLATED\nFINISH_SIZE=1000\n}\n",
        ),
        ("layers/top/attrlist", "UNITS=MM\n.copper_weight=35\n"),
        ("layers/bot/attrlist", "UNITS=MM\n.copper_weight=35\n"),
        ("layers/core/attrlist", "UNITS=MM\n.layer_dielectric=1.51\n"),
    ];
    let mut all = vec![("matrix/matrix".to_owned(), &*matrix)];
    all.extend(step.map(|(path, text)| (format!("steps/pcb/{path}"), text)));
    let list: Vec<_> = all
        .iter()
        .map(|(path, text)| OdbFile {
            path,
            data: text.as_bytes(),
        })
        .collect();
    odb::read_files("b", &list, &Options::default()).unwrap()
}

/// Figures with their names.
type Figures = Vec<(String, Option<f64>)>;

fn spread(out: &mut Figures, name: &str, d: Option<&Distribution>) {
    out.push((format!("{name} count"), d.map(|d| d.count as f64)));
    out.push((format!("{name} min"), d.map(|d| d.min)));
    out.push((format!("{name} max"), d.map(|d| d.max)));
    out.push((format!("{name} mean"), d.map(|d| d.mean)));
}

fn value(found: Option<&Located>) -> Option<f64> {
    found.map(|l| l.value)
}

fn count(n: usize) -> f64 {
    n as f64
}

/// Something of every part.
fn figures(s: &BoardStatistics, d: &DetailedStatistics) -> Figures {
    let mut out: Figures = Vec::new();
    let mut add = |name: &str, v: Option<f64>| out.push((name.to_owned(), v));
    add("board", s.board_mm2);
    for c in &s.copper {
        let name = format!("copper {:?}", c.layer);
        add(&name, c.surface.as_ref().map(|s| s.covered_mm2));
    }
    for i in [0, 1] {
        for (name, surface) in [
            ("exposed", &s.exposed_copper[i]),
            ("mask", &s.solder_mask[i]),
            ("legend", &s.silkscreen[i]),
        ] {
            let covered = surface.as_ref().map(|s| s.covered_mm2);
            // The native board has a layer without a drawing where the files have no layer.
            add(&format!("{name} {i}"), covered.filter(|v| *v > 0.0));
        }
    }
    add(
        "drills",
        Some(count(s.drills.iter().map(|d| d.count).sum())),
    );
    add("thickness", Some(s.thickness.value as f64 / 1e6));
    add("perimeter", d.profile.external_length_mm);
    for l in &d.copper.layers {
        add("boundary", l.boundary_mm);
        add("conductors", l.conductor_length_mm);
        add("regions", l.regions.map(|n| n as f64));
    }
    add("moment", d.density.moment.as_ref().map(|m| m.overall_mm2));
    add("vias", Some(count(d.protection.protection.vias)));
    add("networks", Some(count(d.networks.named.networks)));
    add("layers", Some(count(d.spans.spans.len())));
    add("copper volume", d.mass.copper.layers_mm3);
    add("copper on walls", d.mass.copper.interconnects_mm3);
    for n in &d.networks.nets {
        add(&format!("copper {}", n.name), Some(n.copper_mm2));
        add(&format!("routed {}", n.name), Some(n.routed_length_mm));
        add(&format!("pads {}", n.name), n.pads.map(|n| n as f64));
        add(&format!("pins {}", n.name), n.pins.map(|n| n as f64));
        add(&format!("vertical {}", n.name), n.vertical_length_mm);
    }
    let stack = d.construction.stack.as_ref();
    add("structural", stack.and_then(|s| s.structural_mm));
    add("declared", d.construction.declared_mm);
    add(
        "legend stroke",
        d.legend.sides[0]
            .as_ref()
            .and_then(|l| value(l.min_stroke_um.as_ref())),
    );
    let paste = d.paste.sides[0].as_ref();
    add("paste", paste.map(|p| p.covered_mm2));
    for side in d.pads.sides.iter().flatten() {
        add("pads", Some(count(side.pads)));
        add("exposed pads", side.exposed_mm2);
    }
    spread(&mut out, "depth", d.drilling.depth_mm.as_ref());
    for l in &d.conductors.layers {
        spread(
            &mut out,
            "nominal",
            l.nominal.as_ref().and_then(|n| n.spread_um.as_ref()),
        );
        out.push(("width".to_owned(), value(l.width.least_um.as_ref())));
        out.push(("gap".to_owned(), value(l.piece_gap.least_um.as_ref())));
    }
    for l in &d.rings.layers {
        spread(&mut out, "ring", l.min_ring_um.as_ref());
    }
    for side in d.mask.sides.iter().flatten() {
        out.push(("openings".to_owned(), Some(count(side.opening_count))));
        out.push((
            "expansion".to_owned(),
            side.expansion.as_ref().map(|e| e.median_um),
        ));
    }
    spread(
        &mut out,
        "pitch",
        d.pads.sides[0]
            .as_ref()
            .and_then(|s| s.any.pitch_um.as_ref()),
    );
    out
}

/// GT-STAT-1.8, 1.10: the same board gives the same figures from each of the sources, and all of them are known.
#[test]
fn equal_boards_have_equal_statistics() {
    let of = |design: &Design| {
        let all = statistics::details(design).unwrap();
        figures(&statistics::of(design).unwrap(), &all)
    };
    let native = of(&native());
    for (source, design) in [("Gerber", gerber()), ("ODB++", job())] {
        let found = of(&design);
        let names = |f: &Figures| f.iter().map(|x| x.0.clone()).collect::<Vec<_>>();
        assert_eq!(names(&native), names(&found), "{source}");
        for ((name, expected), (_, got)) in native.iter().zip(&found) {
            let is_same = match (expected, got) {
                (Some(a), Some(b)) => (a - b).abs() <= 2e-3 * a.abs().max(0.1),
                (a, b) => a.is_none() && b.is_none(),
            };
            assert!(
                is_same,
                "{source}, {name}: {got:?}, and natively {expected:?}"
            );
        }
    }
    let unknown: Vec<_> = native
        .iter()
        .filter(|f| f.1.is_none())
        .map(|f| &*f.0)
        .collect();
    // The bottom has no legend and one piece of copper, and no source says how thick the copper in the holes is.
    assert_eq!(unknown, ["legend 1", "copper on walls", "gap"]);
}

/// GT-STAT-1.10: a Gerber set does not say whether a plated hole is measured before or after the plating, so only the
/// unplated one has a finished diameter there.
#[test]
fn finished_diameters_are_known_where_the_source_states_them() {
    let known = |design: &Design| {
        let found = statistics::details(design).unwrap().drilling;
        let noted = found
            .notes
            .iter()
            .any(|n| n.code.ends_with("finished-size"));
        (found.finished_diameter_mm.map(|d| (d.count, d.max)), noted)
    };
    assert_eq!(known(&native()), (Some((3, 1.0)), false));
    assert_eq!(known(&job()), (Some((3, 1.0)), false));
    assert_eq!(known(&gerber()), (Some((1, 1.0)), true));
}
