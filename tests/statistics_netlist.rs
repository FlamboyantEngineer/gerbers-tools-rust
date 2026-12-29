//! What a comparison with a reference netlist covers (`specs/STATISTICS-NETLIST.md`).

use std::fmt::Write as _;

use ecad_model::Layer;
use gerber_tools::odb::{self, JobRead, OdbFile};
use gerber_tools::statistics::netlist::{NetCheck, NetlistCoverage, PointMatch};
use gerber_tools::{NetlistFormat, SetOptions, SetRead, SourceBytes, read_set_with};

const HEAD: &str = "%FSLAX46Y46*%%MOMM*%%ADD10C,1*%%ADD11R,2X1*%D11*";

/// Pads of 2 mm² at these places, millimetres.
fn pads(places: &[(i32, i32)]) -> String {
    let flash = |(x, y): &(i32, i32)| format!("X{x}000000Y{y}000000D03*");
    places.iter().map(flash).collect()
}

fn art(body: &str) -> String {
    format!("{HEAD}{body}M02*")
}

fn netlist(records: &str) -> String {
    format!("P  UNITS CUST 1\n{records}999\n")
}

/// A pad on the top (`A01`) or the bottom (`A02`).
fn smd(net: &str, pin: u8, access: &str, (x, y): (i32, i32)) -> String {
    format!("327{net:<17} J1    -{pin:<4}       {access}X{x:+04}000Y{y:+04}000\n")
}

/// A plated hole of 0.5 mm that is reached from both sides.
fn hole(net: &str, (x, y): (i32, i32)) -> String {
    format!("317{net:<17} VIA   -     D0500PA00X{x:+04}000Y{y:+04}000\n")
}

fn drill(places: &[(i32, i32)]) -> String {
    let mut holes = String::new();
    for (x, y) in places {
        writeln!(holes, "X{x}.0Y{y}.0").unwrap();
    }
    format!("M48\nMETRIC\nT1C0.5\n%\nT1\n{holes}M30\n")
}

fn read(files: &[(&str, String)]) -> SetRead {
    let files: Vec<_> = files
        .iter()
        .map(|(name, text)| SourceBytes {
            name,
            data: text.as_bytes(),
        })
        .collect();
    read_set_with(&files, &SetOptions::default())
}

fn coverage(files: &[(&str, String)]) -> NetlistCoverage {
    read(files).netlist_coverage().unwrap()
}

/// Points, and those that match, do not match and are ambiguous.
fn fit(found: PointMatch) -> [usize; 4] {
    [
        found.points,
        found.matched.count,
        found.unmatched.count,
        found.ambiguous.count,
    ]
}

/// Nets, and the checked, failed and unchecked ones.
fn nets(found: Option<NetCheck>) -> [usize; 4] {
    let found = found.unwrap();
    [
        found.nets,
        found.checked.count,
        found.failed.count,
        found.unchecked.count,
    ]
}

fn codes(found: &NetlistCoverage) -> Vec<&str> {
    let codes = found.notes.iter().map(|n| &*n.code);
    codes
        .map(|c| c.strip_prefix("gerber.statistics.").unwrap())
        .collect()
}

#[track_caller]
fn close(found: Option<f64>, expected: f64) {
    assert!(
        found.is_some_and(|f| (f - expected).abs() < 1e-3),
        "{found:?} is not {expected}"
    );
}

/// GT-STAT-3.1 to 3.6: a short, an open net, a point beside the copper and a good net.
#[test]
fn points_and_nets_are_counted() {
    // Two pads at (5, 5) and (6, 5) touch: a short of A and B. C is on two pads, and D also beside the copper.
    let top = pads(&[(5, 5), (6, 5), (15, 5), (15, 15), (5, 15)]);
    let bottom = pads(&[(25, 5), (25, 15)]);
    let points = [
        smd("A", 1, "A01", (5, 5)),
        smd("B", 2, "A01", (6, 5)),
        smd("C", 3, "A01", (15, 5)),
        smd("C", 4, "A01", (15, 15)),
        smd("D", 5, "A01", (5, 15)),
        smd("D", 6, "A02", (30, 30)),
        smd("E", 7, "A02", (25, 5)),
        smd("N/C", 8, "A02", (25, 15)),
    ];
    let files = [
        ("b-F_Cu.gbr", art(&top)),
        ("b-B_Cu.gbr", art(&bottom)),
        ("b.ipc", netlist(&points.concat())),
    ];
    let found = coverage(&files);
    let source = &found.sources[0];
    assert_eq!(
        (&*source.name, source.format),
        ("b.ipc", NetlistFormat::Ipc356)
    );
    assert_eq!(
        (source.nets, source.pins, source.test_points),
        (5, Some(8), 8)
    );
    let all = found.points.unwrap();
    assert_eq!((fit(all), source.points), ([7, 4, 1, 2], Some(all)));
    close(all.matched.percent, 400.0 / 7.0);
    let [on_top, below] = found.side_points.unwrap();
    assert_eq!((fit(on_top), fit(below)), ([5, 3, 0, 2], [2, 1, 1, 0]));
    close(on_top.matched.percent, 60.0);
    assert_eq!(found.both_side_points.unwrap().matched.percent, None);
    let counts = [
        found.unplaced_points,
        found.shorts,
        found.open_nets,
        found.split_objects,
    ];
    assert_eq!(counts, [Some(1), Some(1), Some(1), Some(0)]);
    // D has a point on no copper, so nobody knows what is there.
    assert_eq!(nets(found.short_check), [5, 4, 2, 1]);
    assert_eq!(nets(found.open_check), [5, 4, 1, 1]);
    close(found.open_check.unwrap().failed.percent, 20.0);
    assert_eq!(codes(&found), ["unchecked-shorts", "unchecked-opens"]);
}

/// GT-STAT-3.7: copper by layer. A pad with a net counts as known where bare copper lies on it.
#[test]
fn copper_is_known_or_not_by_layer() {
    let outline =
        "%FSLAX46Y46*%%MOMM*%%ADD10C,0.1*%D10*X0Y0D02*X40000000D01*Y20000000D01*X0D01*Y0D01*M02*";
    let files = [
        ("b-Edge_Cuts.gbr", outline.to_owned()),
        ("b-F_Cu.gbr", art(&pads(&[(5, 5), (15, 5), (25, 5)]))),
        ("b-B_Cu.gbr", art(&pads(&[(5, 5)]))),
        ("b-PTH.drl", drill(&[(25, 5)])),
        ("b.ipc", netlist(&smd("A", 1, "A01", (5, 5)))),
    ];
    let found = coverage(&files);
    let disc = std::f64::consts::PI / 16.0;
    let [top, bottom] = found.copper[..] else {
        panic!("{:?}", found.copper)
    };
    assert_eq!(
        (top.layer, bottom.layer),
        (Layer::TOP_COPPER, Layer::BOTTOM_COPPER)
    );
    close(top.known_mm2, 2.0);
    close(top.unknown_mm2, 4.0 - disc);
    close(top.known_percent, 200.0 / (6.0 - disc));
    assert_eq!(
        (bottom.known_mm2, bottom.known_percent),
        (Some(0.0), Some(0.0))
    );
    close(bottom.unknown_mm2, 2.0);

    let alone = coverage(&files[..2]);
    assert_eq!(codes(&alone), ["no-netlist"]);
    assert_eq!(
        (alone.points, alone.shorts, alone.sources.len()),
        (None, None, 0)
    );
    close(alone.copper[0].unknown_mm2, 6.0);
}

/// GT-STAT-3.2: each file has its own shift, and the median of what is left.
#[test]
fn registration_is_that_of_each_file() {
    let top = pads(&[(5, 5), (15, 5), (15, 15), (5, 18), (32, 9)]);
    let places = [(5, 5), (15, 5), (15, 15), (5, 18), (32, 9)];
    let moved = |dx: i32, dy: i32| -> String {
        let point = |(i, &(x, y)): (usize, &(i32, i32))| {
            let net = ["A", "B", "C", "D", "E"][i];
            smd(net, 1, "A01", (x + dx, y + dy))
        };
        netlist(&places.iter().enumerate().map(point).collect::<String>())
    };
    let near = moved(0, 0).replace("000Y", "010Y");
    let far = netlist(&smd("A", 1, "A01", (90, 90)));
    let files = [
        ("b-F_Cu.gbr", art(&top)),
        ("a.ipc", near),
        ("b.ipc", moved(100, -50)),
        ("c.ipc", far),
    ];
    let found = coverage(&files);
    let shifts: Vec<_> = found
        .sources
        .iter()
        .map(|s| (s.shift_x_mm, s.shift_y_mm))
        .collect();
    assert_eq!(shifts[0], (Some(0.0), Some(0.0)));
    close(found.sources[0].residual_x_mm, -0.01);
    close(found.sources[0].residual_y_mm, 0.0);
    close(shifts[1].0, -100.0);
    close(shifts[1].1, 50.0);
    close(found.sources[1].residual_x_mm, 0.0);
    assert_eq!(shifts[2], (None, None));
    assert_eq!(found.sources[2].residual_x_mm, None);
    assert_eq!(found.sources[1].mirrored, [false, false]);
    assert_eq!(found.sources[1].points.map(fit), Some([5, 5, 0, 0]));
}

/// GT-STAT-3.3: a hole that is on copper of both sides which no drill joins does not say which it means.
#[test]
fn a_point_on_two_pieces_of_copper_is_ambiguous() {
    let copper = art(&pads(&[(5, 5)]));
    let files = [
        ("b-F_Cu.gbr", copper.clone()),
        ("b-B_Cu.gbr", copper),
        ("b.ipc", netlist(&hole("A", (5, 5)))),
        ("b-PTH.drl", drill(&[(5, 5)])),
    ];
    let undrilled = coverage(&files[..3]);
    assert_eq!(undrilled.both_side_points.map(fit), Some([1, 0, 0, 1]));
    assert_eq!(undrilled.open_nets, Some(1));
    let drilled = coverage(&files);
    assert_eq!(drilled.both_side_points.map(fit), Some([1, 1, 0, 0]));
    assert_eq!(nets(drilled.open_check), [1, 1, 0, 0]);
    assert_eq!(codes(&drilled), [""; 0]);
}

/// GT-STAT-3.5: a net with a hole through a plane that is not followed is unchecked, and one on the surface is checked for
/// shorts.
#[test]
fn copper_that_is_not_followed_leaves_nets_unchecked() {
    let copper = art(&pads(&[(5, 5), (15, 5)]));
    let plane = format!(
        "%TF.FileFunction,Copper,L2,Inr*%%TF.FilePolarity,Negative*%{}",
        art("")
    );
    let points = netlist(&(hole("A", (5, 5)) + &smd("B", 1, "A01", (15, 5))));
    let mut files = vec![
        ("b-F_Cu.gbr", copper.clone()),
        ("b-B_Cu.gbr", copper),
        ("b-PTH.drl", drill(&[(5, 5)])),
        ("b.ipc", points),
        ("b-in.gbr", plane),
    ];
    let found = coverage(&files);
    assert_eq!(nets(found.short_check), [2, 1, 0, 1]);
    assert_eq!((found.shorts, found.open_nets), (Some(0), None));
    assert_eq!(nets(found.open_check), [2, 0, 0, 2]);
    // A layer that a job or another file declares, and that has no file, may hold copper too.
    files.pop();
    files[1].1.insert_str(0, "%TF.FileFunction,Copper,L4,Bot*%");
    let missing = coverage(&files);
    assert_eq!(nets(missing.short_check), [2, 1, 0, 1]);
    assert_eq!(nets(missing.open_check), [2, 1, 0, 1]);
}

const DEMO: [&str; 17] = [
    "matrix/matrix",
    "misc/info",
    "symbols/pad_custom/features",
    "steps/pcb/stephdr",
    "steps/pcb/profile",
    "steps/pcb/eda/data",
    "steps/pcb/layers/core/attrlist",
    "steps/pcb/layers/gnd/features",
    "steps/pcb/layers/top/features",
    "steps/pcb/layers/top/attrlist",
    "steps/pcb/layers/drill/features",
    "steps/pcb/layers/drill/tools",
    "steps/pcb/layers/bot/features",
    "steps/pcb/layers/smb/features",
    "steps/pcb/layers/smt/features",
    "steps/pcb/layers/sst/features",
    "steps/pcb/layers/comp_+_top/components",
];

fn demo(netlist: Option<&str>) -> JobRead {
    demo_with(netlist, |_, data| data)
}

/// The job after `change` had each of its files, by path.
fn demo_with(netlist: Option<&str>, change: impl Fn(&str, String) -> String) -> JobRead {
    let mut files: Vec<(String, Vec<u8>)> = DEMO
        .map(|p| {
            let text = std::fs::read_to_string(format!("tests/odb/demo/{p}")).unwrap();
            (p.to_owned(), change(p, text).into_bytes())
        })
        .into();
    if let Some(text) = netlist {
        files.push(("steps/pcb/netlists/cadnet/netlist".to_owned(), text.into()));
    }
    let files: Vec<_> = files
        .iter()
        .map(|(path, data)| OdbFile { path, data })
        .collect();
    odb::read_files_with("demo", &files, &odb::Options::default()).unwrap()
}

/// GT-STAT-3.1, 3.3, 3.8, GT-ODB-12: the netlist of a job against its lands.
#[test]
fn the_netlist_of_a_job_is_compared_with_its_lands() {
    let text = "H optimize n staggered n\nUNITS=MM\n$0 $NONE$\n$1 SIG\n$2 GND\n#\n#Netlist points\n#\n\
        2 0.002 5.01 5 T 0.6 1 e e\n\
        1 0.002 7.01 5 T 0.6 1 e e\n\
        1 0.15 12.01 5 B e c staggered 0 0 0 v\n\
        1 0.15 2 5 B m c staggered 0 0 0 v\n\
        2 0.002 30 5 D 0.6 1 e e\n\
        0 0.002 30 6 D 0.6 1 e e\n\
        7 0.002 30 6 D 0.6 1 e e\n";
    let read = demo(Some(text));
    let bad: Vec<_> = read
        .design
        .diagnostics
        .iter()
        .filter(|d| d.code.starts_with("odb.netlist"))
        .map(|d| (&*d.code, d.count.unwrap_or(1)))
        .collect();
    assert_eq!(bad, [("odb.netlist.bad-record", 1)]);
    let found = read.netlist_coverage().unwrap();
    let source = &found.sources[0];
    assert_eq!(source.format, NetlistFormat::OdbPlusPlus);
    assert_eq!((source.nets, source.pins, source.test_points), (2, None, 6));
    // The land at (2, 5) is GND in eda/data.
    assert_eq!(fit(found.points.unwrap()), [5, 3, 2, 0]);
    let [top, bottom] = found.side_points.unwrap();
    assert_eq!((fit(top), fit(bottom)), ([2, 2, 0, 0], [1, 0, 1, 0]));
    assert_eq!(found.both_side_points.map(fit), Some([2, 1, 1, 0]));
    close(source.residual_x_mm, -0.01);
    close(source.shift_x_mm, 0.0);
    assert_eq!(found.unplaced_points, Some(1));
    assert_eq!(
        (found.shorts, found.open_nets, found.split_objects),
        (None, None, None)
    );
    assert_eq!(nets(found.short_check), [2, 0, 0, 2]);
    assert_eq!(codes(&found), ["no-pins", "copper-not-followed"]);
    let point = &read.netlist.as_ref().unwrap().netlists[0].netlist.points[3];
    assert_eq!(
        (point.midpoint, &*point.refdes, point.mask),
        (true, "VIA", Some(3))
    );
    assert_eq!(point.hole.unwrap().diameter, 300_000);

    let silent = demo(None);
    assert!(silent.netlist.is_none());
    assert_eq!(codes(&silent.netlist_coverage().unwrap()), ["no-netlist"]);
}

/// GT-STAT-3.7: the copper of a job by its nets, planes too. Holes of copper without a net are still open.
#[test]
fn the_copper_of_a_job_is_split_by_its_nets() {
    let read = demo(None);
    let found = read.netlist_coverage().unwrap();
    let whole = read.statistics().unwrap();
    for (copper, whole) in found.copper.iter().zip(&whole.copper) {
        let sum = copper.known_mm2.unwrap() + copper.unknown_mm2.unwrap();
        close(Some(sum), whole.surface.unwrap().covered_mm2);
    }
    // The custom pad and the arc have no net.
    assert!(
        found.copper[0].unknown_mm2.unwrap() > 0.1,
        "{:?}",
        found.copper
    );
    // No subnet names the negative plane, until one does.
    let share = |read: &JobRead| {
        let plane = read.netlist_coverage().unwrap().copper[1];
        (plane.layer, plane.known_percent)
    };
    assert_eq!(share(&read), (Layer::Copper(1), Some(0.0)));
    let named = demo_with(None, |path, text| match path {
        "steps/pcb/eda/data" => text.replace("PLN S 0 0\nFID C 0 4", "PLN S 0 0\nFID C 1 0"),
        _ => text,
    });
    assert_eq!(share(&named), (Layer::Copper(1), Some(100.0)));
}

/// GT-STAT-3.9: a board without copper, and a netlist without points.
#[test]
fn nothing_to_compare_gives_no_share() {
    let found = coverage(&[("a.ipc", netlist(&smd("N/C", 1, "A01", (5, 5))))]);
    assert_eq!(found.points.unwrap().matched.percent, None);
    assert_eq!((found.shorts, found.open_nets), (None, None));
    assert_eq!(found.sources[0].shift_x_mm, None);
    assert!(SetRead::default().netlist_coverage().is_none());
}

/// GT-ODB-12.3: a netlist with another origin than the layers is lined up, and one that fits nowhere stays.
#[test]
fn the_netlist_of_a_job_is_lined_up() {
    let read = |places: [(f64, f64); 4]| {
        let mut text = "UNITS=MM\n$1 SIG\n$2 GND\n".to_owned();
        for ((x, y), (net, rest)) in places.into_iter().zip([
            (2, "T 0.6 1 e e"),
            (1, "T 0.6 1 e e"),
            (1, "B e c staggered 0 0 0 v"),
            (2, "B e c staggered 0 0 0 v"),
        ]) {
            let radius = if rest.starts_with('B') { 0.15 } else { 0.002 };
            writeln!(text, "{net} {radius} {x} {y} {rest}").unwrap();
        }
        demo(Some(&text))
    };
    let codes = |read: &JobRead| -> Vec<String> {
        let all = read.design.diagnostics.iter().map(|d| d.code.clone());
        all.filter(|code| code.starts_with("odb.netlist")).collect()
    };
    let moved = read([(105.0, 45.0), (107.0, 45.0), (112.0, 45.0), (102.0, 45.0)]);
    let found = moved.netlist_coverage().unwrap();
    assert_eq!(fit(found.points.unwrap()), [4, 4, 0, 0]);
    close(found.sources[0].shift_x_mm, -100.0);
    close(found.sources[0].shift_y_mm, -40.0);
    assert_eq!(codes(&moved), ["odb.netlist.aligned"]);

    let lost = read([(105.0, 45.0), (109.0, 47.0), (131.0, 85.0), (102.0, 15.0)]);
    let found = lost.netlist_coverage().unwrap();
    assert_eq!(fit(found.points.unwrap()), [4, 0, 4, 0]);
    assert_eq!(found.sources[0].shift_x_mm, None);
    assert_eq!(codes(&lost), ["odb.netlist.misaligned"]);
}

/// GT-ODB-12.1: KiCad writes the diameter of a hole in place of its radius.
#[test]
fn the_size_of_a_drilled_point_is_a_radius_but_for_kicad() {
    let text = "UNITS=MM\n$1 SIG\n1 0.3 12 5 B e c staggered 0 0 0 v\n";
    let diameter = |source: &str| {
        let read = demo_with(Some(text), |path, data| match path {
            "misc/info" => data.replace("hand-written test job", source),
            _ => data,
        });
        let point = read.netlist.unwrap().netlists[0].netlist.points[0].hole;
        point.unwrap().diameter
    };
    assert_eq!(diameter("another"), 600_000);
    assert_eq!(diameter("KiCad EDA"), 300_000);
}

/// GT-ODB-12.2: a point can be at the hole of a pad or anywhere on its copper, and not only in its middle.
#[test]
fn a_point_is_found_on_the_copper_and_at_the_hole() {
    // The hole of the pad at (2, 5) is 0.2 mm beside its middle, and the pad at (7, 5) is 0.6 by 1 mm.
    let text = "UNITS=MM\n$1 SIG\n$2 GND\n\
        2 0.15 2.2 5 B e e\n\
        1 0.002 7.1 5.4 T 0.6 1 e e\n\
        1 0.002 7.4 5 T 0.6 1 e e\n\
        2 0.002 5 5 T 0.6 1 e e\n";
    let read = demo_with(Some(text), |path, data| match path {
        "steps/pcb/layers/drill/features" => data.replace("P 2 5 0 P 2 0", "P 2.2 5 0 P 2 0"),
        _ => data,
    });
    let found = read.netlist_coverage().unwrap();
    assert_eq!(fit(found.points.unwrap()), [4, 3, 1, 0]);
    assert_eq!(found.unplaced_points, Some(1));
}
