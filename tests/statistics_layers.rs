//! Which layers a set or a job supplies, and how its profile closes (`specs/STATISTICS-LAYERS.md`).

use std::collections::BTreeMap;
use std::fmt::Write as _;

use ecad_model::{Layer, Side};
use gerber_tools::odb::{self, JobRead, OdbFile};
use gerber_tools::statistics::layers::{
    ArtworkCount, CountSource, DuplicatePosition, Extent, LayerCoverage, ResolvedCount,
    ResolvedCoverage,
};
use gerber_tools::statistics::{
    DetailedStatistics, Prepared, Provenance, StatisticsOptions, ThicknessSource,
};
use gerber_tools::{
    FileHint, ProfileSource, SetOptions, SetRead, SourceBytes, group_files, open_group_with,
    read_set_with,
};

const HEAD: &str = "%FSLAX46Y46*%%MOMM*%%ADD10C,1*%D10*";
const EMPTY: &str = "M02*";
const PAD: &str = "X5000000Y5000000D03*M02*";

/// A file with this function that draws `body`.
fn art(function: &str, body: &str) -> String {
    format!("%TF.FileFunction,{function}*%{HEAD}{body}")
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

fn coverage(files: &[(&str, String)]) -> LayerCoverage {
    read(files).layer_coverage().unwrap()
}

/// The coverage of a set with only a profile that draws `body`.
fn profile(body: &str) -> LayerCoverage {
    coverage(&[("edge.gbr", art("Profile,NP", body))])
}

fn with_job(job: &str, files: &[(&str, String)]) -> LayerCoverage {
    let mut all: BTreeMap<String, Vec<u8>> = files
        .iter()
        .map(|(name, text)| ((*name).to_owned(), text.clone().into_bytes()))
        .collect();
    all.insert("b.gbrjob".to_owned(), job.into());
    let paths: Vec<String> = all.keys().cloned().collect();
    let groups = group_files(&paths, &mut all);
    let set = open_group_with(&groups[0], &mut all, &SetOptions::default()).unwrap();
    set.layer_coverage().unwrap()
}

fn codes(found: &LayerCoverage) -> Vec<&str> {
    let codes = found.notes.iter().map(|n| &*n.code);
    codes
        .map(|c| c.strip_prefix("gerber.statistics.").unwrap())
        .collect()
}

const RECTANGLE: &str = "X0Y0D02*X20000000D01*Y10000000D01*X0D01*Y0D01*";

/// GT-STAT-2.1, 2.2, 2.3, 2.6: a job file declares four layers; one is missing, one is there twice and one is empty.
#[test]
fn copper_files_are_compared_with_the_job_file() {
    let names = ["a.gbr", "b.gbr", "c.gbr", "d.gbr", "e.gbr"];
    let functions = [
        "Copper,L1,Top",
        "Copper,L2,Inr",
        "Copper,L2,Inr",
        "Copper,L4,Bot",
        "Profile,NP",
    ];
    let bodies = [PAD, PAD, EMPTY, EMPTY, RECTANGLE];
    let files: Vec<(&str, String)> = names
        .into_iter()
        .zip(functions)
        .zip(bodies)
        .map(|((name, function), body)| (name, art(function, body)))
        .collect();
    let listed: Vec<String> = names.map(|n| format!(r#"{{"Path":"{n}"}}"#)).into();
    let job = format!(
        r#"{{"GeneralSpecs":{{"LayerNumber":4,"Size":{{"X":20.1,"Y":10.05}}}},
            "MaterialStackup":[{{"Type":"Copper"}},{{"Type":"Dielectric"}},{{"Type":"Copper"}}],
            "FilesAttributes":[{}]}}"#,
        listed.join(",")
    );
    let found = with_job(&job, &files);
    let copper = &found.copper;
    assert_eq!(
        (copper.declared, copper.declared_by),
        (Some(4), Some(CountSource::JobFile))
    );
    assert_eq!((copper.files, copper.supplied, copper.nonempty), (4, 3, 2));
    assert_eq!(copper.drawing_files, 2);
    assert_eq!(copper.missing.as_deref(), Some(&[3][..]));
    let twice = DuplicatePosition {
        position: 2,
        files: 2,
    };
    assert_eq!(copper.duplicates, [twice]);
    assert_eq!(
        (copper.stackup, copper.stackup_difference),
        (Some(2), Some(-1))
    );
    let extent = |width_mm, height_mm| {
        Some(Extent {
            width_mm,
            height_mm,
        })
    };
    assert_eq!(found.size.declared, extent(20.1, 10.05));
    assert_eq!(found.size.measured, extent(20.0, 10.0));
    assert_eq!(found.size.difference, extent(-0.1, -0.05));
    assert_eq!(codes(&found), [""; 0]);
}

/// GT-STAT-2.1: without a job file the bottom copper tells the count, or nothing does.
#[test]
fn a_set_without_a_job_file_declares_little() {
    let bottom = coverage(&[("a.gbr", art("Copper,L4,Bot", PAD))]);
    assert_eq!(bottom.copper.declared_by, Some(CountSource::Artwork));
    assert_eq!(bottom.copper.missing.unwrap(), [1, 2, 3]);
    let named = coverage(&[("b-F_Cu.gbr", format!("{HEAD}{PAD}"))]);
    assert_eq!(
        (named.copper.declared, named.copper.missing.as_ref()),
        (None, None)
    );
    assert_eq!((named.copper.supplied, named.copper.stackup), (1, None));
    assert_eq!(named.size.declared, None);
    assert_eq!(
        codes(&named),
        ["layer-count", "no-stackup", "no-size", "no-profile"]
    );
}

/// GT-STAT-2.2: the layer that a caller gives counts more than the file function.
#[test]
fn a_hint_places_a_file() {
    let text = art("Copper,L2,Inr", PAD);
    let hint = FileHint {
        layer: Some(Layer::Copper(4)),
        ..FileHint::default()
    };
    let options = SetOptions::default().with_hint("a.gbr", hint);
    let file = SourceBytes {
        name: "a.gbr",
        data: text.as_bytes(),
    };
    assert_eq!(read_set_with(&[file], &options).files[0].position, Some(5));
}

/// GT-STAT-2.3, 2.4: coatings by side. Clear objects and lines without a width draw nothing, and a negative plane is
/// not empty.
#[test]
fn empty_files_are_counted_by_side() {
    let clear = format!("%LPC*%{PAD}");
    let hairline = "%ADD11C,0*%D11*X0Y0D02*X1000000D01*M02*";
    let found = coverage(&[
        ("a.gbr", art("Soldermask,Top", PAD)),
        ("b.gbr", art("Soldermask,Bot", &clear)),
        ("c.gbr", art("Legend,Top", hairline)),
        ("d.gbr", art("Legend,Top", PAD)),
        (
            "e.gbr",
            format!("%TF.FilePolarity,Negative*%{}", art("Paste,Bot", EMPTY)),
        ),
        (
            "f.gbr",
            format!("%TF.FilePolarity,Negative*%{}", art("Copper,L2,Inr", EMPTY)),
        ),
    ]);
    let count = |supplied, empty| ArtworkCount { supplied, empty };
    assert_eq!(found.mask, [count(1, 0), count(1, 1)]);
    assert_eq!(found.legend, [count(2, 1), count(0, 0)]);
    assert_eq!(found.paste, [count(0, 0), count(1, 1)]);
    assert_eq!((found.copper.supplied, found.copper.nonempty), (1, 1));
}

/// GT-STAT-2.5: closed, open, flat and crossing contours.
#[test]
fn contours_of_the_profile_are_counted() {
    let counts = |found: &LayerCoverage| {
        let p = &found.profile;
        (p.closed, p.open, p.flat, p.self_intersecting)
    };
    let hole = "%ADD11C,0.1*%D11*X6000000Y5000000D02*G75*G03*X6000000Y5000000I-1000000J0D01*G01*";
    let plain = profile(&format!("{RECTANGLE}{hole}M02*"));
    assert_eq!(plain.profile.source, Some(ProfileSource::Profile));
    assert_eq!(counts(&plain), (2, 0, 0, Some(0)));
    // Two sides cross, and one of the triangles is larger.
    let bow = profile("X0Y0D02*X20000000Y10000000D01*Y0D01*X0Y15000000D01*Y0D01*M02*");
    assert_eq!(counts(&bow), (1, 0, 0, Some(1)));
    // A line beside the board stays open and costs no contour.
    let line = profile(&format!("{RECTANGLE}X5000000Y5000000D02*X6000000D01*M02*"));
    assert_eq!(counts(&line), (1, 1, 0, Some(0)));
    // The box that the reader makes of two open sides is neither a contour nor a size.
    let sides = profile("X0Y0D02*X20000000D01*Y10000000D01*M02*");
    assert_eq!(counts(&sides), (0, 1, 0, Some(0)));
    assert_eq!(sides.size.measured, None);
    let none = coverage(&[("a.gbr", art("Copper,L1,Top", PAD))]);
    assert_eq!(none.profile.source, None);
    assert_eq!(counts(&none), (0, 0, 0, Some(0)));
}

/// GT-STAT-2.5: a contour that touches itself in one point meets itself, and one with a notch does not.
#[test]
fn a_contour_that_touches_itself_is_found() {
    let shape = |points: &[(i32, i32)]| {
        let mut body = String::from("G36*");
        for (i, (x, y)) in points.iter().chain(&points[..1]).enumerate() {
            let code = if i == 0 { 2 } else { 1 };
            write!(body, "X{x}000000Y{y}000000D0{code}*").unwrap();
        }
        profile(&(body + "G37*M02*")).profile.self_intersecting
    };
    let notch = [
        (0, 0),
        (9, 0),
        (9, 5),
        (5, 5),
        (5, 1),
        (4, 1),
        (4, 5),
        (0, 5),
    ];
    assert_eq!(shape(&notch), Some(0));
    let pinched = [(0, 0), (9, 0), (9, 5), (5, 0), (0, 5)];
    assert_eq!(shape(&pinched), Some(1));
}

/// GT-STAT-2.5: the outline of a netlist, and one of mechanical layer 1.
#[test]
fn the_profile_tells_where_it_comes_from() {
    let netlist = "P  UNITS CUST 1\n\
        389BOARD_EDGE       X+000000Y+000000 X+020000 Y+010000 X+000000 Y+000000\n\
        327GND              J1    -1          A01X+005000Y+005000\n999\n";
    let files = [
        ("a.gbr", art("Copper,L1,Top", PAD)),
        ("a.ipc", netlist.to_owned()),
    ];
    let found = coverage(&files);
    assert_eq!(found.profile.source, Some(ProfileSource::Netlist));
    assert_eq!((found.profile.closed, found.profile.open), (1, 0));
    let mechanical = coverage(&[("board.gm1", format!("{HEAD}{RECTANGLE}M02*"))]);
    let source = mechanical.profile.source;
    assert!(
        matches!(
            source,
            Some(ProfileSource::Mechanical | ProfileSource::Profile)
        ),
        "{source:?}"
    );
    assert_eq!(mechanical.profile.closed, 1);
}

fn job(rows: &[(&str, &str, &str)], files: &[(&str, &str)]) -> JobRead {
    let mut matrix = "STEP {\nCOL=1\nNAME=PCB\n}\n".to_owned();
    for (i, (kind, name, polarity)) in rows.iter().enumerate() {
        let context = if *kind == "DOCUMENT" { "MISC" } else { "BOARD" };
        write!(matrix,
            "LAYER {{\nROW={}\nCONTEXT={context}\nTYPE={kind}\nNAME={name}\nPOLARITY={polarity}\n}}\n",
            i + 1
        ).unwrap();
    }
    let files: Vec<(String, &str)> = std::iter::once(("matrix/matrix".to_owned(), &*matrix))
        .chain(
            files
                .iter()
                .map(|(path, text)| match path.strip_prefix("../../") {
                    Some(path) => (path.to_owned(), *text),
                    None => (format!("steps/pcb/{path}"), *text),
                }),
        )
        .collect();
    let files: Vec<OdbFile<'_>> = files
        .iter()
        .map(|(path, text)| OdbFile {
            path,
            data: text.as_bytes(),
        })
        .collect();
    odb::read_files_with("job", &files, &odb::Options::default()).unwrap()
}

/// GT-STAT-2.1, 2.3, 2.4, 2.5, 2.6: the rows of a matrix declare the layers, and the step supplies them.
#[test]
fn a_matrix_is_compared_with_its_step() {
    let rows = [
        ("SOLDER_PASTE", "spt", "POSITIVE"),
        ("SILK_SCREEN", "sst", "POSITIVE"),
        ("SOLDER_MASK", "smt", "POSITIVE"),
        ("SIGNAL", "top", "POSITIVE"),
        ("SIGNAL", "in1", "POSITIVE"),
        ("POWER_GROUND", "gnd", "NEGATIVE"),
        ("SIGNAL", "bot", "POSITIVE"),
        ("DOCUMENT", "notes", "POSITIVE"),
    ];
    let pad = "UNITS=MM\n$0 r1000\nP 5 5 0 P 0 0\n";
    let read = job(
        &rows,
        &[
            (
                "layers/sst/features",
                "UNITS=MM\nT 1 1 standard P 0 1 1 1 'R1' 1\n",
            ),
            ("layers/smt/features", "UNITS=MM\n$0 r1000\nP 5 5 0 N 0 0\n"),
            ("layers/top/features", pad),
            ("layers/gnd/features", "UNITS=MM\n"),
            ("layers/bot/features", "UNITS=MM\n"),
            ("layers/notes/features", pad),
            (
                "profile",
                "UNITS=MM\nS P 0\nOB 0 0 I\nOS 20 0\nOS 20 10\nOS 0 10\nOS 0 0\nOE\n\
                 OB 2 2 H\nOS 4 2\nOS 4 4\nOE\nSE\n",
            ),
        ],
    );
    let found = read.layer_coverage().unwrap();
    let copper = &found.copper;
    assert_eq!(copper.declared_by, Some(CountSource::Matrix));
    assert_eq!(
        (copper.declared, copper.supplied, copper.nonempty),
        (Some(4), 3, 2)
    );
    assert_eq!(copper.missing.as_deref(), Some(&[2][..]));
    assert_eq!(copper.stackup_difference, Some(1));
    let count = |supplied, empty| ArtworkCount { supplied, empty };
    assert_eq!(found.legend, [count(1, 0), count(0, 0)]);
    assert_eq!(found.mask, [count(1, 1), count(0, 0)]);
    assert_eq!(found.paste, [count(0, 0), count(0, 0)]);
    // The hole does not come back to its start.
    assert_eq!((found.profile.closed, found.profile.open), (1, 1));
    let measured = found.size.measured.unwrap();
    assert_eq!((measured.width_mm, measured.height_mm), (20.0, 10.0));
    assert_eq!(codes(&found), ["no-size"]);
    assert_eq!(read.step, "PCB");
}

/// GT-STAT-1.5: a thickness of 1.6 mm in a tool table is stated, and one that no file has is not.
#[test]
fn the_tool_table_of_a_job_states_the_thickness() {
    let rows = [("SIGNAL", "top", "POSITIVE"), ("DRILL", "drl", "POSITIVE")];
    let stated = job(&rows, &[("layers/drl/tools", "UNITS=MM\nTHICKNESS=1600\n")]);
    assert_eq!(stated.thickness, Some(1_600_000));
    assert_eq!(
        stated.statistics().unwrap().thickness.source,
        ThicknessSource::Board
    );
    let silent = job(&rows, &[]);
    assert_eq!(silent.thickness, None);
    assert_eq!(
        silent.statistics().unwrap().thickness.source,
        ThicknessSource::Assumed
    );
    assert!(silent.details().is_some());
    let prepared = silent.prepare(&StatisticsOptions::default()).unwrap();
    assert_eq!(prepared.board().thickness, 0);
}

/// GT-STAT-2.5, 2.6: contours of a job that are flat or open are not closed ones and have no size, and an end that goes
/// past the start by rounding is no crossing.
#[test]
fn only_closed_contours_of_a_job_count() {
    let rows = [("SIGNAL", "top", "POSITIVE")];
    let read = |contours: &str| {
        let text = format!("UNITS=MM\nS P 0\n{contours}SE\n");
        let found = job(&rows, &[("profile", &text)]).layer_coverage().unwrap();
        let p = found.profile;
        let counts = (p.closed, p.open, p.flat, p.self_intersecting);
        (counts, found.size.measured.map(|m| m.width_mm))
    };
    let board = "OB 0 0 I\nOS 20 0\nOS 20 10\nOS 0 10\nOS 0 -0.005\nOE\n";
    let line = "OB 2 2 H\nOS 4 2\nOS 2 2\nOE\n";
    assert_eq!(read(board), ((1, 0, 0, Some(0)), Some(20.0)));
    assert_eq!(
        read(&format!("{board}{line}")),
        ((1, 0, 1, Some(0)), Some(20.0))
    );
    let open = "OB 0 0 I\nOS 20 0\nOS 20 10\nOS 0 10\nOE\n";
    assert_eq!(read(open), ((0, 1, 0, Some(0)), None));
}

/// GT-STAT-2.5: an outline on mechanical layer 1 that does not close is reported.
#[test]
fn an_open_mechanical_outline_is_counted() {
    let sides = "X0Y0D02*X20000000D01*Y10000000D01*M02*";
    let files = [
        ("b-F_Cu.gbr", art("Copper,L1,Top", PAD)),
        ("b.gm1", format!("{HEAD}{sides}")),
    ];
    let found = coverage(&files).profile;
    assert_eq!(
        (found.source, found.closed, found.open),
        (Some(ProfileSource::Mechanical), 0, 1)
    );
}

/// GT-STAT-2.4: a stack-up without copper says nothing of the copper layers.
#[test]
fn a_stack_of_dielectrics_declares_no_copper() {
    let found = with_job(
        r#"{"MaterialStackup":[{"Type":"Dielectric","Thickness":1.5}]}"#,
        &[("a.gbr", art("Copper,L1,Top", PAD))],
    );
    assert_eq!((found.copper.stackup, found.copper.declared), (None, None));
}

/// The coverage of a set or a job with the areas.
macro_rules! measured {
    ($read:expr, $options:expr) => {{
        let read = &$read;
        let prepared: Prepared<'_> = read.prepare(&$options).unwrap();
        let found = read.layer_coverage_with(&prepared, &prepared.measurements());
        found.unwrap()
    }};
    ($read:expr) => {
        measured!($read, StatisticsOptions::default())
    };
}

/// Layers with an area, without one and without an answer.
fn counts(count: ResolvedCount) -> (usize, usize, usize) {
    (count.nonzero, count.zero, count.unavailable)
}

fn resolved(found: &LayerCoverage) -> &ResolvedCoverage {
    found.resolved.as_ref().unwrap()
}

fn area(found: &LayerCoverage, layer: Layer) -> Option<f64> {
    let mut rows = resolved(found).layers.iter();
    rows.find(|row| row.layer == layer).unwrap().area_mm2
}

const BOARD: &str = "UNITS=MM\nS P 0\nOB 0 0 I\nOS 20 0\nOS 20 10\nOS 0 10\nOS 0 0\nOE\nSE\n";
const ODB_PAD: &str = "UNITS=MM\n$0 r1000\nP 5 5 0 P 0 0\n";

/// A set and a job of one board. The first copper layer has a pad that a clear one erases, the second is a plane that is
/// cleared everywhere, the third lies beside the board and the fourth has a pad. The bottom mask has no opening, the
/// bottom legend is beside the board and the top paste is erased.
fn twins() -> (SetRead, JobRead) {
    let erased = "X5000000Y5000000D03*%LPC*%D03*M02*";
    let beside = "X35000000Y5000000D03*M02*";
    let cleared = "%ADD11R,30X20*%D11*X10000000Y5000000D03*M02*";
    let plane = art("Copper,L2,Inr", cleared);
    let set = read(&[
        ("edge.gbr", art("Profile,NP", &format!("{RECTANGLE}M02*"))),
        ("l1.gbr", art("Copper,L1,Top", erased)),
        ("l2.gbr", format!("%TF.FilePolarity,Negative*%{plane}")),
        ("l3.gbr", art("Copper,L3,Inr", beside)),
        ("l4.gbr", art("Copper,L4,Bot", PAD)),
        ("mt.gbr", art("Soldermask,Top", PAD)),
        ("mb.gbr", art("Soldermask,Bot", EMPTY)),
        ("lt.gbr", art("Legend,Top", PAD)),
        ("lb.gbr", art("Legend,Bot", beside)),
        ("pt.gbr", art("Paste,Top", erased)),
        ("pb.gbr", art("Paste,Bot", PAD)),
    ]);
    let rows = [
        ("SOLDER_PASTE", "pt", "POSITIVE"),
        ("SILK_SCREEN", "lt", "POSITIVE"),
        ("SOLDER_MASK", "mt", "POSITIVE"),
        ("SIGNAL", "l1", "POSITIVE"),
        ("POWER_GROUND", "l2", "NEGATIVE"),
        ("SIGNAL", "l3", "POSITIVE"),
        ("SIGNAL", "l4", "POSITIVE"),
        ("SOLDER_MASK", "mb", "POSITIVE"),
        ("SILK_SCREEN", "lb", "POSITIVE"),
        ("SOLDER_PASTE", "pb", "POSITIVE"),
    ];
    let erased = "UNITS=MM\n$0 r1000\nP 5 5 0 P 0 0\nP 5 5 0 N 0 0\n";
    let beside = "UNITS=MM\n$0 r1000\nP 35 5 0 P 0 0\n";
    let job = job(
        &rows,
        &[
            ("profile", BOARD),
            ("layers/l1/features", erased),
            (
                "layers/l2/features",
                "UNITS=MM\n$0 rect30000x20000\nP 10 5 0 P 0 0\n",
            ),
            ("layers/l3/features", beside),
            ("layers/l4/features", ODB_PAD),
            ("layers/mt/features", ODB_PAD),
            ("layers/mb/features", "UNITS=MM\n"),
            ("layers/lt/features", ODB_PAD),
            ("layers/lb/features", beside),
            ("layers/pt/features", erased),
            ("layers/pb/features", ODB_PAD),
        ],
    );
    (set, job)
}

/// GT-STAT-2.3, 2.4, 2.8: an erased pad, a plane that is cleared everywhere, artwork beside the board and a mask without
/// openings draw something and leave nothing, in a set and in a job.
#[test]
fn drawn_layers_are_told_from_those_with_an_area() {
    let (set, job) = twins();
    for found in [measured!(set), measured!(job)] {
        assert_eq!(
            (
                found.copper.files,
                found.copper.supplied,
                found.copper.nonempty
            ),
            (4, 4, 4)
        );
        assert_eq!(found.mask.map(|m| m.empty), [0, 1]);
        assert_eq!(found.legend.map(|m| m.empty), [0, 0]);
        assert_eq!(found.paste.map(|m| m.empty), [0, 0]);
        let left = resolved(&found);
        assert_eq!(counts(left.copper), (1, 3, 0));
        let coatings = [left.mask, left.legend, left.paste];
        assert_eq!(coatings.map(counts), [(1, 1, 0); 3]);
        assert_eq!(left.profile, Provenance::Stated);
        assert!(left.holes_subtracted && left.layers.iter().all(|row| !row.is_partial));
        let places: Vec<_> = left.layers.iter().filter_map(|row| row.position).collect();
        assert_eq!((places, left.layers.len()), (vec![1, 2, 3, 4], 10));
        let circle = std::f64::consts::FRAC_PI_4;
        for row in &left.layers {
            let area = row.area_mm2.unwrap();
            assert!(area < 1e-9 || (area - circle).abs() < 5e-3, "{row:?}");
        }
        assert!(!codes(&found).iter().any(|c| c.ends_with("-layer")));
    }
    assert_eq!(set.layer_coverage().unwrap().resolved, None);
}

/// GT-STAT-2.8: the areas are those of the shared statistics.
#[test]
fn resolved_areas_agree_with_the_shared_statistics() {
    let (set, job) = twins();
    let check = |found: LayerCoverage, shared: DetailedStatistics| {
        let is_same = |layer, expected: f64| {
            let own = area(&found, layer).unwrap();
            assert!(
                (own - expected).abs() < 1e-6,
                "{layer:?}: {own}, {expected}"
            );
        };
        for copper in &shared.copper.layers {
            is_same(copper.layer, copper.copper_mm2.unwrap());
        }
        for side in [Side::Top, Side::Bottom] {
            let i = side as usize;
            let opening = shared.mask.sides[i].as_ref().unwrap().opening_area_mm2;
            is_same(Layer::SolderMask(side), opening);
            let ink = shared.legend.sides[i].as_ref().unwrap();
            let outside = ink.beyond_board.as_ref().unwrap().area_mm2;
            is_same(Layer::Silkscreen(side), ink.drawn_mm2 - outside);
            let paste = shared.paste.sides[i].as_ref().unwrap().covered_mm2;
            is_same(Layer::SolderPaste(side), paste);
        }
    };
    check(measured!(set), set.details().unwrap());
    check(measured!(job), job.details().unwrap());
}

/// GT-STAT-2.9: without a profile nothing is inside it, which is not an area of 0.
#[test]
fn without_a_profile_no_area_is_known() {
    let set = read(&[
        ("a.gbr", art("Copper,L1,Top", PAD)),
        ("b.gbr", art("Soldermask,Top", EMPTY)),
    ]);
    let job = job(
        &[
            ("SOLDER_MASK", "b", "POSITIVE"),
            ("SIGNAL", "a", "POSITIVE"),
        ],
        &[("layers/a/features", ODB_PAD), ("layers/b/features", "")],
    );
    for found in [measured!(set), measured!(job)] {
        let left = resolved(&found);
        assert_eq!(
            (counts(left.copper), counts(left.mask)),
            ((0, 0, 1), (0, 0, 1))
        );
        assert_eq!(left.profile, Provenance::Unavailable);
        assert_eq!(area(&found, Layer::TOP_COPPER), None);
        assert!(codes(&found).contains(&"unbounded-layers"));
    }
}

/// GT-STAT-2.8: a profile whose drawings do not close is inferred, and so is one of mechanical layer 1.
#[test]
fn a_profile_that_the_reader_closes_is_inferred() {
    let copper = || ("b-F_Cu.gbr", art("Copper,L1,Top", PAD));
    let sides = "X0Y0D02*X20000000D01*Y10000000D01*M02*";
    let open = measured!(read(&[copper(), ("e.gbr", art("Profile,NP", sides))]));
    let mechanical = format!("{HEAD}{RECTANGLE}M02*");
    let mechanical = measured!(read(&[copper(), ("b.gm1", mechanical)]));
    let gap = "UNITS=MM\nS P 0\nOB 0 0 I\nOS 20 0\nOS 20 10\nOS 0 10\nOE\nSE\n";
    let files = [("profile", gap), ("layers/top/features", ODB_PAD)];
    let gap = measured!(job(&[("SIGNAL", "top", "POSITIVE")], &files));
    for found in [open, mechanical, gap] {
        let left = resolved(&found);
        assert_eq!(left.profile, Provenance::Inferred);
        assert_eq!(counts(left.copper), (1, 0, 0));
    }
}

/// GT-STAT-2.8: a pad that is drilled away is no copper of the finished board, but it is artwork.
#[test]
fn a_pad_that_is_drilled_away_leaves_nothing() {
    let drill = "M48\nMETRIC\nT1C1.0\n%\nT1\nX5.0Y5.0\nM30\n";
    let set = read(&[
        ("e.gbr", art("Profile,NP", &format!("{RECTANGLE}M02*"))),
        ("a.gbr", art("Copper,L1,Top", PAD)),
        ("m.gbr", art("Soldermask,Top", PAD)),
        ("b-NPTH.drl", drill.to_owned()),
    ]);
    let rows = [
        ("SOLDER_MASK", "m", "POSITIVE"),
        ("SIGNAL", "a", "POSITIVE"),
        ("DRILL", "d", "POSITIVE"),
    ];
    let files = [
        ("profile", BOARD),
        ("layers/m/features", ODB_PAD),
        ("layers/a/features", ODB_PAD),
        ("layers/d/features", ODB_PAD),
        (
            "layers/d/tools",
            "UNITS=MM\nTOOLS {\nNUM=1\nTYPE=NON_PLATED\nDRILL_SIZE=1000\n}\n",
        ),
    ];
    let job = job(&rows, &files);
    let artwork = StatisticsOptions {
        subtract_holes: false,
        ..StatisticsOptions::default()
    };
    for (finished, drawn) in [
        (measured!(set), measured!(set, artwork)),
        (measured!(job), measured!(job, artwork)),
    ] {
        let of = |found: &LayerCoverage| {
            let left = resolved(found);
            (
                counts(left.copper),
                counts(left.mask),
                left.holes_subtracted,
            )
        };
        assert_eq!(of(&finished), ((0, 1, 0), (0, 1, 0), true));
        assert_eq!(of(&drawn), ((1, 0, 0), (1, 0, 0), false));
    }
}

/// GT-STAT-2.9: a layer that was not read as a whole is not called one without an area.
#[test]
fn what_was_not_read_is_no_zero() {
    let edge = || ("e.gbr", art("Profile,NP", &format!("{RECTANGLE}M02*")));
    // D12 is no aperture, so its flash is left out.
    let set = measured!(read(&[
        edge(),
        (
            "a.gbr",
            art("Copper,L1,Top", "D12*X5000000Y5000000D03*M02*")
        ),
        (
            "b.gbr",
            art("Copper,L2,Bot", "X5000000Y5000000D03*D12*X9000000D03*M02*"),
        ),
        ("c.gbr", art("Legend,Top", EMPTY)),
    ]));
    let left = resolved(&set);
    assert_eq!(
        (counts(left.copper), counts(left.legend)),
        ((1, 0, 1), (0, 1, 0))
    );
    let partial: Vec<bool> = left.layers.iter().map(|row| row.is_partial).collect();
    assert_eq!(partial, [true, true, false]);
    let named = set
        .notes
        .iter()
        .filter_map(|n| Some((&*n.code, n.layer.as_deref()?)));
    let named: Vec<_> = named.map(|(code, _)| code).collect();
    assert_eq!(
        named,
        [
            "gerber.statistics.unmeasured-layer",
            "gerber.statistics.partial-layer"
        ]
    );
    // This crate has no font, so a text has no area.
    let text = "UNITS=MM\nT 5 5 standard P 0 1 1 1 'R1' 1\n";
    let rows = [
        ("SILK_SCREEN", "sst", "POSITIVE"),
        ("SIGNAL", "top", "POSITIVE"),
    ];
    let files = [
        ("profile", BOARD),
        ("layers/sst/features", text),
        ("layers/top/features", "UNITS=MM\n"),
    ];
    let found = measured!(job(&rows, &files));
    let left = resolved(&found);
    assert_eq!(
        (counts(left.copper), counts(left.legend)),
        ((0, 1, 0), (0, 0, 1))
    );
    // A pad without a symbol.
    let files = [
        files[0],
        ("layers/top/features", "UNITS=MM\nP 5 5 7 P 0 0\n"),
    ];
    let found = measured!(job(&rows, &files));
    assert_eq!(counts(resolved(&found).copper), (0, 0, 1));
}

/// GT-STAT-2.9, GT-DIAG-1.6: what is wrong on one layer of a job leaves the others complete.
#[test]
fn a_bad_record_concerns_its_own_layer() {
    let rows = [
        ("SIGNAL", "top", "POSITIVE"),
        ("SIGNAL", "mid", "POSITIVE"),
        ("SIGNAL", "bot", "POSITIVE"),
    ];
    let partial = |bad: &str, symbols: &[(&str, &str)]| {
        let own = format!(
            "UNITS=MM\n$0 r1000\n$1 rect1000x500\n$2 odd\n$3 outer\nP 5 5 0 P 0 0\n{bad}\n"
        );
        let mut files = vec![
            ("profile", BOARD),
            ("layers/top/features", ODB_PAD),
            ("layers/mid/features", &own),
            ("layers/bot/features", ODB_PAD),
        ];
        files.extend(symbols);
        let found = measured!(job(&rows, &files));
        let rows = &resolved(&found).layers;
        assert_eq!(rows.len(), 3);
        assert!(rows.iter().all(|r| r.area_mm2.is_some()), "{bad}");
        rows.iter().map(|r| r.is_partial).collect::<Vec<_>>()
    };
    for bad in [
        "P 7 5 9 P 0 0",
        "P 7 x 0 P 0 0",
        "L 7 5 8 5 1 P 0",
        "P 7 5 2 P 0 0",
        "B 7 5 b f 0 0 1 2 y n n n t b 'x'",
        "Q 1",
        "T 7 5 standard N 0 1 1 1 'R1' 1",
    ] {
        assert_eq!(partial(bad, &[]), [false, true, false], "{bad}");
    }
    assert_eq!(partial("P 7 5 0 P 0 0", &[]), [false; 3]);
    // A symbol that is not known inside another one, and a bad record in a symbol.
    let outer = "../../symbols/outer/features";
    for symbol in [
        "UNITS=MM\n$0 r500\n$1 odd\nP 0 0 0 P 0 0\nP 0 0 1 P 0 0\n",
        "UNITS=MM\n$0 r500\nP 0 0 0 P 0 0\nQ\n",
    ] {
        let found = partial("P 7 5 3 P 0 0", &[(outer, symbol)]);
        assert_eq!(found, [false, true, false], "{symbol}");
    }
}

/// GT-STAT-2.9: a mask and a legend that are drawn the other way round are turned back. Nothing turns paste.
#[test]
fn negative_coatings_are_turned_or_unknown() {
    let negative = |text: String| format!("%TF.FilePolarity,Negative*%{text}");
    let everything = "%ADD11R,30X20*%D11*X10000000Y5000000D03*M02*";
    let positive = format!(
        "%TF.FilePolarity,Positive*%{}",
        art("Soldermask,Top", everything)
    );
    let set = measured!(read(&[
        ("e.gbr", art("Profile,NP", &format!("{RECTANGLE}M02*"))),
        ("m.gbr", positive),
        ("n.gbr", negative(art("Soldermask,Bot", PAD))),
        ("l.gbr", negative(art("Legend,Top", everything))),
        ("k.gbr", negative(art("Legend,Bot", EMPTY))),
        ("p.gbr", negative(art("Paste,Top", PAD))),
    ]));
    let left = resolved(&set);
    assert_eq!(counts(left.mask), (1, 1, 0));
    assert_eq!(counts(left.legend), (1, 1, 0));
    assert_eq!(counts(left.paste), (0, 0, 1));
    assert_eq!(area(&set, Layer::SolderMask(Side::Top)), Some(0.0));
    assert!((area(&set, Layer::Silkscreen(Side::Bottom)).unwrap() - 200.0).abs() < 1e-3);
    let rows = [
        ("SOLDER_MASK", "smt", "NEGATIVE"),
        ("SIGNAL", "top", "POSITIVE"),
    ];
    let files = [
        ("profile", BOARD),
        ("layers/smt/features", ODB_PAD),
        ("layers/top/features", ODB_PAD),
    ];
    let found = measured!(job(&rows, &files));
    assert_eq!(counts(resolved(&found).mask), (0, 0, 1));
}

/// GT-STAT-2.8: files with one number share a place, which has an area when one of them has.
#[test]
fn a_shared_place_counts_once() {
    let clear = "X35000000Y5000000D03*M02*";
    let set = measured!(read(&[
        ("e.gbr", art("Profile,NP", &format!("{RECTANGLE}M02*"))),
        ("a.gbr", art("Copper,L1,Top", PAD)),
        ("b.gbr", art("Copper,L2,Inr", clear)),
        ("c.gbr", art("Copper,L2,Inr", PAD)),
        ("d.gbr", art("Copper,L3,Bot", PAD)),
    ]));
    assert_eq!((set.copper.files, set.copper.supplied), (4, 3));
    let left = resolved(&set);
    assert_eq!((counts(left.copper), left.layers.len()), ((3, 0, 0), 4));
}

/// GT-STAT-2.3, 2.4: two files that draw one layer are told from one that draws beside an empty one.
#[test]
fn copper_files_that_draw_are_told_from_empty_ones() {
    let of = |second: String| {
        let copper = coverage(&[
            ("a.gbr", art("Copper,L1,Top", PAD)),
            ("b.gbr", second),
            ("c.gbr", art("Copper,L2,Bot", PAD)),
        ])
        .copper;
        assert_eq!((copper.files, copper.nonempty), (3, 2));
        copper.drawing_files
    };
    assert_eq!(of(art("Copper,L1,Top", PAD)), 3);
    let empty = art("Copper,L1,Top", EMPTY);
    assert_eq!(of(format!("%TF.FilePolarity,Negative*%{empty}")), 3);
    assert_eq!(of(empty), 2);
}

/// GT-STAT-2.8: what rounding leaves of the walls of many holes is no opening and no copper.
#[test]
fn rounding_leaves_no_area() {
    let mut drill = String::from("M48\nMETRIC\nT1C0.813\n%\nT1\n");
    let mut pads = String::from("%ADD11C,0.813*%D11*");
    for i in 0..600 {
        let (x, y) = (50_000 + i % 30 * 127_373, 50_000 + i / 30 * 131_711);
        write!(pads, "X{x}00Y{y}00D03*").unwrap();
        writeln!(
            drill,
            "X{:.4}Y{:.4}",
            f64::from(x) / 1e4,
            f64::from(y) / 1e4
        )
        .unwrap();
    }
    let edge =
        "X0Y0D02*X400123457Y1234567D01*X390000001Y300000001D01*X-7654321Y299999999D01*X0Y0D01*M02*";
    let set = measured!(read(&[
        ("e.gbr", art("Profile,NP", edge)),
        ("a.gbr", art("Copper,L1,Top", &format!("{pads}M02*"))),
        ("m.gbr", art("Soldermask,Top", EMPTY)),
        ("n.gbr", art("Soldermask,Bot", &format!("{pads}M02*"))),
        ("b-PTH.drl", drill + "M30\n"),
    ]));
    let left = resolved(&set);
    assert_eq!(
        (counts(left.copper), counts(left.mask)),
        ((0, 1, 0), (0, 2, 0))
    );
    assert!(left.layers.iter().all(|row| row.area_mm2 == Some(0.0)));
}
