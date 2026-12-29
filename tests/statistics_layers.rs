//! Which layers a set or a job supplies, and how its profile closes (`specs/STATISTICS-LAYERS.md`).

use std::collections::BTreeMap;
use std::fmt::Write as _;

use gerber_tools::odb::{self, JobRead, OdbFile};
use gerber_tools::statistics::layers::{
    ArtworkCount, CountSource, DuplicatePosition, Extent, LayerCoverage,
};
use gerber_tools::statistics::{StatisticsOptions, ThicknessSource};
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
        layer: Some(ecad_model::Layer::Copper(4)),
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
                .map(|(path, text)| (format!("steps/pcb/{path}"), *text)),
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
