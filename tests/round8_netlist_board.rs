//! Which copper a netlist names (specs/NETLIST.md, GT-NET-1 to GT-NET-7).

use ecad_model::{Board, Point, Severity, layer::Layer};
use gerber_tools::{SourceFile, read_set};
use std::fmt::Write as _;
use std::time::{Duration, Instant};

const U: &str = "P  UNITS CUST 1\n";
const TOP: Layer = Layer::TOP_COPPER;
const BOTTOM: Layer = Layer::BOTTOM_COPPER;
const DRL: &str = "M48\nMETRIC,TZ\n;TYPE=PLATED\nT1C0.800\n%\nT1\nX10.0Y10.0\nX20.0Y10.0\nM30\n";
const LANDS: &str = "%ADD10C,1.6*%D10*X10000000Y10000000D03*X20000000Y10000000D03*";
/// A pour with a clearance of 0.25 mm around the first hole, and no lands.
const PLANE: &str = "%ADD10C,1.3*%G36*X0Y0D02*X30000000Y0D01*X30000000Y20000000D01*\
    X0Y20000000D01*X0Y0D01*G37*%LPC*%D10*X10000000Y10000000D03*%LPD*%";

fn cu(n: u8, side: &str, body: &str) -> String {
    format!("%TF.FileFunction,Copper,L{n},{side}*%%FSLAX46Y46*%%MOMM*%{body}M02*")
}

/// The board of a set, and its netlist diagnostics.
fn set(files: &[(&str, &str)]) -> (Board, Vec<(Severity, String)>) {
    let files: Vec<SourceFile> = files
        .iter()
        .map(|(name, text)| SourceFile { name, text })
        .collect();
    let d = read_set(&files);
    let messages = d
        .diagnostics
        .iter()
        .filter(|d| d.code.starts_with("gerber.netlist."))
        .map(|d| (d.severity, format!("{} {}", d.code, d.message)))
        .collect();
    (d.board.unwrap(), messages)
}

fn nets(b: &Board, l: Layer) -> Vec<Option<&str>> {
    b.graphics
        .iter()
        .filter(|g| g.layer == l && !g.clear)
        .map(|g| g.net.map(|n| b.nets[n].name.as_str()))
        .collect()
}

fn smd(net: &str, x: i32, y: i32) -> String {
    format!("327{net:<17}R1    -1          A01X{x:+07}Y{y:+07}X0600Y0600R000 S0\n")
}

/// Two header pins, `SIG` and `GND`; `field` is the hole and the access side.
fn pins(field: &str) -> String {
    let mut t = U.to_owned();
    for (net, x) in [("SIG", 10_000), ("GND", 20_000)] {
        writeln!(
            t,
            "317{net:<17}J1    -1    {field}X{x:+07}Y+010000X1600Y1600R000 S0"
        )
        .unwrap();
    }
    t
}

/// GN8-1
#[test]
fn a_hole_does_not_reach_over_the_clearance_of_an_inner_plane() {
    let (top, inner, bottom) = (
        cu(1, "Top", LANDS),
        cu(2, "Inr", PLANE),
        cu(4, "Bot", LANDS),
    );
    // Also without a hole size in the record: the drilled hole has one.
    for field in [
        "D0800PA00",
        "D0000PA00",
        "D0800PA01",
        "      A00",
        "D0800 A00",
    ] {
        let (b, d) = set(&[
            ("b-F_Cu.gbr", &top),
            ("b-In1_Cu.gbr", &inner),
            ("b-B_Cu.gbr", &bottom),
            ("b-PTH.drl", DRL),
            ("b.ipc", &pins(field)),
        ]);
        assert!(d.is_empty(), "{field}: {d:#?}");
        let both = [Some("SIG"), Some("GND")];
        assert_eq!(nets(&b, TOP), both, "{field}");
        assert_eq!(nets(&b, Layer::Copper(1)), [Some("GND")], "{field}");
        assert_eq!(nets(&b, BOTTOM), both, "{field}");
    }
}

/// GN8-1
#[test]
fn a_hole_does_not_reach_an_inner_trace_beside_it() {
    let outer = cu(
        1,
        "Top",
        "%ADD10C,1.7*%D10*X10000000Y10000000D03*X20000000Y10000000D03*",
    );
    let bottom = outer.replace("L1,Top", "L3,Bot");
    let inner = cu(
        2,
        "Inr",
        "%ADD10C,1.7*%%ADD11C,0.2*%D10*X20000000Y10000000D03*D11*X0Y9150000D02*\
         X20000000Y9150000D01*X20000000Y10000000D01*",
    );
    let (b, d) = set(&[
        ("b-F_Cu.gbr", &outer),
        ("b-In1_Cu.gbr", &inner),
        ("b-B_Cu.gbr", &bottom),
        ("b-PTH.drl", DRL),
        ("b.ipc", &pins("D0800PA00")),
    ]);
    assert!(d.is_empty(), "{d:#?}");
    assert_eq!(nets(&b, Layer::Copper(1)), [Some("GND"); 3]);
    assert_eq!(nets(&b, TOP), [Some("SIG"), Some("GND")]);
}

/// GN8-1: the same on an outer layer whose land was removed.
#[test]
fn a_hole_with_a_land_on_one_side_does_not_reach_copper_on_the_other() {
    let (b, d) = set(&[
        ("b-F_Cu.gbr", &cu(1, "Top", LANDS)),
        ("b-B_Cu.gbr", &cu(2, "Bot", PLANE)),
        ("b-PTH.drl", DRL),
        ("b.ipc", &pins("D0800PA00")),
    ]);
    assert!(d.is_empty(), "{d:#?}");
    assert_eq!(nets(&b, BOTTOM), [Some("GND")]);
    assert_eq!(nets(&b, TOP), [Some("SIG"), Some("GND")]);
}

/// The land counts where the hole is on no copper: here a ring wider than its hole.
#[test]
fn a_ring_around_the_hole_is_still_found_on_the_outer_layers() {
    let ring = "%ADD10C,0.2*%D10*G75*X10600000Y10000000D02*G03*X10600000Y10000000I-600000J0D01*";
    let (b, d) = set(&[
        ("b-F_Cu.gbr", &cu(1, "Top", ring)),
        (
            "b.ipc",
            &format!(
                "{U}317SIG              J1    -1    D0800PA00X+010000Y+010000X1600Y1600R000 S0\n"
            ),
        ),
    ]);
    assert!(nets(&b, TOP).iter().all(|n| *n == Some("SIG")), "{d:#?}");
}

/// GN8-7
#[test]
fn a_plated_hole_probed_from_one_side_names_all_layers_it_reaches() {
    let lands = [cu(1, "Top", LANDS), cu(4, "Bot", LANDS)];
    let inner = cu(2, "Inr", PLANE);
    let both = [Some("SIG"), Some("GND")];
    for access in ["A01", "A02", "A04"] {
        let t = pins(&format!("D0800P{access}"));
        let mut files = vec![
            ("b-F_Cu.gbr", lands[0].as_str()),
            ("b-In1_Cu.gbr", &inner),
            ("b-B_Cu.gbr", &lands[1]),
            ("b.ipc", &t),
        ];
        // Without a drill file only the side of the probe is known, which 2 may mean by the
        // back or by the second layer.
        let (b, d) = set(&files);
        assert!(!d.iter().any(|d| d.1.contains(".short")), "{d:#?}");
        let probed = if access == "A01" { TOP } else { BOTTOM };
        assert_eq!(nets(&b, probed), both, "{access} {d:#?}");
        files.push(("b-PTH.drl", DRL));
        let (b, d) = set(&files);
        assert!(d.is_empty(), "{access} {d:#?}");
        assert_eq!(nets(&b, TOP), both, "{access}");
        assert_eq!(nets(&b, BOTTOM), both, "{access}");
        assert_eq!(nets(&b, Layer::Copper(1)), [Some("GND")], "{access}");
    }
}

/// GN8-7: older blind vias are written as `317` with access 1.
#[test]
fn a_blind_hole_names_only_the_layers_it_reaches() {
    let land = "%ADD10C,0.6*%D10*X10000000Y10000000D03*";
    let blind = "M48\n; #@! TF.FileFunction,Plated,1,2,Blind\nMETRIC,TZ\nT1C0.300\n%\nT1\n\
        X10.0Y10.0\nM30\n";
    let t = format!("{U}317SIG              VIA   -     D0300PA01X+010000Y+010000X0600Y0600\n");
    let files = [
        ("b-F_Cu.gbr", cu(1, "Top", land)),
        ("b-In1_Cu.gbr", cu(2, "Inr", land)),
        ("b-In2_Cu.gbr", cu(3, "Inr", land)),
        ("b-B_Cu.gbr", cu(4, "Bot", land)),
        ("b-L1-L2.drl", blind.to_owned()),
        ("b.ipc", t),
    ];
    let files: Vec<(&str, &str)> = files.iter().map(|(n, t)| (*n, t.as_str())).collect();
    let (b, d) = set(&files);
    assert!(b.holes[0].span.is_some());
    for (layer, net) in [
        (TOP, Some("SIG")),
        (Layer::Copper(1), Some("SIG")),
        (Layer::Copper(2), None),
        (BOTTOM, None),
    ] {
        assert_eq!(nets(&b, layer), [net], "{layer:?} {d:#?}");
    }
}

/// GN8-9
#[test]
fn a_land_with_an_unplated_hole_has_its_net() {
    let bottom = cu(1, "Bot", LANDS);
    for access in ["A00", "A02"] {
        let (b, d) = set(&[
            ("b.gbl", &bottom),
            ("b.ipc", &pins(&format!("D0800U{access}"))),
        ]);
        assert!(d.is_empty(), "{access} {d:#?}");
        assert_eq!(nets(&b, BOTTOM), [Some("SIG"), Some("GND")], "{access}");
    }
    // The hole joins nothing: a pour on the other side, clear of the hole but not of the size of
    // the land, stays as it is, and lands on both sides are two islands.
    let bottom = cu(2, "Bot", LANDS);
    let drill = DRL.replace("PLATED", "NON_PLATED");
    let (b, d) = set(&[
        (
            "b-F_Cu.gbr",
            &cu(
                1,
                "Top",
                &PLANE.replace("D10*", "D10*X20000000Y10000000D03*"),
            ),
        ),
        ("b-B_Cu.gbr", &bottom),
        ("b-NPTH.drl", &drill),
        ("b.ipc", &pins("D0800UA00")),
    ]);
    assert!(d.is_empty(), "{d:#?}");
    assert_eq!(nets(&b, TOP), [None]);
    assert_eq!(nets(&b, BOTTOM), [Some("SIG"), Some("GND")]);
    let (b, d) = set(&[
        ("b-F_Cu.gbr", &cu(1, "Top", LANDS)),
        ("b-B_Cu.gbr", &bottom),
        ("b-NPTH.drl", &drill),
        ("b.ipc", &pins("D0800UA00")),
    ]);
    assert!(d[0].1.starts_with("gerber.netlist.open"), "{d:#?}");
    assert_eq!(nets(&b, TOP), [Some("SIG"), Some("GND")]);
    // A bare hole and a tooling hole name nothing.
    let bare = pins("D0800UA00").replace("X1600Y1600", "X0800Y0800");
    let tooling = pins("D0800UA00").replace("\n317", "\n367");
    for t in [bare, tooling] {
        let (b, _) = set(&[("b-F_Cu.gbr", &cu(1, "Top", LANDS)), ("b.ipc", &t)]);
        assert_eq!(nets(&b, TOP), [None, None]);
    }
}

const POUR: &str = "%ADD10C,0.6*%%ADD11C,0.3*%G36*X0Y0D02*X30000000Y0D01*X30000000Y20000000D01*\
    X0Y20000000D01*X0Y0D01*G37*";
/// Cuts the pour at x = 15 mm.
const CUT: &str = "%LPC*%D11*X15000000Y-1000000D02*Y21000000D01*%LPD*%";

/// GN8-3
#[test]
fn a_speck_of_copper_does_not_take_the_net_of_a_pour() {
    let letter = "%LPC*%D11*G75*X10500000Y10000000D02*G03*X10500000Y10000000I-500000J0D01*%LPD*%";
    let strokes = "%LPC*%D11*X10000000Y10000000D02*X12000000D01*Y12000000D01*X10000000D01*\
        Y10000000D01*%LPD*%";
    let t = format!("{U}{}", smd("GND", 1000, 1000));
    for clear in [letter, strokes] {
        let (b, d) = set(&[
            ("b-F_Cu.gbr", &cu(1, "Top", &format!("{POUR}{clear}"))),
            ("b.ipc", &t),
        ]);
        assert!(d.is_empty(), "{d:#?}");
        assert_eq!(nets(&b, TOP), [Some("GND")]);
    }
}

/// GN8-3
#[test]
fn parts_of_an_object_that_disagree_are_reported() {
    // Two named halves.
    let top = cu(1, "Top", &format!("{POUR}{CUT}"));
    let t = format!("{U}{}{}", smd("GND", 1000, 1000), smd("VCC", 29_000, 1000));
    let (b, d) = set(&[("b-F_Cu.gbr", &top), ("b.ipc", &t)]);
    assert_eq!(nets(&b, TOP), [None]);
    assert_eq!(d.len(), 1, "{d:#?}");
    assert_eq!(d[0].0, Severity::Warning);
    assert!(d[0].1.starts_with("gerber.netlist.split"), "{d:#?}");
    assert!(d[0].1.contains("GND | VCC"), "{d:#?}");
    // Half a pour that is on a pad without a point: the pour keeps the net it has, the pad gets
    // none, and that is said.
    let top = cu(1, "Top", &format!("{POUR}{CUT}D10*X29000000Y1000000D03*"));
    let t = format!("{U}{}", smd("GND", 1000, 1000));
    let (b, d) = set(&[("b-F_Cu.gbr", &top), ("b.ipc", &t)]);
    let split = |d: &[(Severity, String)]| {
        d.iter()
            .any(|d| d.0 == Severity::Info && d.1.starts_with("gerber.netlist.split"))
    };
    assert!(split(&d), "{d:#?}");
    assert_eq!(nets(&b, TOP), [Some("GND"), None]);
    // A trace cut in two whose other end is on a pad without a point gets none.
    let trace = "%ADD10C,0.6*%%ADD11C,0.3*%D10*X1000000Y1000000D03*X29000000Y1000000D03*D11*\
        X1000000Y1000000D02*X29000000D01*";
    let (b, d) = set(&[
        ("b-F_Cu.gbr", &cu(1, "Top", &format!("{trace}{CUT}"))),
        ("b.ipc", &t),
    ]);
    assert!(split(&d), "{d:#?}");
    assert_eq!(nets(&b, TOP), [Some("GND"), None, None]);
}

/// GN8-4: a file of 120 bytes, whose objects take 16 million pixels each.
#[test]
fn stacked_large_objects_do_not_run_for_days() {
    let top = cu(
        1,
        "Top",
        "%ADD10R,40X40*%%SRX1000Y1000I0.00001J0.00001*%D10*X20000000Y0D03*%SR*%",
    );
    let t = format!("{U}{}", smd("G", 20_000, 0));
    let start = Instant::now();
    let (b, d) = set(&[("b-F_Cu.gbr", &top), ("b.ipc", &t)]);
    // Two days without a bound.
    assert!(start.elapsed() < Duration::from_mins(5));
    assert_eq!(b.graphics.len(), 1_000_000);
    assert!(
        d.iter()
            .any(|d| d.0 == Severity::Warning && d.1.starts_with("gerber.netlist.limit")),
        "{d:#?}"
    );
}

/// GN8-8
#[test]
fn a_few_points_do_not_prove_a_shift() {
    let pads = [(1, 1), (5, 1), (9, 4), (9, 7)];
    let mut top = String::from("%ADD10C,0.6*%D10*");
    for (x, y) in pads {
        write!(top, "X{x}000000Y{y}000000D03*").unwrap();
    }
    let top = cu(1, "Top", &top);
    let read = |points: &[(i32, i32)]| {
        let mut t = U.to_owned();
        for (k, (x, y)) in points.iter().enumerate() {
            t += &smd(&format!("N{k}"), x * 1000, y * 1000);
        }
        let (b, d) = set(&[("b-F_Cu.gbr", &top), ("b.ipc", &t)]);
        let codes: Vec<String> = d.iter().map(|d| d.1.clone()).collect();
        (nets(&b, TOP).iter().flatten().count(), codes.join("\n"))
    };
    // One point, two that agree, and the same pad three times.
    for points in [
        &[(25, 30)][..],
        &[(25, 30), (28, 70)],
        &[(31, 31), (35, 31)],
        &[(31, 31), (31, 31), (35, 31)],
    ] {
        let (named, d) = read(points);
        assert_eq!(named, 0, "{d}");
        assert!(d.contains("gerber.netlist.misaligned"), "{d}");
        assert!(d.contains("too few agree on a shift"), "{d}");
    }
    // Three pads agree.
    let (named, d) = read(&[(31, 31), (35, 31), (39, 34)]);
    assert_eq!(named, 3, "{d}");
    assert!(d.contains("gerber.netlist.aligned"), "{d}");
    assert!(d.contains("on 3 pads or holes"), "{d}");
    // A mirrored netlist needs four.
    let mirrored: Vec<(i32, i32)> = pads.iter().map(|(x, y)| (40 - x, *y)).collect();
    assert_eq!(read(&mirrored[..3]).0, 0);
    let (named, d) = read(&mirrored);
    assert_eq!(named, 4, "{d}");
    assert!(d.contains("mirrored in X"), "{d}");
}

/// GN8-10
#[test]
fn each_netlist_is_lined_up_by_itself() {
    let mut top = String::from("%ADD10C,0.6*%D10*");
    let (mut one, mut two) = (U.to_owned(), U.to_owned());
    for i in 0..6 {
        let (x, y) = (1000 + i * 1300 + i * i * 170, 1000 + i * 900);
        // The pads of the second file are elsewhere, so that it fits in one place only.
        let (u, v) = (2000 + i * 1100 + i * i * 230, 20_000 + i * 700);
        write!(top, "X{x}000Y{y}000D03*X{u}000Y{v}000D03*").unwrap();
        one += &smd(&format!("A{i}"), x, y);
        two += &smd(&format!("B{i}"), u + 50_000, v + 50_000);
    }
    two += "389BOARD_EDGE        X0100 X50000Y50000 X60000 Y80000 X50000 Y50000\n";
    let top = cu(1, "Top", &top);
    let (b, d) = set(&[("b-F_Cu.gbr", &top), ("b.ipc", &one), ("c.ipc", &two)]);
    let aligned: Vec<_> = d.iter().filter(|d| d.1.contains(".aligned")).collect();
    assert_eq!(aligned.len(), 1, "{d:#?}");
    assert!(aligned[0].1.starts_with("gerber.netlist.aligned c.ipc:"));
    assert!(!d.iter().any(|d| d.1.contains(".unplaced")), "{d:#?}");
    let names = nets(&b, TOP);
    for i in 0..6 {
        assert_eq!(names[2 * i], Some(format!("A{i}").as_str()));
        assert_eq!(names[2 * i + 1], Some(format!("B{i}").as_str()));
    }
    // The outline moves with its own file.
    assert_eq!(b.outlines[0].bbox().min, Point::from_mm(0.0, 0.0));
}

/// GN8-12
#[test]
fn a_conductor_without_a_layer_names_no_copper() {
    let two = "%ADD10C,0.6*%D10*X1000000Y1000000D03*X5000000Y1000000D03*";
    let top = cu(1, "Top", two);
    for layer in ["   ", "L00"] {
        let t = format!(
            "{U}378GND            {layer} X0200 X1000Y1000 X5000\n{}",
            smd("A", 1000, 1000)
        );
        let (b, d) = set(&[
            ("b-F_Cu.gbr", &top),
            ("b-B_Cu.gbr", &cu(2, "Bot", two)),
            ("b.ipc", &t),
        ]);
        assert_eq!(nets(&b, TOP), [Some("A"), None], "{d:#?}");
        assert_eq!(d.len(), 1, "{d:#?}");
        assert!(d[0].1.starts_with("gerber.netlist.bad-record"), "{d:#?}");
        // A board of one layer leaves no doubt.
        let (b, d) = set(&[
            ("b-F_Cu.gbr", &top),
            ("b.ipc", &t.replace("327A ", "327GND")),
        ]);
        assert_eq!(nets(&b, TOP), [Some("GND"), Some("GND")], "{d:#?}");
    }
}

/// GN8-13
#[test]
fn a_board_edge_that_does_not_close_is_reported() {
    let top = cu(1, "Top", "%ADD10C,0.6*%D10*X1000000Y1000000D03*");
    let t = format!(
        "{U}389BOARD_EDGE        X0100 X0Y0 X9000 Y9000 X0\n{}",
        smd("A", 1000, 1000)
    );
    let (b, d) = set(&[("b-F_Cu.gbr", &top), ("b.ipc", &t)]);
    assert!(b.outlines.is_empty(), "{:?}", b.outlines);
    assert_eq!(d.len(), 1, "{d:#?}");
    assert_eq!(d[0].0, Severity::Warning);
    assert!(d[0].1.starts_with("gerber.netlist.outline"), "{d:#?}");
}
