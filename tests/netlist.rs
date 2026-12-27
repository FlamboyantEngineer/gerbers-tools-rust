//! IPC-D-356 netlists: reading, and giving their nets to the copper of a Gerber set.
//!
//! `tests/ipc356` holds a synthetic two-layer board written by hand from the Gerber, Excellon
//! and IPC-D-356A specifications (no CAD export): a signal that changes layer through a via,
//! a ground pour drawn dark and then cleared around a pad of another net, a net whose name is
//! longer than the 14-character field (an `NNAME` alias), and a pad on no net.

use ecad_model::Board;
use ecad_model::geometry::Shape;
use ecad_model::layer::Layer;
use gerber_tools::ipc356::{self, Units};
use gerber_tools::{SetOptions, SourceFile, group_files, open_group_with, read_group, read_set};
use std::fmt::Write as _;

/// The design of a group in memory, and the records of its netlists.
fn read_with_points(files: &[SourceFile<'_>]) -> (ecad_model::Design, Vec<ipc356::TestPoint>) {
    let paths: Vec<&str> = files.iter().map(|f| f.name).collect();
    let groups = group_files(&paths, &mut |_: &str| Ok(None));
    let find = |path: &str| files.iter().find(|f| f.name == path);
    let mut source = |path: &str| Ok(find(path).map(|f| f.text.into()));
    let set = open_group_with(&groups[0], &mut source, &SetOptions::default()).unwrap();
    let netlists = set.netlist.into_iter().flat_map(|n| n.netlists);
    let points = netlists.flat_map(|n| n.netlist.points).collect();
    (set.design, points)
}

const DIR: &str = "tests/ipc356";
const LONG: &str = "NET_LONG_NAME_EXCEEDING_14";

fn file(name: &str) -> String {
    std::fs::read_to_string(format!("{DIR}/{name}")).unwrap()
}

/// The board's three files plus `netlist` as `board.ipc`.
fn board_with(netlist: &str) -> (Board, Vec<String>) {
    let top = file("board-F_Cu.gbr");
    let bottom = file("board-B_Cu.gbr");
    let drill = file("board-PTH.drl");
    let d = read_set(&[
        SourceFile {
            name: "board-F_Cu.gbr",
            text: &top,
        },
        SourceFile {
            name: "board-B_Cu.gbr",
            text: &bottom,
        },
        SourceFile {
            name: "board-PTH.drl",
            text: &drill,
        },
        SourceFile {
            name: "board.ipc",
            text: netlist,
        },
    ]);
    let codes = d
        .diagnostics
        .iter()
        .map(|d| format!("{} {}", d.code, d.message))
        .collect();
    (d.board.unwrap(), codes)
}

/// The net name of the copper item drawn on `layer` whose shape contains `at` (mm), topmost.
fn net_at(board: &Board, layer: Layer, x: f64, y: f64) -> Option<String> {
    let p = ecad_model::Point::from_mm(x, y);
    let g = board
        .graphics
        .iter()
        .rev()
        .find(|g| {
            g.layer == layer
                && !g.clear
                && match &g.shape {
                    Shape::Circle { center, radius } => center.distance(p) <= *radius as f64,
                    Shape::Line { start, end } => {
                        let b = g.shape.bbox();
                        let w = g.stroke.width / 2;
                        p.x >= b.min.x - w
                            && p.x <= b.max.x + w
                            && p.y >= b.min.y - w
                            && p.y <= b.max.y + w
                            && (start.x == end.x || start.y == end.y)
                    }
                    other => {
                        let b = other.bbox();
                        p.x >= b.min.x && p.x <= b.max.x && p.y >= b.min.y && p.y <= b.max.y
                    }
                }
        })
        .unwrap_or_else(|| panic!("no copper at ({x}, {y}) on {layer:?}"));
    g.net.map(|n| board.nets[n].name.clone())
}

fn check_nets(b: &Board) {
    let top = Layer::TOP_COPPER;
    let bot = Layer::BOTTOM_COPPER;
    // The signal: top pad, top track, via on both sides, bottom track, bottom pad.
    for (layer, x, y) in [
        (top, 10.0, 10.0),
        (top, 15.0, 10.0),
        (top, 20.0, 10.0),
        (bot, 20.0, 10.0),
        (bot, 25.0, 10.0),
        (bot, 30.0, 10.0),
    ] {
        assert_eq!(net_at(b, layer, x, y).as_deref(), Some("SIG_A"), "{x},{y}");
    }
    // The pour and both connector pads on both sides.
    for (layer, x, y) in [
        (top, 2.0, 22.0),
        (top, 5.0, 25.0),
        (top, 35.0, 25.0),
        (bot, 5.0, 25.0),
        (bot, 35.0, 25.0),
    ] {
        assert_eq!(net_at(b, layer, x, y).as_deref(), Some("GND"), "{x},{y}");
    }
    // The pad inside the pour's clearance, its track and the test pad: the aliased long name.
    for (x, y) in [(20.0, 25.0), (20.0, 32.0), (20.0, 35.0)] {
        assert_eq!(net_at(b, top, x, y).as_deref(), Some(LONG), "{x},{y}");
    }
    // `N/C` is no net.
    assert_eq!(net_at(b, top, 35.0, 5.0), None);
    assert!(b.nets.iter().all(|n| n.name != "N/C"));
    // Clear items never get a net.
    assert!(
        b.graphics
            .iter()
            .filter(|g| g.clear)
            .all(|g| g.net.is_none())
    );
}

#[test]
fn netlist_reads_from_the_fixed_columns() {
    let n = ipc356::read(&file("board.ipc"));
    assert_eq!(n.units, Units::Millimetre);
    assert!(n.warnings.is_empty(), "{:?}", n.warnings);
    assert_eq!(n.points.len(), 8);
    let via = &n.points[1];
    assert_eq!(via.kind, 317);
    assert_eq!(via.refdes, "VIA");
    assert_eq!(via.pin, "");
    assert!(via.midpoint);
    assert!(via.is_through());
    assert_eq!(via.hole.unwrap().diameter, 300_000);
    assert_eq!(via.hole.unwrap().plated, Some(true));
    assert_eq!(via.position, ecad_model::Point::from_mm(20.0, 10.0));
    assert_eq!(via.size, (600_000, 600_000));
    assert_eq!(via.mask, Some(3));
    let r2 = &n.points[2];
    assert_eq!((r2.refdes.as_str(), r2.pin.as_str()), ("R2", "1"));
    assert_eq!(r2.access, Some(2));
    assert!(!r2.is_through());
    assert_eq!(n.points[5].net.as_deref(), Some(LONG));
    assert_eq!(n.points[7].net, None);
    assert_eq!(n.nets(), ["SIG_A", "GND", LONG]);
    // Conductor: modal coordinates, one path.
    let c = &n.conductors[0];
    assert_eq!((c.layer, c.width), (1, 200_000));
    assert_eq!(c.paths.len(), 1);
    assert_eq!(c.paths[0].len(), 5);
    assert_eq!(c.paths[0][2], ecad_model::Point::from_mm(40.0, 30.0));
    // Outline: `*` starts a path, the `089` continuation goes on with it.
    let o = &n.outlines[0];
    assert_eq!(o.kind, "BOARD_EDGE");
    assert_eq!(o.paths.len(), 2);
    assert_eq!(o.paths[1].len(), 4);
    assert_eq!(
        *o.paths[1].last().unwrap(),
        ecad_model::Point::from_mm(-2.0, -2.0)
    );
}

#[test]
fn continuation_can_supply_first_path_and_terminator_stops_parameters() {
    let ipc = "P  UNITS SI\nP  NNAME1 Signal\n\
        378NNAME1         L01 X0200\n\
        078                  X1000Y2000 X3000\n\
        389BOARD_EDGE        X0100\n\
        089                  X0Y0 X3000 Y4000 X0 Y0\n\
        999\nP  NNAME1 Other\nP  UNITS CUST 0\n\
        327OTHER            U1    -1          A01X+001000Y+001000\n";
    let n = ipc356::read(ipc);
    assert!(n.warnings.is_empty(), "{:?}", n.warnings);
    assert_eq!(n.nets(), ["Signal"]);
    assert_eq!(n.points.len(), 0);
    let p = ecad_model::Point::from_mm;
    assert_eq!(n.conductors[0].paths[0], [p(1., 2.), p(3., 2.)]);
    assert_eq!(n.outlines[0].paths[0].len(), 5);
    assert!(!ipc356::is_netlist(
        "999\n327OTHER            U1    -1          A01X+001000Y+001000\n"
    ));
}

#[test]
fn units_and_unknown_records() {
    let inch = "P  UNITS CUST 0\n\
                327NET1            R1    -1          A01X+010000Y-005000X0100Y0050R090 S0\n\
                123whatever\n999\n";
    let n = ipc356::read(inch);
    assert_eq!(n.units, Units::Inch);
    let p = &n.points[0];
    assert_eq!(p.position, ecad_model::Point::new(25_400_000, -12_700_000));
    assert_eq!(p.size, (254_000, 127_000));
    assert!((p.rotation - 90.0).abs() < 1e-9);
    assert!(
        n.warnings
            .iter()
            .any(|w| w.code == "gerber.netlist.unknown-record")
    );
    // No UNITS record: inches, with a note.
    let n =
        ipc356::read("317GND              J1    -1    D0320PA00X+001000Y+001000X0600Y R000 S0\n");
    assert_eq!(n.units, Units::Inch);
    assert_eq!(n.points[0].size, (1_524_000, 1_524_000));
    assert!(n.warnings.iter().any(|w| w.code == "gerber.netlist.units"));
    // CUST 2: radians.
    let n = ipc356::read(
        "P  UNITS CUST 2\n327A               R1    -1          A01X+000000Y+000000X0010Y0010R003 S0\n",
    );
    assert!((n.points[0].rotation - 3f64.to_degrees()).abs() < 1e-9);
}

#[test]
fn identification() {
    assert_eq!(
        gerber_tools::identify("board.ipc", &file("board.ipc")),
        gerber_tools::FileKind::Netlist
    );
    assert!(!ipc356::is_netlist(&file("board-F_Cu.gbr")));
    assert!(!ipc356::is_netlist(&file("board-PTH.drl")));
    assert!(!ipc356::is_netlist("Hello\n317 world\n"));
    for code in ["307", "007"] {
        let text = format!(
            "P  UNITS CUST 0\n{code}SIG              VIA        MD0120PA01X+020000Y+020000               S0L01L02\n999\n"
        );
        assert_eq!(
            gerber_tools::identify("vias.ipc", &text),
            gerber_tools::FileKind::Netlist
        );
        assert_eq!(ipc356::read(&text).points[0].span, Some((1, 2)));
    }
    assert!(!ipc356::is_netlist("917 unrelated\n"));
}

#[test]
fn a_clearance_separates_the_two_ends_of_a_single_trace() {
    let ipc = "P  UNITS CUST 1\n\
        327LEFT             R1    -1          A01X+001000Y+001000X0600Y0600R000 S0\n\
        327RIGHT            R1    -2          A01X+005000Y+001000X0600Y0600R000 S0\n999\n";
    let drawing = "%FSLAX33Y33*%%MOMM*%%ADD10C,0.6*%%ADD11C,0.2*%\
        D10*X1000Y1000D03*X5000Y1000D03*D11*X1000Y1000D02*X5000D01*\
        %LPC*%D10*X3000Y1000D03*%LPD*%";
    let read = |body: &str| {
        read_set(&[
            SourceFile {
                name: "b.gtl",
                text: body,
            },
            SourceFile {
                name: "b.ipc",
                text: ipc,
            },
        ])
    };
    let d = read(&format!("{drawing}M02*"));
    // Its net cannot be told, which is said once.
    let codes: Vec<&str> = d.diagnostics.iter().map(|d| d.code.as_ref()).collect();
    assert_eq!(codes, ["gerber.netlist.split"], "{:?}", d.diagnostics);
    let b = d.board.unwrap();
    let net = |i: usize| b.graphics[i].net.map(|n| b.nets[n].name.as_str());
    assert_eq!(net(0), Some("LEFT"));
    assert_eq!(net(1), Some("RIGHT"));
    assert_eq!(net(2), None); // The trace itself belongs to both.
    assert_eq!(net(3), None);

    // Drawing a bridge across the gap after the clear really does short the nets.
    let d = read(&format!("{drawing}D11*X2500Y1000D02*X3500D01*M02*"));
    assert!(
        d.diagnostics
            .iter()
            .any(|d| d.code == "gerber.netlist.short")
    );
}

#[test]
fn a_subpixel_diagonal_trace_is_continuous_but_unrelated_corners_do_not_join() {
    let ipc = "P  UNITS CUST 1\n\
        327SIG              R1    -1          A01X+001000Y+001000X0200Y0200R000 S0\n999\n";
    let top = "%FSLAX33Y33*%%MOMM*%%ADD10C,0.2*%%ADD11C,0.005*%\
        D10*X1000Y1000D03*X2000Y2000D03*D11*X1000Y1000D02*X2000Y2000D01*M02*";
    let read = |text: &str| {
        read_set(&[
            SourceFile {
                name: "b.gtl",
                text,
            },
            SourceFile {
                name: "b.ipc",
                text: ipc,
            },
        ])
        .board
        .unwrap()
    };
    let b = read(top);
    let sig = b.net_by_name("SIG").unwrap();
    assert!(b.graphics.iter().all(|g| g.net == Some(sig)));

    // Each 8 um square covers one pixel. The occupied pixels touch only
    // at a corner and there is no trace across the physical 2 um gap.
    let b = read("%FSLAX33Y33*%%MOMM*%%ADD10R,0.008X0.008*%D10*X1000Y1000D03*X1010Y1010D03*M02*");
    assert_eq!(b.graphics[0].net, Some(sig));
    assert_eq!(b.graphics[1].net, None);
}

#[test]
fn erased_x2_copper_does_not_seed_later_artwork() {
    let ipc = "P  UNITS CUST 1\n\
        327NEW              R1    -1          A01X+001000Y+001000X0600Y0600R000 S0\n999\n";
    let top = "%FSLAX33Y33*%%MOMM*%%ADD10C,0.6*%D10*\
        %TO.N,OLD*%X1000Y1000D03*%TD*%%LPC*%D03*%LPD*%D03*M02*";
    let d = read_set(&[
        SourceFile {
            name: "b.gtl",
            text: top,
        },
        SourceFile {
            name: "b.ipc",
            text: ipc,
        },
    ]);
    assert!(d.diagnostics.is_empty(), "{:?}", d.diagnostics);
    let b = d.board.unwrap();
    assert_eq!(b.graphics[2].net, b.net_by_name("NEW"));
}

#[test]
fn shifted_board_edges_use_the_measured_translation() {
    let ipc = "P  UNITS CUST 1\n\
        327SIG              R1    -1          A01X+011018Y+011026X0600Y0600R000 S0\n\
        327SIG              R1    -2          A01X+012018Y+011026X0600Y0600R000 S0\n\
        327SIG              R2    -1          A01X+011018Y+012526X0600Y0600R000 S0\n\
        389BOARD_EDGE        X0100 X10018Y10026 X13018 Y13026 X10018 Y10026\n999\n";
    let d = read_set(&[
        SourceFile {
            name: "b.gtl",
            text: "%FSLAX33Y33*%%MOMM*%%ADD10C,0.6*%D10*X1000Y1000D03*X2000Y1000D03*\
                X1000Y2500D03*M02*",
        },
        SourceFile {
            name: "b.ipc",
            text: ipc,
        },
    ]);
    let b = d.board.unwrap();
    let bounds = b.outlines[0].bbox();
    assert_eq!(bounds.min, ecad_model::Point::ZERO);
    assert_eq!(bounds.max, ecad_model::Point::from_mm(3.0, 3.0));
}

#[test]
fn nets_follow_copper_through_vias_and_clearances() {
    let (b, diags) = board_with(&file("board.ipc"));
    check_nets(&b);
    assert!(
        !diags.iter().any(|d| d.contains("netlist.short")
            || d.contains("netlist.open")
            || d.contains("netlist.unplaced")
            || d.contains("netlist.misaligned")),
        "{diags:#?}"
    );
    // No profile layer: the outline comes from the netlist's BOARD_EDGE.
    assert_eq!(b.outlines.len(), 1);
    assert!(diags.iter().any(|d| d.contains("gerber.netlist.outline")));
}

#[test]
fn without_a_netlist_nothing_changes() {
    let (b, _) = board_with("");
    assert!(b.nets.is_empty(), "{:?}", b.nets);
    assert!(b.graphics.iter().all(|g| g.net.is_none()));
}

/// Rewrites the X/Y position fields of the test records (columns 42–57) and the coordinates
/// of conductor and outline records.
fn moved(text: &str, f: impl Fn(i64, i64) -> (i64, i64)) -> String {
    text.lines()
        .map(|l| {
            if l.starts_with("317") || l.starts_with("327") {
                let x: i64 = l[42..49].parse().unwrap();
                let y: i64 = l[50..57].parse().unwrap();
                let (x, y) = f(x, y);
                format!("{}X{x:+07}Y{y:+07}{}", &l[..41], &l[57..])
            } else if l.starts_with("378") || l.starts_with("389") || l.starts_with("089") {
                // Leave conductors and outlines out of moved netlists.
                String::new()
            } else {
                l.to_owned()
            }
        })
        .filter(|l| !l.is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}

#[test]
fn a_shifted_or_mirrored_netlist_is_lined_up() {
    type Move = fn(i64, i64) -> (i64, i64);
    let text = file("board.ipc");
    let moves: [(&str, Move); 3] = [
        ("shift", |x, y| (x + 100_000, y - 50_000)),
        ("mirror y", |x, y| (x - 3_000, -y)),
        ("mirror x", |x, y| (-x, y + 7_500)),
    ];
    for (name, f) in moves {
        let (b, diags) = board_with(&moved(&text, f));
        check_nets(&b);
        if name == "shift" {
            assert!(
                diags.iter().any(|d| d.contains("(-100.000, 50.000) mm")),
                "{diags:#?}"
            );
        }
        assert!(
            diags.iter().any(|d| d.contains("gerber.netlist.aligned")),
            "{name}: {diags:#?}"
        );
    }
}

#[test]
fn a_netlist_that_disagrees_with_the_copper_is_reported() {
    // R2-1 on another net: the signal's copper now touches two nets.
    let text = file("board.ipc").replace("327SIG_A            R2", "327SIG_B            R2");
    let (b, diags) = board_with(&text);
    assert!(
        diags
            .iter()
            .any(|d| d.contains("gerber.netlist.short") && d.contains("SIG_A + SIG_B")),
        "{diags:#?}"
    );
    assert_eq!(net_at(&b, Layer::TOP_COPPER, 15.0, 10.0), None);
    assert_eq!(
        net_at(&b, Layer::TOP_COPPER, 5.0, 25.0).as_deref(),
        Some("GND")
    );
    // A point off the copper (TP1-1 moved).
    let text = file("board.ipc").replace("X+020000Y+035000", "X+038000Y+015000");
    let (_, diags) = board_with(&text);
    assert!(
        diags
            .iter()
            .any(|d| d.contains("gerber.netlist.unplaced") && d.contains("1 of 7")),
        "{diags:#?}"
    );
}

#[test]
fn a_round_land_keeps_its_radius() {
    // KiCad writes round lands with Y size 0 ("round pads have y = 0"). TP1-1 as a round
    // 1 mm land whose point is 0.1 mm off the copper still finds it.
    let text = file("board.ipc").replace(
        "A01X+020000Y+035000X1000Y1000",
        "A01X+020000Y+035600X1000Y0000",
    );
    assert_eq!(ipc356::read(&text).points[6].size, (1_000_000, 0));
    let (b, diags) = board_with(&text);
    assert_eq!(
        net_at(&b, Layer::TOP_COPPER, 20.0, 35.0).as_deref(),
        Some(LONG),
        "{diags:#?}"
    );
    assert!(
        !diags.iter().any(|d| d.contains("netlist.unplaced")),
        "{diags:#?}"
    );
}

/// G7-3: the size of a test point does not make it reach copper across the board.
#[test]
fn a_far_point_with_a_huge_land_is_not_placed() {
    let top = "%FSLAX46Y46*%%MOMM*%%TF.FileFunction,Copper,L1,Top*%%ADD10C,0.5*%D10*\
        X0Y0D03*X39000000Y0D03*X39000000Y39000000D03*M02*";
    let mut netlist = String::from("P  UNITS CUST 1\n");
    for (net, x, y) in [
        ("N0", 0, 0),
        ("N1", 19_000, 20_000),
        ("N2", 39_000, 0),
        ("N3", 20_000, 21_000),
        ("N4", 39_000, 39_000),
    ] {
        writeln!(
            netlist,
            "327{net:<17}R1    -1          A01X{x:+07}Y{y:+07}X9999999Y9999999R000 S0"
        )
        .unwrap();
    }
    netlist.push_str("999\n");
    let d = read_set(&[
        SourceFile {
            name: "b-F_Cu.gbr",
            text: top,
        },
        SourceFile {
            name: "b.ipc",
            text: &netlist,
        },
    ]);
    let message = |code: &str| {
        d.diagnostics
            .iter()
            .find(|x| x.code == code)
            .map(|x| x.message.clone())
    };
    assert_eq!(message("gerber.netlist.short"), None);
    let unplaced = message("gerber.netlist.unplaced").unwrap();
    assert!(unplaced.contains("2 of 5"), "{unplaced}");
    let b = d.board.unwrap();
    assert_eq!(
        net_at(&b, Layer::TOP_COPPER, 0.0, 0.0).as_deref(),
        Some("N0")
    );
}

/// A four-layer copper file: `L<n>` with the given body (flashes and tracks, in mm × 10⁶).
fn copper(n: u8, body: &str) -> String {
    let side = match n {
        1 => "Top",
        4 => "Bot",
        _ => "Inr",
    };
    format!(
        "%FSLAX46Y46*%\n%MOMM*%\n%TF.FileFunction,Copper,L{n},{side}*%\n%ADD10C,1.5*%\n\
         %ADD11C,0.6*%\n%ADD12C,0.2*%\nD10*\nX25400000Y25400000D03*\n{body}M02*\n"
    )
}

#[test]
fn kicad_blind_and_buried_vias_get_their_nets_on_every_layer_they_span() {
    let text = file("kicad-blind-buried.ipc");
    let n = ipc356::read(&text);
    assert!(n.warnings.is_empty(), "{:?}", n.warnings);
    let spans: Vec<_> = n.points.iter().map(|p| (p.kind, p.span)).collect();
    assert_eq!(
        spans,
        [
            (317, None),
            (307, Some((1, 2))),
            (27, None),
            (307, Some((2, 3)))
        ]
    );
    assert_eq!(n.nets(), ["GND", "SIG", "BUR"]);

    // SIG: blind via L1-L2 at (50.8, 50.8) with a track on L2. BUR: buried via L2-L3 at
    // (76.2, 50.8) with a track on L2 and one on L3. No drill file, so only the netlist
    // can carry the nets inward.
    let layers = [
        copper(1, "D11*\nX50800000Y50800000D03*\n"),
        copper(
            2,
            "D11*\nX50800000Y50800000D03*\nX76200000Y50800000D03*\nD12*\n\
             X50800000Y50800000D02*\nX50800000Y60000000D01*\n\
             X76200000Y50800000D02*\nX76200000Y60000000D01*\n",
        ),
        copper(
            3,
            "D11*\nX76200000Y50800000D03*\nD12*\nX76200000Y50800000D02*\nX80000000Y50800000D01*\n",
        ),
        copper(4, ""),
    ];
    let names = ["b-L1.gbr", "b-L2.gbr", "b-L3.gbr", "b-L4.gbr"];
    let mut files: Vec<SourceFile> = names
        .iter()
        .zip(&layers)
        .map(|(name, text)| SourceFile { name, text })
        .collect();
    files.push(SourceFile {
        name: "b.ipc",
        text: &text,
    });
    let d = read_set(&files);
    let codes: Vec<String> = d.diagnostics.iter().map(|d| format!("{d:?}")).collect();
    let b = d.board.unwrap();
    assert_eq!(b.copper_layer_count, 4);
    let net = |layer, x, y| net_at(&b, layer, x, y);
    assert_eq!(
        net(Layer::Copper(1), 50.8, 58.0).as_deref(),
        Some("SIG"),
        "{codes:#?}"
    );
    assert_eq!(
        net(Layer::Copper(1), 76.2, 58.0).as_deref(),
        Some("BUR"),
        "{codes:#?}"
    );
    assert_eq!(
        net(Layer::Copper(2), 79.0, 50.8).as_deref(),
        Some("BUR"),
        "{codes:#?}"
    );
    assert_eq!(net(Layer::TOP_COPPER, 50.8, 50.8).as_deref(), Some("SIG"));
    assert_eq!(
        net(Layer::BOTTOM_COPPER, 25.4, 25.4).as_deref(),
        Some("GND")
    );
}

#[test]
fn x2_nets_are_kept_and_agree() {
    // The same top copper with X2 net attributes on the R1 pad: the netlist agrees.
    let top = file("board-F_Cu.gbr").replace(
        "D10*\nX10000000Y10000000D03*",
        "D10*\n%TO.N,SIG_A*%\nX10000000Y10000000D03*\n%TD*%",
    );
    let bottom = file("board-B_Cu.gbr");
    let drill = file("board-PTH.drl");
    let ipc = file("board.ipc");
    let d = read_set(&[
        SourceFile {
            name: "board-F_Cu.gbr",
            text: &top,
        },
        SourceFile {
            name: "board-B_Cu.gbr",
            text: &bottom,
        },
        SourceFile {
            name: "board-PTH.drl",
            text: &drill,
        },
        SourceFile {
            name: "board.ipc",
            text: &ipc,
        },
    ]);
    assert!(
        !d.diagnostics
            .iter()
            .any(|d| d.code == "gerber.netlist.short"),
        "{:#?}",
        d.diagnostics
    );
    check_nets(d.board.as_ref().unwrap());
    assert_eq!(
        d.board
            .unwrap()
            .nets
            .iter()
            .filter(|n| n.name == "SIG_A")
            .count(),
        1
    );
}

#[test]
fn netlists_join_their_board_when_grouped() {
    let paths: Vec<String> = [
        "fab/board-F_Cu.gbr",
        "fab/board-B_Cu.gbr",
        "fab/board-PTH.drl",
        "fab/board.d356",
        "alt/Project.GTL",
        "alt/Project.GBL",
        "alt/Project.ipc",
        "alt/Other Name.IPC",
        "lone/thing.ipc",
    ]
    .iter()
    .map(|s| (*s).to_owned())
    .collect();
    let groups = group_files(&paths, &mut |_: &str| Ok(None));
    let docs = |dir: &str| {
        groups
            .iter()
            .filter(|g| g.path.starts_with(dir))
            .map(|g| g.documents.clone())
            .collect::<Vec<_>>()
    };
    let fab = docs("fab/");
    assert_eq!(fab.len(), 1);
    assert!(fab[0].contains(&"fab/board.d356".to_owned()));
    // One board in the folder: both netlists join it.
    let alt = docs("alt/");
    assert_eq!(alt.len(), 1, "{alt:?}");
    assert!(alt[0].contains(&"alt/Project.ipc".to_owned()));
    assert_eq!(docs("lone/"), [["lone/thing.ipc"]]);

    // Through a job: the netlist in the job's folder is read with it.
    let paths: Vec<String> = [
        "job/board-job.gbrjob",
        "job/board-F_Cu.gbr",
        "job/board-B_Cu.gbr",
        "job/board-PTH.drl",
        "job/board.ipc",
    ]
    .iter()
    .map(|s| (*s).to_owned())
    .collect();
    let job = r#"{"FilesAttributes":[
        {"Path":"board-F_Cu.gbr","FileFunction":"Copper,L1,Top"},
        {"Path":"board-B_Cu.gbr","FileFunction":"Copper,L2,Bot"}]}"#;
    let groups = group_files(&paths, &mut |_: &str| Ok(Some(job.as_bytes().to_vec())));
    assert_eq!(groups.len(), 1);
    assert!(groups[0].documents.contains(&"job/board.ipc".to_owned()));
    let texts = [
        job.to_owned(),
        file("board-F_Cu.gbr"),
        file("board-B_Cu.gbr"),
        file("board-PTH.drl"),
        file("board.ipc"),
    ];
    let sources: Vec<SourceFile> = paths
        .iter()
        .zip(&texts)
        .map(|(name, text)| SourceFile { name, text })
        .collect();
    let d = read_group(&sources).unwrap();
    check_nets(d.board.as_ref().unwrap());
}

#[test]
fn space_padded_fields_and_long_designators() {
    // Eagle pads numbers with spaces after their letter, writes vias with no pin dash, `+`
    // and `-` pins, and outlines without an aperture.
    let text = "C  written in the style of an Eagle 7 export\n\
P  UNITS CUST 0\n\
P  NNAME1 A_VERY_LONG_NET_NAME_HERE\n\
317GND              VIA         D  24PA00X  12000Y   3400X 396Y 396\n\
327NNAME1           C7    -+          A01X   9700Y  10402X1575Y 630R270\n\
327GND              C7    --          A01X   9700Y  13198X1575Y 630R 90\n\
327VCC              CONNECTOR7-1          A01X   1000Y   2000X 100Y 100R  0\n\
389BOARD_EDGE         X0Y0 X22500 Y15000 X0\n\
089                   Y0\n\
999\n";
    let n = ipc356::read(text);
    assert!(n.warnings.is_empty(), "{:?}", n.warnings);
    let via = &n.points[0];
    assert_eq!(via.refdes, "VIA");
    assert_eq!(via.pin, "");
    assert_eq!(via.hole.unwrap().diameter, 24 * 2540);
    assert!(via.is_through());
    assert_eq!(
        via.position,
        ecad_model::Point::new(12000 * 2540, 3400 * 2540)
    );
    assert_eq!(via.size, (396 * 2540, 396 * 2540));
    let plus = &n.points[1];
    assert_eq!(plus.net.as_deref(), Some("A_VERY_LONG_NET_NAME_HERE"));
    assert_eq!((plus.refdes.as_str(), plus.pin.as_str()), ("C7", "+"));
    assert!((plus.rotation - 270.0).abs() < 1e-9);
    assert_eq!(n.points[2].pin, "-");
    assert!((n.points[2].rotation - 90.0).abs() < 1e-9);
    let long = &n.points[3];
    assert_eq!(
        (long.refdes.as_str(), long.pin.as_str()),
        ("CONNECTOR7", "1")
    );
    assert_eq!(
        long.position,
        ecad_model::Point::new(1000 * 2540, 2000 * 2540)
    );
    let o = &n.outlines[0];
    assert_eq!(o.paths.len(), 1);
    assert_eq!(o.paths[0].len(), 5);
    assert_eq!(o.paths[0][0], ecad_model::Point::ZERO);
    assert_eq!(o.paths[0][4], ecad_model::Point::ZERO);
}

#[test]
fn altium_groups_only_matching_sibling_outputs() {
    let paths = [
        "fab/Gerber/Board_A_Copper_Signal_Top.gbr",
        "fab/Gerber/Board_A_Copper_Signal_Bot.gbr",
        "fab/Gerber/Board_A_Legend_Top.gbr",
        "fab/Gerber/Board_A_Paste_Top_1.gbr",
        "fab/Gerber/Board_A_Soldermask_Bot.gbr",
        "fab/Gerber/Board_A_Profile.gbr",
        "fab/NC Drill/Board_A.TXT",
        "fab/Test Points/Fabrication Testpoint Report for Board_A.ipc",
        "fab/Gerber/B_Copper_Signal_Top.gbr",
        "fab/Gerber/B_Copper_Signal_Bot.gbr",
        "fab/NC Drill/B.TXT",
        "fab/Test Points/Fabrication Testpoint Report for B.ipc",
        "fab/NC Drill/notes.txt",
        "other/NC Drill/Board_A.TXT",
        "other/Test Points/Fabrication Testpoint Report for Board_A.ipc",
    ]
    .map(str::to_owned);
    let groups = group_files(&paths, &mut |_: &str| Ok(None));
    assert_eq!(groups.len(), 3, "{groups:?}");
    for (name, expected) in [("Board_A", &paths[..8]), ("B", &paths[8..12])] {
        let group = groups
            .iter()
            .find(|g| g.name == name && g.path.starts_with("fab/"))
            .unwrap();
        assert_eq!(group.documents.len(), expected.len());
        assert!(expected.iter().all(|p| group.documents.contains(p)));
    }
    assert_eq!(groups[2].documents, paths[14..]);
}

const LAND: &str = "%FSLAX46Y46*%%MOMM*%%ADD10C,1*%D10*X1000000Y1000000D03*M02*";

#[test]
fn altium_embedded_pads_use_physical_access_layers() {
    // A resistor on Mid-Layer 2 can sit directly over a bottom-side pour.
    let files = [
        "A_Copper_Signal_Top.gbr",
        "A_Copper_Signal_1.gbr",
        "A_Copper_Signal_2.gbr",
        "A_Copper_Signal_Bot.gbr",
    ]
    .map(|name| SourceFile { name, text: LAND });
    let mut files = files.to_vec();
    files.push(SourceFile {
        name: "A.ipc",
        text: "P  UNITS CUST 1\n\
327MID1             R1    -1         PA02X 001000Y 001000X0500Y0500\n\
327MID2             R2    -1         PA03X 001000Y 001000X0500Y0500\n\
327GND              J1    -1         PA04X 001000Y 001000X0500Y0500\n999\n",
    });
    let d = read_group(&files).unwrap();
    assert!(d.diagnostics.is_empty(), "{:?}", d.diagnostics);
    let b = d.board.unwrap();
    assert_eq!(b.copper_layer_count, 4);
    for (layer, name) in [
        (Layer::Copper(1), "MID1"),
        (Layer::Copper(2), "MID2"),
        (Layer::BOTTOM_COPPER, "GND"),
    ] {
        assert_eq!(net_at(&b, layer, 1., 1.).as_deref(), Some(name));
    }
    // Older two-side numbering still means bottom on this four-layer stack.
    files.last_mut().unwrap().text =
        "P  UNITS SI\n327BACK             R1    -1          A02X+001000Y+001000\n999\n";
    let b = read_set(&files).board.unwrap();
    assert_eq!(
        net_at(&b, Layer::BOTTOM_COPPER, 1., 1.).as_deref(),
        Some("BACK")
    );
}

#[test]
fn tooling_and_out_of_stack_access_do_not_change_bottom_pad_numbering() {
    let ipc = "P  UNITS SI\n\
        327BACK             R1    -1          A02X+001000Y+001000\n\
        367TOOL             T1    -1          A03X+001000Y+001000\n\
        327OUTSIDE          R2    -1          A99X+001000Y+001000\n\
        378OTHER          L99 X0200 X1000Y1000\n999\n";
    let d = read_set(&[
        SourceFile {
            name: "A.gtl",
            text: LAND,
        },
        SourceFile {
            name: "A.g1",
            text: LAND,
        },
        SourceFile {
            name: "A.g2",
            text: LAND,
        },
        SourceFile {
            name: "A.gbl",
            text: LAND,
        },
        SourceFile {
            name: "A.ipc",
            text: ipc,
        },
    ]);
    let b = d.board.unwrap();
    assert_eq!(b.copper_layer_count, 4);
    assert_eq!(
        net_at(&b, Layer::BOTTOM_COPPER, 1., 1.).as_deref(),
        Some("BACK")
    );
    assert_eq!(net_at(&b, Layer::Copper(1), 1., 1.), None);
    assert!(
        d.diagnostics
            .iter()
            .any(|d| d.code == "gerber.netlist.unplaced")
    );
    assert!(
        !d.diagnostics
            .iter()
            .any(|d| d.code == "gerber.netlist.short")
    );
}

#[test]
fn kicad_short_aliases_keep_pin_and_name() {
    let n = ipc356::read(
        "P  UNITS SI\nP  NNAMEM001Z /Subsheet/Clock_123\n\
327M001Z            U1    -A1         A01X+001000Y-002000X0500Y0500\n999\n",
    );
    assert!(n.warnings.is_empty(), "{:?}", n.warnings);
    assert_eq!(n.units, Units::Millimetre);
    assert_eq!(n.nets(), ["/Subsheet/Clock_123"]);
    let p = &n.points[0];
    assert_eq!((p.refdes.as_str(), p.pin.as_str()), ("U1", "A1"));
    assert_eq!(p.position, ecad_model::Point::from_mm(1., -2.));
}

#[test]
fn kicad_x2_names_need_matching_copper_and_unambiguous_abbreviations() {
    let read = |full: &str, short: &str, extra: &str| {
        let top = LAND
            .replace(
                "D10*",
                &format!("%TF.GenerationSoftware,KiCad,Pcbnew,10*%D10*%TO.N,{full}*%"),
            )
            .replace("M02*", "%TD*%X1000000Y1000000D02*X2000000Y1000000D01*M02*");
        let ipc = format!(
            "P  UNITS CUST 1\n327{short:<17}U1    -1          A01X+001000Y+001000\n{extra}999\n"
        );
        read_with_points(&[
            SourceFile {
                name: "test.gtl",
                text: &top,
            },
            SourceFile {
                name: "test.ipc",
                text: &ipc,
            },
        ])
    };
    for (full, short) in [
        ("Net-(D1-K)", "NET-(D1-K)"),
        ("/main/Power_control1", "POWER_CONTROL1"),
        ("unconnected-(J2-Pin-PadMP)", "PIN-PADMP)#1"),
    ] {
        let (d, points) = read(full, short, "");
        assert_eq!(points.len(), 1);
        assert_eq!(points[0].net.as_deref(), Some(full));
        assert!(d.diagnostics.is_empty(), "{:?}", d.diagnostics);
        let b = d.board.unwrap();
        assert_eq!(b.nets.len(), 1);
        assert_eq!(
            net_at(&b, Layer::TOP_COPPER, 1.8, 1.).as_deref(),
            Some(full)
        );
    }
    // A long KiCad 11 alias can itself be truncated in the parameter field.
    let long = format!("unconnected-{}", "a".repeat(58));
    let (d, points) = read(&long, "M0000", &format!("P  NNAMEM0000 {}\n", &long[12..]));
    assert!(d.diagnostics.is_empty(), "{:?}", d.diagnostics);
    assert_eq!(d.board.unwrap().nets.len(), 1);
    assert_eq!(points[0].net.as_deref(), Some(long.as_str()));
    for suffix in ["#0", "#01", "#+1"] {
        let short = format!("PIN-PADMP){suffix}");
        let (d, points) = read("unconnected-(J2-Pin-PadMP)", &short, "");
        assert_eq!(points[0].net.as_deref(), Some(short.as_str()));
        assert!(
            d.diagnostics
                .iter()
                .any(|d| d.code == "gerber.netlist.short")
        );
    }
    for (d, points) in [
        read("Net-(D1-K)", "OTHER", ""),
        read("/main/Power_control1", "CONTROL1", ""),
        read(
            "Mixed",
            "MIXED",
            "327Mixed            U2    -1          A01X+001000Y+001000\n",
        ),
    ] {
        assert!(
            d.diagnostics
                .iter()
                .any(|d| d.code == "gerber.netlist.short")
        );
        assert!(matches!(
            points[0].net.as_deref(),
            Some("OTHER" | "CONTROL1" | "MIXED")
        ));
        assert_eq!(net_at(&d.board.unwrap(), Layer::TOP_COPPER, 1.8, 1.), None);
    }
}

#[test]
fn kicad_header_on_another_layer_does_not_alias_non_kicad_nets() {
    let top = LAND.replace("D10*", "%TF.GenerationSoftware,KiCad,Pcbnew,10*%D10*%");
    let bottom = LAND.replace("D10*", "%TF.GenerationSoftware,Other*%D10*%TO.N,Mixed*%");
    let ipc = "P  UNITS CUST 1\n327MIXED            J1    -1          A02X+001000Y+001000\n999\n";
    let (d, points) = read_with_points(&[
        SourceFile {
            name: "test.gtl",
            text: &top,
        },
        SourceFile {
            name: "test.gbl",
            text: &bottom,
        },
        SourceFile {
            name: "test.ipc",
            text: ipc,
        },
    ]);
    assert_eq!(points[0].net.as_deref(), Some("MIXED"));
    assert!(
        d.diagnostics
            .iter()
            .any(|d| d.code == "gerber.netlist.short")
    );
}

#[test]
fn plated_slots_join_copper_across_the_stack() {
    let ipc = "P  UNITS CUST 1\n327GND              J1    -1          A01X+001000Y+001000\n999\n";
    for (name, expected) in [("test-PTH.drl", Some("GND")), ("test-NPTH.drl", None)] {
        let d = read_set(&[
            SourceFile {
                name: "test.gtl",
                text: LAND,
            },
            SourceFile {
                name: "test.gbl",
                text: LAND,
            },
            SourceFile {
                name,
                text: "M48\nMETRIC,TZ\nT1C0.3\n%\nT1\nX0.8Y1.0G85X1.2Y1.0\nM30\n",
            },
            SourceFile {
                name: "test.d356",
                text: ipc,
            },
        ]);
        let b = d.board.unwrap();
        assert!(b.holes[0].drill.slot_length.is_some());
        assert_eq!(
            net_at(&b, Layer::BOTTOM_COPPER, 1., 1.).as_deref(),
            expected
        );
    }
}

#[test]
fn hatched_pour_stays_connected_beside_negative_plane() {
    let hatch = "%FSLAX46Y46*%%MOMM*%%ADD10C,0.2*%D10*\
X1000000Y1000000D02*X3000000D01*Y3000000D02*X1000000D01*\
X2000000Y500000D02*Y3500000D01*M02*";
    let d = read_set(&[
        SourceFile {
            name: "test.gtl",
            text: hatch,
        },
        SourceFile {
            name: "test.GP1",
            text: LAND,
        },
        SourceFile {
            name: "test.gbl",
            text: LAND,
        },
        SourceFile {
            name: "test.ipc",
            text: "P  UNITS CUST 1\n\
327GND              J1    -1          A01X+001000Y+001000\n\
327VCC              J2    -1          A03X+001000Y+001000\n999\n",
        },
    ]);
    let b = d.board.unwrap();
    assert_eq!(
        d.diagnostics
            .iter()
            .map(|d| d.code.as_str())
            .collect::<Vec<_>>(),
        ["gerber.netlist.negative-planes"]
    );
    assert_eq!(
        net_at(&b, Layer::TOP_COPPER, 2.5, 3.).as_deref(),
        Some("GND")
    );
    assert_eq!(net_at(&b, Layer::Copper(1), 1., 1.), None);
    assert_eq!(
        net_at(&b, Layer::BOTTOM_COPPER, 1., 1.).as_deref(),
        Some("VCC")
    );
}

/// O6-10: the short message names the same islands, in the same order, on every read.
#[test]
fn the_short_message_is_the_same_on_every_read() {
    use std::fmt::Write as _;
    let mut top = String::from("%FSLAX46Y46*%%MOMM*%%ADD10C,1*%D10*");
    let mut ipc = String::from("P  UNITS CUST 1\n");
    for k in 1..=6 {
        let x = 3 * k;
        write!(top, "X{x}000000Y1000000D03*").unwrap();
        for side in ['A', 'B'] {
            let net = format!("N{k}{side}");
            writeln!(
                ipc,
                "327{net:<17}U{k}    -1          A01X+{:06}Y+001000",
                x * 1000
            )
            .unwrap();
        }
    }
    top.push_str("M02*");
    ipc.push_str("999\n");
    let message = || {
        let d = read_set(&[
            SourceFile {
                name: "test.gtl",
                text: &top,
            },
            SourceFile {
                name: "test.ipc",
                text: &ipc,
            },
        ]);
        d.diagnostics
            .iter()
            .find(|d| d.code == "gerber.netlist.short")
            .unwrap_or_else(|| panic!("{:?}", d.diagnostics))
            .message
            .clone()
    };
    let first = message();
    assert!(first.contains("6 copper island(s)"), "{first}");
    assert!(
        first.ends_with("N1A + N1B; N2A + N2B; N3A + N3B; N4A + N4B; N5A + N5B"),
        "{first}"
    );
    for _ in 0..8 {
        assert_eq!(message(), first);
    }
}
