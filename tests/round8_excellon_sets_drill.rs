//! Drill programs: blocks, numbers, tools and program ends that were misread without a word.
use ecad_model::Point;
use gerber_tools::excellon::{self, DrillFile};
use gerber_tools::{FileKind, SourceFile, identify, read_set};

const HEADER: &str = "M48\nMETRIC,TZ\nT1C0.8\nT2C1.0\n%\n";

fn codes(d: &DrillFile) -> Vec<String> {
    d.warnings.iter().map(|w| w.code.to_string()).collect()
}

/// The start of each hole of a program body, and the codes of its warnings.
fn holes(body: &str) -> (Vec<Point>, Vec<String>) {
    let d = excellon::read(&format!("{HEADER}{body}M30\n"));
    (d.holes.iter().map(|h| h.start).collect(), codes(&d))
}

fn mm(points: &[(f64, f64)]) -> Vec<Point> {
    points.iter().map(|&(x, y)| Point::from_mm(x, y)).collect()
}

const UNSUPPORTED: [&str; 1] = ["gerber.drill.unsupported"];

/// GX8-2, GT-DRILL-4.5
#[test]
fn a_counted_pattern_repeat_copies_the_whole_pattern() {
    let pattern = "T1\nM25\nX1.0Y1.0\nX2.0Y1.0\nM01\n";
    let (h, w) = holes(&format!("{pattern}R2M02X10.0Y0\nM08\n"));
    let expected = [
        (1., 1.),
        (2., 1.),
        (11., 1.),
        (12., 1.),
        (21., 1.),
        (22., 1.),
    ];
    assert_eq!(h, mm(&expected));
    assert!(w.is_empty(), "{w:?}");
    // The next copy counts from the last one.
    let (h, _) = holes(&format!("{pattern}R2M02X10.0Y0\nM02X10.0Y0\nM08\n"));
    assert_eq!(h[6..], mm(&[(31., 1.), (32., 1.)]));
    // Without a step nothing is added, and an empty pattern ends at once.
    let (h, w) = holes(&format!("{pattern}M02X10.0Y0\nM02\nM08\n"));
    assert_eq!((h.len(), w.len()), (4, 0));
    let (h, w) = holes("T1\nM25\nM01\nR4000000000M02X10.0Y0\nM08\nX1.0Y1.0\n");
    assert_eq!((h, w.len()), (mm(&[(1., 1.)]), 0));
    // The limit ends a run without end, and other repeat codes are reported.
    let d = excellon::read(&format!("{HEADER}{pattern}R4000000000M02X0.001Y0\nM30\n"));
    assert_eq!(d.holes.len(), excellon::MAX_HOLES);
    assert_eq!(codes(&d), ["gerber.drill.limit"]);
    assert_eq!(
        holes("T1\nX1.0Y1.0\nR2G05X1.0\n"),
        (mm(&[(1., 1.)]), UNSUPPORTED.map(str::to_owned).to_vec())
    );
}

/// GX8-5, GT-DRILL-4.7
#[test]
fn canned_circles_and_step_slots_are_unsupported_not_misplaced() {
    let (h, w) = holes("T1\nX10.0Y10.0G84X5000\nX20.0Y10.0G87X25.0Y10.0Z-1U1\n");
    assert!(h.is_empty(), "{h:?}");
    assert_eq!(w, UNSUPPORTED);
    // The position is that of the block: a later Y keeps its X.
    let (h, _) = holes("T1\nX10.0Y10.0G84X5000\nY12.0\n");
    assert_eq!(h, mm(&[(10., 12.)]));
    // A mode behind the coordinates belongs to the block.
    let (h, w) = holes("T1\nG91\nG00X1.0Y1.0\nX1.0Y1.0G05\nX3.0Y3.0G90\nX5.0Y5.0\n");
    assert_eq!(h, mm(&[(2., 2.), (3., 3.), (5., 5.)]));
    assert!(w.is_empty(), "{w:?}");
}

/// GX8-6, GT-DRILL-3.1
#[test]
fn coordinates_on_a_tool_line_are_drilled() {
    let (h, w) = holes("T1X1.0Y1.0\nX2.0Y1.0\nT2X3.0Y1.0\nX4.0\n");
    assert_eq!(h, mm(&[(1., 1.), (2., 1.), (3., 1.), (4., 1.)]));
    assert!(w.is_empty(), "{w:?}");
    // A tool behind the coordinates is for the next hole, and said so.
    let d = excellon::read(&format!("{HEADER}T1\nX1.0Y1.0T2\nX2.0\nM30\n"));
    let sizes: Vec<_> = d.holes.iter().map(|h| h.diameter).collect();
    assert_eq!(sizes, [800_000, 1_000_000]);
    assert_eq!(codes(&d), UNSUPPORTED);
    // A long line of tools does not nest.
    let line = "X1Y1T1".repeat(100_000);
    excellon::read(&format!("{HEADER}T1{line}\nM30\n"));
}

/// GX8-17, GT-DRILL-3.1
#[test]
fn a_tool_number_may_carry_a_compensation_index() {
    let d = excellon::read(&format!("{HEADER}T0101\nX1.0Y1.0\nT0203\nX2.0Y1.0\nM30\n"));
    let sizes: Vec<_> = d.holes.iter().map(|h| h.diameter).collect();
    assert_eq!(sizes, [800_000, 1_000_000]);
    // A tool with that number comes first.
    let d = excellon::read("M48\nMETRIC\nT10C1.0\nT1001C2.0\n%\nT1001\nX1.0Y1.0\nM30\n");
    assert_eq!(d.holes[0].diameter, 2_000_000);
}

/// GX8-16, GT-DRILL-1.4, 4.5
#[test]
fn blocks_that_are_not_drawn_still_move() {
    let d = excellon::read(&format!(
        "{HEADER}T1\nG00X1.0Y1.0\nM15\nG41G01X5.0Y1.0\nG01X5.0Y5.0\nM16\nM30\n"
    ));
    assert_eq!(d.holes.len(), 1);
    assert_eq!(d.holes[0].start, Point::from_mm(5., 1.));
    assert_eq!(codes(&d), UNSUPPORTED);
    let (h, w) = holes("T1\nM25\nX1.0Y1.0\nM01\nM02X10.0Y0M80\nM02X10.0Y0\nM08\n");
    assert_eq!(h, mm(&[(1., 1.), (21., 1.)]));
    assert_eq!(w, UNSUPPORTED);
    // The X of a dwell is a time.
    let (h, _) = holes("T1\nX1.0Y1.0\nG04X500\nY2.0\n");
    assert_eq!(h, mm(&[(1., 1.), (1., 2.)]));
}

/// GX8-16, GT-DRILL-4.3
#[test]
fn a_plunge_without_a_cut_is_a_hole() {
    let (h, w) = holes("T1\nG00X1.0Y1.0\nM15\nM16\nG05\nX3.0Y1.0\n");
    assert_eq!(h, mm(&[(1., 1.), (3., 1.)]));
    assert!(w.is_empty(), "{w:?}");
    // With a cut it is only the start of the slot.
    let (h, _) = holes("T1\nG00X1.0Y1.0\nM15\nG01X2.0Y1.0\nM16\nM15\nM16\n");
    assert_eq!(h.len(), 1);
}

/// GX8-14, GT-DRILL-3.3, 2.7
#[test]
fn bad_diameters_and_numbers_are_reported() {
    let tool = |c: &str| {
        excellon::read(&format!(
            "M48\nMETRIC,TZ\nT1{c}\n%\nT1\nX1.0Y2.0\nX2.0Y2.0\nM30\n"
        ))
    };
    let d = tool("C0,8");
    assert_eq!((d.holes[0].diameter, d.warnings.len()), (800_000, 0));
    for c in ["C0.0", "C", "C0.8.1"] {
        let d = tool(c);
        assert_eq!(codes(&d), ["gerber.drill.tool-diameter"], "{c}");
        assert_eq!(d.warnings[0].count, 2);
        assert_eq!(d.holes.len(), 2);
    }
    // GX8-10: wider than any drill.
    let d = tool("C1000");
    assert_eq!(codes(&d), ["gerber.drill.tool-diameter"]);
    assert!(d.holes.is_empty(), "{:?}", d.holes);
    let d = excellon::read("METRIC\nT1C1000\nX1.0Y1.0\nR4000000000X1.0\nM30\n");
    assert_eq!(d.warnings[0].count, 4_000_000_001);
    // An unused tool says nothing.
    let d = excellon::read("M48\nMETRIC\nT0C0\nT1C1.0\n%\nT1\nX1.0Y1.0\nM30\n");
    assert!(d.warnings.is_empty(), "{:?}", d.warnings);
    for block in ["X1.0.5Y2.0", "X1,5Y2,5", "XY2.0", "X1-5Y2.0", "R2X1.0.0"] {
        let (h, w) = holes(&format!("T1\n{block}\nX3.0Y3.0\n"));
        assert_eq!(h, mm(&[(3., 3.)]), "{block}");
        assert_eq!(w, ["gerber.drill.bad-number"], "{block}");
    }
}

/// GX8-9, GT-DRILL-1.1
#[test]
fn carriage_returns_end_lines() {
    let text = format!("{HEADER}T1\nX1.0Y1.0\nX2.0Y1.0\nM30\n");
    let expected = excellon::read(&text);
    assert_eq!(expected.holes.len(), 2);
    for text in [
        text.replace('\n', "\r"),
        text.replace('\n', "\r\n"),
        text.replacen('\n', "\r\n", 3).replace("%\n", "%\r"),
    ] {
        assert_eq!(excellon::read(&text), expected);
        let d = read_set(&[SourceFile {
            name: "a.drl",
            text: &text,
        }]);
        assert_eq!(d.board.unwrap().holes.len(), 2);
    }
}

/// GX8-8, GT-LAYER-1.4, GT-DRILL-3.4
#[test]
fn programs_without_a_header_are_drill_files() {
    let text = ";LEADER: 12\n;HEADER:\n;CODE  : ASCII\n;FILE  : b-1-2.drl\n\
        ;T01 Holesize 1. = 10.000000 Tolerance = +0.000000/-0.000000 PLATED MILS Quantity = 1\n\
        ;T02 Holesize 2. = 0.500000 Tolerance = +0.000000/-0.000000 NON_PLATED MM Quantity = 1\n\
        %\nG90\nT01\nX00100000Y00100000\nT02\nX00200000Y00100000\nR2X00100000\nM30\n";
    let d = read_set(&[SourceFile {
        name: "b-1-2.drl",
        text,
    }]);
    let b = d.board.unwrap();
    let got: Vec<_> = b
        .holes
        .iter()
        .map(|h| (h.drill.diameter, h.drill.plated))
        .collect();
    assert_eq!(got[..2], [(254_000, true), (500_000, false)]);
    assert_eq!(got.len(), 4);
    let codes: Vec<_> = d.diagnostics.iter().map(|d| d.code.as_str()).collect();
    assert!(!codes.contains(&"gerber.drill.undefined-tool"), "{codes:?}");
    assert!(!codes.contains(&"gerber.drill.no-tools"), "{codes:?}");
    let drill = FileKind::Drill { plated: None };
    for text in [
        "%\nG90\nM72\nT01\nX001Y001\nM30\n",
        "T1\nX1.0 Y2.0\nM30\n",
        "METRIC\nT1C0.8\nX1.0Y1.0\nM30\n",
        "INCH,LZ,00.0000\n%\nM30\n",
        "T1 C0.8 F200\nT1\nX1Y1\n",
        "T01F00S00C0.3000\r\nT1\r\nX1Y1",
    ] {
        assert_eq!(identify("a.drl", text), drill, "{text}");
    }
}

/// GX8-10, GT-LAYER-1.4
#[test]
fn text_is_no_drill_program() {
    for text in [
        "Notes\nInches are used for all sizes\n",
        "Metric, all sizes in mm\n%\n",
        "Metric\nTolerances: 0.1\n",
        "Designator Footprint X Y\nT1 SOT23-C1 10 20\nX1 crystal 1.0 2.0 TOP\n",
        "T1 C1 10 20\nX1 C2 10 20\n",
        "T1 TO92 C\nX1Y1\n",
        // A list of parts, and a milling program.
        "T1\nX1\nY1\n",
        "G21\nG90\nT1\nG0 X1 Y2\n",
        "T1\nG0 X1 Y2 Z3\n",
        "",
    ] {
        assert_eq!(identify("a.txt", text), FileKind::Unknown, "{text}");
    }
}

/// CX8-4, GT-DRILL-1.2
#[test]
fn a_program_without_its_end_is_reported() {
    let body = "T1\nX1.0Y1.0\n";
    for end in ["M30\n", "M00\n", "M30X0Y0\n", "N9 m30"] {
        let d = excellon::read(&format!("{HEADER}{body}{end}"));
        assert!(d.warnings.is_empty(), "{end}: {:?}", d.warnings);
    }
    let d = excellon::read(&format!("{HEADER}{body}"));
    assert_eq!(codes(&d), ["gerber.drill.no-end"]);
    assert_eq!(d.holes.len(), 1);
    // Nothing is missing from nothing.
    for text in ["", "\n\n", "; made by hand\n"] {
        let d = excellon::read(text);
        assert!(d.warnings.is_empty(), "{:?}", d.warnings);
    }
}
