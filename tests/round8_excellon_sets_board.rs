//! Sets: what a file is, the holes and the outline of a board.
use ecad_model::layer::{LayerSpan, Side};
use ecad_model::{Design, Layer, Point};
use gerber_tools::{FileKind, SourceFile, excellon, gerber, identify, read_set};
use std::fmt::Write as _;

const F: &str = "%FSLAX24Y24*%%MOMM*%%ADD10C,1*%D10*X0Y0D03*M02*";
const D: &str = "M48\nMETRIC\nT1C0.8\n%\nT1\nX1.0Y1.0\nM30\n";

fn set(files: &[(&str, &str)]) -> Design {
    let files: Vec<_> = files
        .iter()
        .map(|&(name, text)| SourceFile { name, text })
        .collect();
    read_set(&files)
}

fn codes(d: &Design) -> Vec<&str> {
    d.diagnostics.iter().map(|d| d.code.as_str()).collect()
}

/// GX8-4, GT-DRILL-7.3
#[test]
fn the_same_holes_in_both_drill_formats_count_once() {
    for inch in [false, true] {
        let mut g = String::from(
            "%TF.FileFunction,NonPlated,1,2,NPTH*%\n%FSLAX46Y46*%\n%MOMM*%\n%ADD10C,0.8*%\nD10*\n",
        );
        let mut e = String::from(if inch {
            "M48\nINCH\nT1C0.0315\n%\nT1\n"
        } else {
            "M48\nMETRIC\nT1C0.800\n%\nT1\n"
        });
        for k in 0..100 {
            // A 12.5 mil grid.
            let x = 100.0 + 0.3175 * f64::from(k);
            writeln!(g, "X{:.0}Y-50000000D03*", x * 1e6).unwrap();
            if inch {
                writeln!(e, "X{:.4}Y-{:.4}", x / 25.4, 50.0 / 25.4).unwrap();
            } else {
                writeln!(e, "X{x:.3}Y-50.000").unwrap();
            }
        }
        // A slot, drawn the other way round: its ends differ by a rounding step in x.
        g.push_str("X10000400Y9000000D02*\nX10000000Y5000000D01*\nM02*\n");
        e.push_str(if inch {
            "X0.3937Y0.1969G85X0.3937Y0.3543\nM30\n"
        } else {
            "X10.0Y5.0G85X10.0Y9.0\nM30\n"
        });
        let b = set(&[("a-drl.gbr", &g), ("a.drl", &e)]).board.unwrap();
        assert_eq!(b.holes.len(), 101, "inch: {inch}");
        // The plating of the Gerber file is not lost.
        assert!(b.holes.iter().all(|h| !h.drill.plated));
    }
    // 10 µm apart are two holes.
    let g = "%TF.FileFunction,Plated,1,2,PTH*%%FSLAX46Y46*%%MOMM*%%ADD10C,0.8*%D10*\
        X1010000Y1000000D03*M02*";
    let b = set(&[("a-drl.gbr", g), ("a.drl", D)]).board.unwrap();
    assert_eq!(b.holes.len(), 2);
}

/// GT-DRILL-2.6: holes ten times too close to the origin are on the board, but not in its pads.
#[test]
fn holes_that_miss_the_pads_are_read_again() {
    let outline = "%TF.FileFunction,Profile,NP*%%FSLAX24Y24*%%MOMM*%%ADD10C,0.1*%D10*\
        X0Y0D02*X500000D01*Y300000D01*X0D01*Y0D01*M02*";
    let at = [(10, 10), (20, 10), (30, 20), (40, 25), (45, 5)];
    let copper = |pads: &[(i32, i32)]| {
        let mut out = "%FSLAX24Y24*%%MOMM*%%ADD10C,1.6*%D10*".to_owned();
        for (x, y) in pads {
            write!(out, "X{x}0000Y{y}0000D03*").unwrap();
        }
        out + "M02*"
    };
    // `decimals` of them, where a reader expects three.
    let program = |head: &str, decimals: usize, holes: &[(i32, i32)]| {
        let zeros = "0".repeat(decimals);
        let mut out = format!("M48\nMETRIC{head}\nT1C0.8\n%\nT1\n");
        for (x, y) in holes {
            writeln!(out, "X{x}{zeros}Y{y}{zeros}").unwrap();
        }
        out + "M30\n"
    };
    let read = |copper: &str, drill: &str| {
        let files = [("a.GKO", outline), ("a.GTL", copper), ("a.drl", drill)];
        let d = set(&files);
        let first = d.board.as_ref().unwrap().holes[0].position;
        (first, codes(&d).join(" "))
    };
    let right = Point::from_mm(10., 10.);
    let note = "gerber.drill.format-from-artwork".to_owned();
    for head in ["", ",TZ"] {
        let found = read(&copper(&at), &program(head, 2, &at));
        assert_eq!(found, (right, note.clone()), "{head}");
        let found = read(&copper(&at), &program(head, 1, &at));
        assert_eq!(found, (right, note.clone()), "{head}");
    }
    // Declared digits, holes in pads, too few holes and a board without such pads stay as they are.
    let close = Point::from_mm(1., 1.);
    let declared = read(&copper(&at), &program(",TZ,000.000", 2, &at));
    assert_eq!(declared, (close, String::new()));
    let usual = read(&copper(&at), &program(",TZ", 3, &at));
    assert_eq!(usual, (right, String::new()));
    let few = read(&copper(&at), &program(",TZ", 2, &at[..3]));
    assert_eq!(few, (close, String::new()));
    let other = [(12, 9), (22, 9), (32, 19), (42, 24)];
    let bare = read(&copper(&other), &program(",TZ", 2, &at));
    assert_eq!(bare, (close, String::new()));
}

/// GX8-7, GT-DRILL-2.6
#[test]
fn declared_zeros_without_digits_are_checked_against_the_artwork() {
    let outline = "%TF.FileFunction,Profile,NP*%%FSLAX24Y24*%%MOMM*%%ADD10C,0.1*%D10*\
        X0Y0D02*X500000D01*Y300000D01*X0D01*Y0D01*M02*";
    let program = |zeros: &str, hole: &str| {
        format!("M48\nMETRIC,{zeros}\nT1C0.8\n%\nT1\n{hole}\nX0Y0\nM30\n")
    };
    // Four decimals; the usual three are 10 times too large.
    for (zeros, hole) in [("LZ", "X0100000Y0100000"), ("TZ", "X100000Y100000")] {
        let d = set(&[("a.GKO", outline), ("a.drl", &program(zeros, hole))]);
        let b = d.board.as_ref().unwrap();
        assert_eq!(b.holes[0].position, Point::from_mm(10., 10.), "{zeros}");
        assert_eq!(codes(&d), ["gerber.drill.format-from-artwork"], "{zeros}");
    }
    // The usual digits are no news, and declared ones are not touched.
    let d = set(&[
        ("a.GKO", outline),
        ("a.drl", &program("TZ", "X10000Y10000")),
    ]);
    assert!(d.diagnostics.is_empty(), "{:?}", d.diagnostics);
    let program = program("LZ,000.000", "X0100000Y0100000");
    let d = set(&[("a.GKO", outline), ("a.drl", &program)]);
    assert!(d.diagnostics.is_empty(), "{:?}", d.diagnostics);
    // Alone, the file reads as before.
    let holes = excellon::read("METRIC,TZ\nT1C0.8\nX100000Y100000\nM30\n").holes;
    assert_eq!(holes[0].start, Point::from_mm(100., 100.));
}

/// GX8-11, GT-DRILL-5.1
#[test]
fn plating_words_of_a_name() {
    for (name, plated) in [
        ("amp-NON-PTH.drl", Some(false)),
        ("amp Non Plated.drl", Some(false)),
        ("amp_NonPlatedHoles.drl", Some(false)),
        ("amp-not-plated.drl", Some(false)),
        ("amp-NPTH.drl", Some(false)),
        ("amp-PTH.drl", Some(true)),
        ("amp-RoundHoles-Plated.drl", Some(true)),
        ("amp_PlatedHoles.drl", Some(true)),
        ("amp-PTH-NPTH.drl", None),
        ("canon-amp.drl", None),
    ] {
        assert_eq!(identify(name, D), FileKind::Drill { plated }, "{name}");
    }
}

/// GX8-10, GT-LAYER-1.4
#[test]
fn a_placement_list_makes_no_holes() {
    let list = "Designator Footprint X Y\nT1 SOT23-C1 10 20\nX1 crystal 1.0 2.0 TOP\n\
        Y1 Res 3.0 4.0\n";
    let d = set(&[("top.gbr", F), ("place.txt", list)]);
    assert_eq!(codes(&d), ["gerber.layers.unknown-file"]);
    let b = d.board.unwrap();
    assert!(b.holes.is_empty(), "{:?}", b.holes);
}

/// GX8-13, GT-LAYER-3.3
#[test]
fn a_project_name_does_not_beat_the_extension() {
    for (name, layer) in [
        ("low-margin.GTL", Layer::TOP_COPPER),
        ("low-margin.GBL", Layer::BOTTOM_COPPER),
        ("multi-user-2.GTL", Layer::TOP_COPPER),
        ("led-outline.cmp", Layer::TOP_COPPER),
        ("led-outline.sol", Layer::BOTTOM_COPPER),
        ("led-profile.G2", Layer::Copper(2)),
        // KiCad's own files keep their layer.
        ("led-Margin.gbr", Layer::Mechanical(0)),
        ("led-User_2.gbr", Layer::Mechanical(2)),
        ("led-outline.gm1", Layer::BoardOutline),
        ("led-outline.gbr", Layer::BoardOutline),
        // Three words (GX8-1).
        ("solder_mask_top.gbr", Layer::SolderMask(Side::Top)),
    ] {
        assert_eq!(identify(name, F), FileKind::Gerber(Some(layer)), "{name}");
    }
}

/// GX8-18, GT-DRILL-6.1
#[test]
fn a_drill_pair_may_be_written_from_the_bottom() {
    let text = format!(";#@! TF.FileFunction,Plated,4,3,Blind\n{D}");
    let b = set(&[
        ("a.GTL", F),
        ("a.G1", F),
        ("a.G2", F),
        ("a.GBL", F),
        ("a.drl", &text),
    ])
    .board
    .unwrap();
    let span = LayerSpan {
        from: Layer::Copper(2),
        to: Layer::BOTTOM_COPPER,
    };
    assert_eq!(b.holes[0].span, Some(span));
    let far = excellon::read(";#@! TF.FileFunction,Plated,3,66,Blind\nM30\n");
    assert_eq!(far.layers, Some((3, 66)));
}

/// GX8-15, GT-LAYER-1.3
#[test]
fn commands_joined_in_one_percent_block_are_gerber() {
    let joined = "%INTOP*FSLAX24Y24*MOMM*%\n%ADD10C,1*%\nD10*\nX0Y0D03*\nM02*\n";
    let lines = "%\nFSLAX24Y24*\nMOMM*\n%\n%ADD10C,1*%\nD10*\nX0Y0D03*\nM02*\n";
    let split = "%F\nSLAX24Y24*M\r\nOMM*%%A\nMDisc*1,1,2,0,0*%%ADD10Disc*%D10*X0Y0D03*M02*";
    for text in [joined, lines, split] {
        assert_eq!(gerber::read(text).items.len(), 1);
        let b = set(&[("a.gtl", text)]).board.unwrap();
        assert_eq!(b.graphics.len(), 1, "{text}");
    }
    let prose = "50% MOMM and FSLA are names, 20% not\n";
    assert_eq!(identify("a.txt", prose), FileKind::Unknown);
}

/// GX8-19, GT-DRILL-7.2
#[test]
fn obround_flashes_of_a_gerber_drill_file_are_slots() {
    let file = |body: &str| {
        format!(
            "%TF.FileFunction,Plated,1,2,PTH*%%FSLAX24Y24*%%MOMM*%%ADD10O,1X2*%%ADD11O,3X1*%\
             %ADD12R,1X1*%%ADD13O,1X1*%D10*{body}M02*"
        )
    };
    let read = |body: &str| set(&[("a-drl.gbr", &file(body))]);
    let d = read("X100000Y0D03*D11*X200000Y0D03*%LR45*%X300000Y0D03*%LR0*%D13*X0Y0D03*");
    assert!(d.diagnostics.is_empty(), "{:?}", d.diagnostics);
    let b = d.board.unwrap();
    assert!(b.graphics.is_empty(), "{:?}", b.graphics);
    let slots: Vec<_> = b
        .holes
        .iter()
        .map(|h| {
            let near = |v: i64| (v + 5) / 10 * 10;
            (
                h.position.x,
                near(h.drill.diameter),
                h.drill.slot_length.map(near),
                h.drill.slot_rotation.rem_euclid(180.).round() as i64,
            )
        })
        .collect();
    assert_eq!(
        slots,
        [
            (10_000_000, 1_000_000, Some(2_000_000), 90),
            (20_000_000, 1_000_000, Some(3_000_000), 0),
            (30_000_000, 1_000_000, Some(3_000_000), 45),
            (0, 1_000_000, None, 0),
        ]
    );
    // What is no hole is kept as artwork, and one warning counts it.
    let d = read("D12*X0Y0D03*X100000Y0D03*");
    assert_eq!(codes(&d), ["gerber.drill.unsupported"]);
    assert!(d.diagnostics[0].message.contains("2 drawing(s)"));
    assert_eq!(d.board.unwrap().graphics.len(), 2);
}

fn profile(body: &str) -> Design {
    let text =
        format!("%TF.FileFunction,Profile,NP*%%FSLAX24Y24*%%MOMM*%%ADD10C,0.1*%D10*{body}M02*");
    set(&[("a.GKO", &text)])
}

/// GT-LAYER-7.1: two boards of a panel that share an edge are two outlines when each is
/// drawn whole.
#[test]
fn a_panel_without_a_gap_has_two_outlines() {
    let left = "X0Y0D02*X200000D01*Y300000D01*X0D01*Y0D01*";
    let twice = format!("{left}X200000Y0D02*X400000D01*Y300000D01*X200000D01*Y0D01*");
    // With notes far beside it that do not close, neither board covers half the drawing.
    let notes = format!("{twice}X0Y-20000D02*X400000D01*X0Y-60000D02*Y-10000D01*");
    for (body, open) in [(twice, false), (notes, true)] {
        let d = profile(&body);
        let expected: &[&str] = if open {
            &["gerber.layers.open-outline"]
        } else {
            &[]
        };
        assert_eq!(codes(&d), expected, "{body} {:?}", d.diagnostics);
        let b = d.board.unwrap();
        assert!(b.cutouts.is_empty(), "{:?}", b.cutouts);
        let mut boxes: Vec<_> = b
            .outlines
            .iter()
            .map(ecad_model::geometry::Contour::bbox)
            .collect();
        boxes.sort_by_key(|b| b.min.x);
        let sides: Vec<_> = boxes.iter().map(|b| (b.min.x, b.width())).collect();
        assert_eq!(sides, [(0, 20_000_000), (20_000_000, 20_000_000)]);
    }
}

/// GT-LAYER-7.1, 7.3
#[test]
fn drawings_without_an_area_are_no_outline() {
    let d = profile("X0Y0D02*X500000D01*");
    assert_eq!(codes(&d), ["gerber.layers.open-outline"]);
    let outlines = d.board.unwrap().outlines;
    assert!(outlines.is_empty(), "{outlines:?}");
    // Mechanical layer 1 can serve then.
    let line = "%FSLAX24Y24*%%MOMM*%%ADD10C,0.1*%D10*X0Y0D02*X500000D01*M02*";
    let rect =
        "%FSLAX24Y24*%%MOMM*%%ADD10C,0.1*%D10*X0Y0D02*X200000D01*Y300000D01*X0D01*Y0D01*M02*";
    let d = set(&[("a.GKO", line), ("a.GM1", rect)]);
    assert_eq!(d.board.unwrap().outlines.len(), 1);
    // A region without an area beside a good outline is counted (it is drawn all the same).
    let d = profile(
        "X0Y0D02*X200000D01*Y300000D01*X0D01*Y0D01*\
         G36*X300000Y0D02*X350000D01*X400000D01*X300000D01*G37*",
    );
    assert_eq!(codes(&d), ["gerber.layers.flat-outline"]);
    assert_eq!(d.board.unwrap().outlines.len(), 1);
}
