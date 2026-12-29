//! Areas, holes and layers of sets and jobs small enough to work out by hand (`specs/STATISTICS.md`).

use std::collections::BTreeMap;

use ecad_model::geometry::mm;
use ecad_model::layer::Side;
use ecad_model::{Board, Design, Layer, SourceFormat};
use gerber_tools::odb::{self, OdbFile};
use gerber_tools::statistics::{
    self, BoardStatistics, BuildPart, DetailOptions, Provenance, StatisticsOptions, Surface,
    ThicknessSource,
};
use gerber_tools::{SetOptions, SetRead, SourceFile, group_files, open_group_with, read_set};

/// A board of 20 mm by 10 mm.
const OUTLINE: (&str, &str) = (
    "b-Edge_Cuts.gbr",
    "%FSLAX46Y46*%%MOMM*%%ADD10C,0.1*%D10*X0Y0D02*X20000000D01*Y10000000D01*X0D01*Y0D01*M02*",
);
/// A pad of 4 mm by 2 mm.
const COPPER: (&str, &str) = (
    "b-F_Cu.gbr",
    "%FSLAX46Y46*%%MOMM*%%ADD10R,4X2*%D10*X5000000Y5000000D03*M02*",
);
const DRILL: (&str, &str) = (
    "b-PTH.drl",
    "M48\nMETRIC\nT1C1.0\n%\nT1\nX15.0Y5.0\nX17.0Y5.0\nM30\n",
);

fn read(files: &[(&str, &str)]) -> Design {
    let files: Vec<_> = files
        .iter()
        .map(|&(name, text)| SourceFile { name, text })
        .collect();
    read_set(&files)
}

fn count(files: &[(&str, &str)]) -> BoardStatistics {
    statistics::of(&read(files)).unwrap()
}

#[track_caller]
fn assert_areas(found: Option<Surface>, covered: f64, uncovered: f64) {
    let found = found.unwrap();
    let rest = found.uncovered_mm2.unwrap();
    assert!((found.covered_mm2 - covered).abs() < 1e-3, "{found:?}");
    assert!((rest - uncovered).abs() < 1e-3, "{found:?}");
}

const HOLES: f64 = std::f64::consts::FRAC_PI_2;

/// GT-STAT-1.1, 1.2: the areas and holes of a set, and what no file tells.
#[test]
fn a_set_has_areas_with_their_inverse_and_a_drill_list() {
    let mask = "%FSLAX46Y46*%%MOMM*%%ADD10R,2X1*%D10*X5000000Y5000000D03*M02*";
    let s = count(&[OUTLINE, COPPER, ("b-F_Mask.gbr", mask), DRILL]);
    assert_areas(s.copper[0].surface, 8.0, 192.0 - HOLES);
    // The mask runs over the two holes that it does not open.
    assert_areas(s.exposed_copper[0], 2.0, 198.0);
    assert_areas(s.solder_mask[0], 198.0, 2.0);
    let drills: Vec<_> = s.drills.iter().map(|d| (d.diameter, d.count)).collect();
    assert_eq!(drills, [(mm(1.0), 2)]);
    assert_eq!(s.solder_mask[1], None);
    assert_eq!(s.silkscreen, [None, None]);
    assert_eq!(s.to_plug, None);
    assert_eq!(s.thickness.source, ThicknessSource::Assumed);
    assert!(s.build.assumed);

    let open = count(&[COPPER, DRILL]);
    assert_eq!(open.board_mm2, None);
    assert_eq!(open.copper[0].surface.unwrap().uncovered_mm2, None);
}

/// GT-STAT-1.1: options reach the count, and a design without a board has none.
#[test]
fn options_keep_the_holes_in_the_copper() {
    let pour = "%FSLAX46Y46*%%MOMM*%G36*X0Y0D02*X20000000D01*Y10000000D01*X0D01*Y0D01*G37*M02*";
    let design = read(&[OUTLINE, ("b-F_Cu.gbr", pour), DRILL]);
    let artwork = StatisticsOptions {
        subtract_holes: false,
        ..StatisticsOptions::default()
    };
    let drawn = statistics::with(&design, &artwork).unwrap();
    assert_areas(drawn.copper[0].surface, 200.0, 0.0);
    let made = statistics::of(&design).unwrap();
    assert_areas(made.copper[0].surface, 200.0 - HOLES, 0.0);
    assert_eq!(statistics::of(&Design::default()), None);
}

/// GT-STAT-1.3: a mask file that shows the mask, and a silkscreen that shows the places without ink.
#[test]
fn layers_drawn_the_other_way_round_are_turned_back() {
    let shown = "G36*X0Y0D02*X20000000D01*Y4000000D01*X0D01*Y0D01*G37*M02*";
    let mask = format!("%TF.FilePolarity,Positive*%%FSLAX46Y46*%%MOMM*%{shown}");
    let legend = format!("%TF.FilePolarity,Negative*%%FSLAX46Y46*%%MOMM*%{shown}");
    let files = [
        OUTLINE,
        COPPER,
        ("b-F_Mask.gbr", &*mask),
        ("b-F_Silkscreen.gbr", &*legend),
    ];
    let s = count(&files);
    assert_areas(s.solder_mask[0], 80.0, 120.0);
    assert_areas(s.exposed_copper[0], 8.0, 192.0);
    assert_areas(s.silkscreen[0], 120.0, 80.0);
}

/// GT-STAT-1.4: the marks of filled vias give the holes to plug and the room in them.
#[test]
fn marks_of_filled_vias_give_the_volume_to_plug() {
    let fill = "%TF.FileFunction,Other,Filling*%%FSLAX46Y46*%%MOMM*%%ADD10C,1*%D10*\
        X15000000Y5000000D03*M02*";
    let s = count(&[OUTLINE, COPPER, DRILL, ("b-filling-front-back.gbr", fill)]);
    let plug = s.to_plug.unwrap();
    assert_eq!(plug.holes.len(), 1);
    assert_eq!(plug.holes[0].depth, Some(mm(1.6)));
    let volume = HOLES / 2.0 * 1.6;
    assert!((plug.volume_mm3.unwrap() - volume).abs() < 1e-9);
}

fn with_job(job: &str) -> SetRead {
    let mut files: BTreeMap<String, Vec<u8>> = [OUTLINE, COPPER, DRILL, ("b.gbrjob", job)]
        .map(|(name, text)| (name.to_owned(), text.into()))
        .into();
    let paths: Vec<String> = files.keys().cloned().collect();
    let groups = group_files(&paths, &mut files);
    open_group_with(&groups[0], &mut files, &SetOptions::default()).unwrap()
}

/// GT-STAT-1.5, 1.6: the thickness and the layers that a job file states.
#[test]
fn a_job_file_states_the_thickness_and_the_build() {
    let names = r#""FilesAttributes":[{"Path":"b-F_Cu.gbr"},{"Path":"b-Edge_Cuts.gbr"},{"Path":"b-PTH.drl"}]"#;
    let set = with_job(&format!(
        r#"{{"GeneralSpecs":{{"BoardThickness":1.6}},{names}}}"#
    ));
    let stated = set.statistics().unwrap().thickness;
    assert_eq!(
        (stated.value, stated.source),
        (mm(1.6), ThicknessSource::Board)
    );
    assert_eq!(statistics::of(&set.design).unwrap().thickness, stated);

    let stack = r#""MaterialStackup":[
        {"Type":"Copper","Thickness":0.035,"Name":"F.Cu"},
        {"Type":"Dielectric","Thickness":0.7,"Material":"FR4","Name":"F.Cu/B.Cu"},
        {"Type":"Copper","Thickness":0.035,"Name":"B.Cu"}]"#;
    let set = with_job(&format!(
        r#"{{"GeneralSpecs":{{"LayerNumber":2,"BoardThickness":0.8}},{stack},{names}}}"#
    ));
    let s = set.statistics().unwrap();
    assert!(!s.build.assumed);
    let build: Vec<_> = s
        .build
        .layers
        .iter()
        .map(|l| (l.part, l.entry.thickness))
        .collect();
    assert_eq!(
        build,
        [
            (BuildPart::Foil, 35_000),
            (BuildPart::Dielectric, 700_000),
            (BuildPart::Foil, 35_000)
        ]
    );
    assert_eq!(
        (s.thickness.value, s.thickness.source),
        (770_000, ThicknessSource::Stackup)
    );
}

/// GT-STAT-1.8, 1.9: some parts measured on their own are those of all the details, with the mask turned back.
#[test]
fn a_prepared_board_is_measured_as_the_whole() {
    let mask = "%TF.FilePolarity,Positive*%%FSLAX46Y46*%%MOMM*%G36*X0Y0D02*X20000000D01*\
        Y4000000D01*X0D01*Y0D01*G37*M02*";
    let design = read(&[OUTLINE, COPPER, ("b-F_Mask.gbr", mask), DRILL]);
    let options = StatisticsOptions::default();
    let prepared = statistics::prepare(&design, &options).unwrap();
    assert_eq!(prepared.options().inverted, [Layer::SolderMask(Side::Top)]);
    let measured = prepared.measurements();
    assert_eq!(measured.summary(), statistics::of(&design).unwrap());
    let detail = DetailOptions::default();
    let all = statistics::details(&design).unwrap();
    assert_eq!(measured.profile(&detail), all.profile);
    assert_eq!(measured.mask(&detail), all.mask);
    let (owned, active) = prepared.into_owned();
    assert_eq!(owned.thickness, 0);
    assert_eq!(active.inverted, [Layer::SolderMask(Side::Top)]);
    assert_eq!(design.board.as_ref().unwrap().thickness, mm(1.6));
    assert_eq!(statistics::details(&Design::default()), None);
    assert!(statistics::prepare(&Design::default(), &options).is_none());
}

/// GT-STAT-1.5: a thickness that no file states is not handed on, and one that a file states is.
#[test]
fn only_a_stated_thickness_is_measured() {
    let options = StatisticsOptions::default();
    let names = r#""FilesAttributes":[{"Path":"b-F_Cu.gbr"},{"Path":"b-Edge_Cuts.gbr"},{"Path":"b-PTH.drl"}]"#;
    let measured = |specs: &str| {
        let set = with_job(&format!(r#"{{"GeneralSpecs":{{{specs}}},{names}}}"#));
        assert!(set.details().is_some());
        let own = set.prepare(&options).unwrap().board().thickness;
        let alone = statistics::prepare(&set.design, &options).unwrap();
        (own, alone.board().thickness)
    };
    assert_eq!(measured(""), (0, 0));
    assert_eq!(measured(r#""BoardThickness":1.6"#), (mm(1.6), mm(1.6)));
    assert_eq!(measured(r#""BoardThickness":0.8"#), (mm(0.8), mm(0.8)));
    let mut native = Design::default();
    native.source.format = SourceFormat::KiCad;
    native.board = Some(Board::new(2));
    let kept = statistics::prepare(&native, &options).unwrap();
    assert_eq!(kept.board().thickness, mm(1.6));
}

/// GT-STAT-1.5: the stated thickness is in both places of the board that is measured, also when only the report has it, as
/// one that an older version stored.
#[test]
fn a_stated_thickness_is_in_step() {
    let names = r#""FilesAttributes":[{"Path":"b-F_Cu.gbr"},{"Path":"b-Edge_Cuts.gbr"},{"Path":"b-PTH.drl"}]"#;
    let mut set = with_job(&format!(
        r#"{{"GeneralSpecs":{{"BoardThickness":1.6}},{names}}}"#
    ));
    let options = StatisticsOptions::default();
    for is_older in [false, true] {
        if is_older {
            let board = set.design.board.as_mut().unwrap();
            board.fabrication.thickness = None;
        }
        let prepared = set.prepare(&options).unwrap();
        let board = prepared.board();
        let both = (board.thickness, board.fabrication.thickness);
        assert_eq!(both, (mm(1.6), Some(mm(1.6))));
        let thickness = set.statistics().unwrap().thickness;
        assert_eq!(thickness.provenance, Provenance::Stated, "{is_older}");
        assert_eq!(thickness.declared, Some(mm(1.6)));
    }
}

/// GT-STAT-1.1, 1.7: an ODB++ job is measured, and its text is noted.
#[test]
fn an_odb_job_is_measured_and_its_text_noted() {
    let file = |path: &str| std::fs::read(format!("tests/odb/demo/{path}")).unwrap();
    let paths = [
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
    ];
    let files = paths.map(|p| (format!("demo/{p}"), file(p)));
    let list: Vec<_> = files
        .iter()
        .map(|(path, data)| OdbFile { path, data })
        .collect();
    let design = odb::read_files("demo", &list, &odb::Options::default()).unwrap();
    let s = statistics::of(&design).unwrap();
    // 20 mm by 10 mm less a round cut-out of 1 mm; an unplated hole of 1 mm takes the mask away too.
    let disc = HOLES / 2.0;
    let board = 200.0 - disc;
    assert!((s.board_mm2.unwrap() - board).abs() < 1e-3);
    assert_areas(s.solder_mask[0], board - disc - 1.54, 1.54);
    assert_areas(s.solder_mask[1], board - disc, 0.0);
    // The plane is the board less the clearance around one via and the thermal gaps of the other.
    let gnd = s.copper[1].surface.unwrap();
    // GT-ODB-7.7: these are gaps of 0.9 mm, and of 0.15 mm around 0.5 mm with four spokes of 0.1 mm. The first has a hole.
    let gaps = HOLES / 2.0 * (0.81 + 0.64 - 0.25 - 0.09) - 4.0 * 0.15 * 0.1;
    assert!(gnd.covered_mm2 > 190.0 && (gnd.uncovered_mm2.unwrap() - gaps).abs() < 2e-3);
    let drills: Vec<_> = s
        .drills
        .iter()
        .map(|d| (d.diameter, d.slot_length, d.plated, d.count))
        .collect();
    let slot = Some(mm(2.3));
    assert_eq!(
        drills,
        [
            (mm(0.3), None, true, 2),
            (mm(0.3), slot, true, 1),
            (mm(1.0), None, false, 1)
        ]
    );
    // The thicknesses of two foils are assumed, so the 1.6 mm that the tool table states count.
    assert_eq!(s.thickness.source, ThicknessSource::Board);
    assert_eq!(s.thickness.value, mm(1.6));
    let notes: Vec<_> = s
        .notes
        .iter()
        .map(|n| (&*n.code, n.layer.as_deref()))
        .collect();
    assert_eq!(notes, [("model.statistics.text", Some("SST"))]);
}
