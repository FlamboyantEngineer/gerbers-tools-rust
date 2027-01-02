//! What the files say of lands and holes: the records of [`Board::fabrication`].
use std::fmt::Write as _;

use ecad_model::board::PadShape;
use ecad_model::fabrication::{
    DiameterBasis, Evidence, Flash, HoleFunction, HoleRecord, LandDefinition, LandFunction,
    LandRecord,
};
use ecad_model::geometry::Size;
use ecad_model::layer::Layer;
use ecad_model::stackup::{BuildOptions, EdgeConnector};
use ecad_model::{Board, Design, Owner, Point};
use gerber_tools::odb::{self, Options};
use gerber_tools::{SourceFile, read_group, read_set, write};

#[path = "support/gerber_macro.rs"]
mod gerber_macro;
#[path = "support/odb_files.rs"]
mod odb_files;

fn set(files: &[(&str, &str)]) -> Design {
    let files: Vec<_> = files
        .iter()
        .map(|&(name, text)| SourceFile { name, text })
        .collect();
    read_set(&files)
}

/// A copper layer in millimetres with `body` as its content.
fn copper(body: &str) -> String {
    format!("%FSLAX46Y46*%%MOMM*%{body}M02*")
}

fn top(body: &str) -> Board {
    set(&[("a.gtl", &copper(body))]).board.unwrap()
}

fn only(board: &Board) -> &LandRecord {
    assert_eq!(board.fabrication.lands.len(), 1, "{:?}", board.fabrication);
    &board.fabrication.lands[0]
}

fn flash(board: &Board) -> &Flash {
    only(board).flash.as_ref().unwrap()
}

fn is_about(a: f64, b: f64) -> bool {
    (a - b).abs() < 1e-6
}

/// GT-LAYER-9.1: with several files, the records still name the graphics of their own layer.
#[test]
fn flashes_are_lands_with_their_place_and_pin() {
    let front = copper(
        "%TA.AperFunction,SMDPad,CuDef*%%ADD10R,2X1*%%TA.AperFunction,Conductor*%%ADD11C,0.2*%%TD*%\
         D11*X0Y0D02*X5000000Y0D01*%LR90*%D10*%TO.P,U1,3*%X1000000Y2000000D03*%TD*%",
    );
    let back = copper("%TA.AperFunction,ViaPad*%%ADD10C,0.6*%D10*X7000000Y0D03*");
    let board = set(&[("a.gtl", &front), ("a.gbl", &back)]).board.unwrap();
    let [smd, via] = &board.fabrication.lands[..] else {
        panic!("{:?}", board.fabrication.lands)
    };
    let graphic = |land: &LandRecord| match land.owner {
        Owner::Graphic(i) => board.graphics[i].layer,
        other => panic!("{other:?}"),
    };
    assert_eq!(graphic(smd), Layer::TOP_COPPER);
    assert_eq!(graphic(via), Layer::BOTTOM_COPPER);
    assert_eq!(smd.function, Some(LandFunction::SurfaceMount));
    assert_eq!(smd.definition, Some(LandDefinition::Copper));
    let pin = smd.pin.as_ref().unwrap();
    assert_eq!((pin.designator.as_str(), pin.pad.as_str()), ("U1", "3"));
    let place = smd.flash.as_ref().unwrap();
    assert_eq!(place.position, Point::from_mm(1.0, 2.0));
    assert_eq!(place.shape, Some(PadShape::Rect));
    assert_eq!(place.size, Size::new(2_000_000, 1_000_000));
    assert!(is_about(place.rotation, 90.0));
    assert_eq!((via.function, &via.pin), (Some(LandFunction::Via), &None));
}

/// GT-LAYER-9.2
#[test]
fn aperture_functions_name_the_use_of_a_land() {
    use LandFunction as F;
    let mask = Some(LandDefinition::SolderMask);
    for (function, expected) in [
        ("ComponentPad", Some((Some(F::ThroughHole), None))),
        ("SMDPad,SMDef", Some((Some(F::SurfaceMount), mask))),
        ("BGAPad,SMDef", Some((Some(F::Bga), mask))),
        ("ConnectorPad", Some((Some(F::Connector), None))),
        ("HeatsinkPad", Some((Some(F::Thermal), None))),
        ("ViaPad", Some((Some(F::Via), None))),
        ("TestPad", Some((Some(F::Test), None))),
        ("CastellatedPad", Some((Some(F::Castellated), None))),
        ("FiducialPad,Local", Some((Some(F::Fiducial), None))),
        ("WasherPad", Some((Some(F::Mechanical), None))),
        ("OtherPad,Shield", Some((None, None))),
        ("Conductor", None),
        ("EtchedComponent", None),
        ("NonConductor", None),
        ("ThermalReliefPad", None),
        ("AntiPad", None),
        ("Profile", None),
    ] {
        let board = top(&format!(
            "%TA.AperFunction,{function}*%%ADD10C,1*%D10*X0Y0D03*"
        ));
        let lands = &board.fabrication.lands;
        let found = lands.first().map(|l| (l.function, l.definition));
        assert_eq!(found, expected, "{function}");
    }
    // Without a function it is a land of unknown use.
    let board = top("%ADD10C,1*%D10*X0Y0D03*");
    assert_eq!(
        (only(&board).function, only(&board).definition),
        (None, None)
    );
}

/// GT-LAYER-9.1: blocks, their copies and the transformations.
#[test]
fn copies_of_a_flash_are_lands_of_their_own() {
    let board = top("%TA.AperFunction,SMDPad,CuDef*%%ADD10R,2X1*%%TD*%\
         %ABD20*%D10*X1000000Y0D03*%AB*%\
         D20*X10000000Y0D03*%LR90*%X20000000Y0D03*%LR0*%%LMX*%X30000000Y0D03*%LMN*%\
         %SRX2Y1I5J0*%D10*X0Y5000000D03*%SR*%");
    let lands = &board.fabrication.lands;
    let places: Vec<_> = lands
        .iter()
        .map(|l| {
            let flash = l.flash.as_ref().unwrap();
            assert_eq!(flash.size, Size::new(2_000_000, 1_000_000));
            assert_eq!(l.function, Some(LandFunction::SurfaceMount));
            flash.position
        })
        .collect();
    assert_eq!(
        places,
        [
            (11.0, 0.0),
            (20.0, 1.0),
            (29.0, 0.0),
            (0.0, 5.0),
            (5.0, 5.0)
        ]
        .map(|(x, y)| Point::from_mm(x, y))
    );
    let turned = lands[1].flash.as_ref().unwrap().rotation;
    assert!(is_about(turned.rem_euclid(180.0), 90.0), "{turned}");
    // Each names its own graphic, at its own place.
    for land in lands {
        let Owner::Graphic(i) = land.owner else {
            panic!("{land:?}")
        };
        let centre = board.graphics[i].shape.bbox().center();
        assert_eq!(Some(centre), land.flash.as_ref().map(|f| f.position));
    }
}

/// GT-LAYER-9.3
#[test]
fn a_macro_of_a_known_shape_is_named() {
    let aperture = gerber_macro::round_rect(0.75, 0.25);
    let board = top(&format!("{aperture}D10*X0Y0D03*"));
    let found = flash(&board);
    let Some(PadShape::RoundRect { .. }) = found.shape else {
        panic!("{found:?}")
    };
    let (width, height) = (found.size.width, found.size.height);
    assert!((width - 2_000_000).abs() < 3_000 && (height - 1_000_000).abs() < 3_000);

    // A shape without a name in the model has only a size.
    let board = top("%AMTri*4,1,3,0,0,2,0,0,1,0,0,0*%%ADD10Tri*%D10*X0Y0D03*");
    assert_eq!(flash(&board).shape, None);
}

/// GT-LAYER-9.4, GT-LAYER-9.5, GT-LAYER-9.6
#[test]
fn other_copper_is_no_land() {
    let region = "G36*X0Y0D02*X1000000Y0D01*X0Y1000000D01*X0Y0D01*G37*";
    assert_eq!(top(region).fabrication.lands, []);
    let board = top(&format!("%TA.AperFunction,SMDPad,CuDef*%{region}"));
    assert_eq!(only(&board).function, Some(LandFunction::SurfaceMount));
    assert_eq!(only(&board).flash, None);

    // Dots that paint an area, and a gap.
    let dots = top("%ADD10C,0.04*%D10*X0Y0D03*X40000Y0D03*");
    assert_eq!((dots.graphics.len(), dots.fabrication.lands.len()), (2, 0));
    let gap = top("%ADD10C,3*%%ADD11C,1*%D10*X0Y0D03*%LPC*%D11*X0Y0D03*");
    assert_eq!(flash(&gap).size.width, 3_000_000);

    // The flashes of a negative plane are its gaps.
    let plane = copper(
        "%TF.FileFunction,Copper,L2,Inr*%%TF.FilePolarity,Negative*%%ADD10C,1*%D10*X0Y0D03*",
    );
    let outline = "%FSLAX46Y46*%%MOMM*%%TF.FileFunction,Profile,NP*%%ADD10C,0.1*%D10*X-5000000Y-5000000D02*\
        X5000000D01*Y5000000D01*X-5000000D01*Y-5000000D01*M02*";
    let side = |n: u8, side: &str| {
        copper(&format!(
            "%TF.FileFunction,Copper,L{n},{side}*%%ADD10C,1*%D10*X0Y0D03*"
        ))
    };
    let board = set(&[
        ("1.gbr", &side(1, "Top")),
        ("2.gbr", &plane),
        ("3.gbr", &side(3, "Bot")),
        ("4.gbr", outline),
    ])
    .board
    .unwrap();
    assert_eq!(board.fabrication.lands.len(), 2);
}

const HOLE: &str = "M48\nMETRIC\nT1C1.0\n%\nT1\nX1.0Y1.0\nM30\n";

/// GT-DRILL-7.4, GT-DRILL-7.5
#[test]
fn tools_name_the_use_and_plating_of_their_holes() {
    use HoleFunction as F;
    let drill = "M48\n; #@! TF.FileFunction,MixedPlating,1,2\nMETRIC\n\
        ; #@! TA.AperFunction,Plated,PTH,ViaDrill\nT1C0.3\n\
        ; #@! TA.AperFunction,Plated,PTH,ComponentDrill\nT2C0.8\n\
        ; #@! TA.AperFunction,Plated,PTH,ComponentDrill,PressFit\nT3C0.9\n\
        ; #@! TA.AperFunction,NonPlated,NPTH,MechanicalDrill\nT4C3.0\n\
        ; #@! TA.AperFunction,CastellatedDrill\nT5C0.6\n; #@! TD\nT6C0.3\n%\n\
        T1\nX1.0Y1.0\nT2\nX2.0Y1.0\nT3\nX3.0Y1.0\nT4\nX4.0Y1.0\nT5\nX5.0Y1.0\nT6\nX6.0Y1.0\nM30\n";
    let board = set(&[("a.drl", drill)]).board.unwrap();
    let records = &board.fabrication.holes;
    assert_eq!(board.fabrication.hole_sources, ["a.drl"]);
    for (i, record) in records.iter().enumerate() {
        assert_eq!((record.owner, record.source), (Owner::Hole(i), Some(0)));
        // GT-DRILL-7.8
        assert_eq!(record.basis, DiameterBasis::Unspecified);
        assert_eq!(record.finished, None);
        assert_eq!(record.span, Evidence::Stated);
    }
    let found: Vec<_> = records.iter().map(|r| (r.function, r.plating)).collect();
    assert_eq!(
        found[..4],
        [F::Via, F::Component, F::PressFit, F::Mechanical].map(|f| (Some(f), Evidence::Stated))
    );
    assert_eq!(found[4].0, Some(F::Castellated));
    // The size of the last tool is that of the vias, which says nothing.
    assert_eq!(found[5], (None, Evidence::Unknown));
}

fn record(design: &Design) -> &HoleRecord {
    let records = &design.board.as_ref().unwrap().fabrication.holes;
    assert_eq!(records.len(), 1, "{records:?}");
    &records[0]
}

/// GT-DRILL-7.6
#[test]
fn plating_and_span_are_stated_guessed_or_unknown() {
    use Evidence::{Inferred, Stated, Unknown};
    let stated = HOLE.replace("METRIC", "; #@! TF.FileFunction,Plated,1,2,PTH\nMETRIC");
    for (name, text, plating, span) in [
        ("a.drl", HOLE, Unknown, Unknown),
        ("a-PTH.drl", HOLE, Inferred, Unknown),
        ("a-NPTH.drl", HOLE, Inferred, Unknown),
        ("a.drl", &stated, Stated, Stated),
    ] {
        let design = set(&[(name, text)]);
        let found = record(&design);
        assert_eq!((found.plating, found.span), (plating, span), "{name}");
    }
}

/// GT-DRILL-7.7
#[test]
fn a_gerber_drill_file_completes_the_holes_of_a_program() {
    let gerber = "%FSLAX46Y46*%%MOMM*%%TF.FileFunction,Plated,1,2,PTH,Drill*%\
        %TA.AperFunction,ViaDrill*%%ADD10C,1*%D10*X1000000Y1000000D03*X9000000Y1000000D03*M02*";
    let design = set(&[("a.drl", HOLE), ("a-drl.gbr", gerber)]);
    let board = design.board.as_ref().unwrap();
    let records = &board.fabrication.holes;
    assert_eq!((board.holes.len(), records.len()), (2, 2));
    for (i, r) in records.iter().enumerate() {
        assert_eq!((r.owner, r.source), (Owner::Hole(i), Some(i)));
        assert_eq!(r.function, Some(HoleFunction::Via));
        assert_eq!((r.plating, r.span), (Evidence::Stated, Evidence::Stated));
    }
    assert_eq!(board.fabrication.hole_sources, ["a.drl", "a-drl.gbr"]);
}

/// GT-LAYER-5.3, GT-LAYER-5.4
#[test]
fn a_job_file_states_the_build_of_the_board() {
    let job = |specs: &str| {
        format!(
            r#"{{"GeneralSpecs":{{"LayerNumber":1{specs}}},
            "FilesAttributes":[{{"Path":"b-F_Cu.gtl","FileFunction":"Copper,L1,Top"}}],
            "MaterialStackup":[{{"Type":"Copper","Name":"F.Cu","Thickness":0.035,"Notes":"Rolled"}}]}}"#
        )
    };
    let read = |job: String| {
        let art = copper("%ADD10C,1*%D10*X0Y0D03*");
        let files = [("b.gbrjob", &job), ("b-F_Cu.gtl", &art)]
            .map(|(name, text)| SourceFile { name, text });
        read_group(&files).unwrap().board.unwrap()
    };
    let board = read(job(
        r#","BoardThickness":0.8,"ImpedanceControlled":true,"EdgePlating":true,
        "EdgeConnector":true,"EdgeConnectorBevelled":false"#,
    ));
    assert_eq!(board.fabrication.thickness, Some(800_000));
    assert!(board.build.impedance_controlled && board.build.edge_plating);
    assert_eq!(board.build.edge_connector, EdgeConnector::Plain);
    assert_eq!(
        board.stackup[0].properties.description.as_deref(),
        Some("Rolled")
    );
    // The usual thickness is not one that the file states.
    let silent = read(job(""));
    assert_eq!(silent.thickness, ecad_model::layer::DEFAULT_BOARD_THICKNESS);
    assert_eq!(silent.fabrication.thickness, None);
    assert_eq!(silent.build, BuildOptions::default());
}

/// GT-LAYER-5.5: a profile says that the edge is plated, not where. Written again it says the same.
#[test]
fn a_plated_profile_says_that_the_edge_is_plated() {
    let read = |function: &str| {
        let outline = format!(
            "%FSLAX46Y46*%%MOMM*%%TF.FileFunction,{function}*%%ADD10C,0.1*%D10*X0Y0D02*\
             X5000000D01*Y5000000D01*X0D01*Y0D01*M02*"
        );
        set(&[("b-Edge_Cuts.gbr", &outline)])
    };
    let said = |design: &Design| {
        let mut notes = design.diagnostics.iter();
        notes.any(|d| d.code == "gerber.layers.edge-plating")
    };
    let plated = read("Profile,P");
    let board = plated.board.as_ref().unwrap();
    assert!(board.build.edge_plating && said(&plated));
    assert!(board.outlines.len() == 1 && board.plated_edges.is_empty());
    let bare = read("Profile,NP");
    assert!(!bare.board.as_ref().unwrap().build.edge_plating && !said(&bare));
    for (board, function) in [
        (board, "Profile,P*"),
        (bare.board.as_ref().unwrap(), "Profile,NP*"),
    ] {
        let written = write::layer(board, Layer::BoardOutline, &write::Options::default());
        assert!(written.unwrap().text.contains(function));
    }
}

/// A job of two copper layers and a through drill whose step has `files`.
fn job(files: &[(&str, &str)]) -> Board {
    let mut matrix = "STEP {\nCOL=1\nNAME=PCB\n}\n".to_owned();
    for (i, (name, kind, more)) in [
        ("COMP_+_TOP", "COMPONENT", ""),
        ("TOP", "SIGNAL", ""),
        ("D1", "DIELECTRIC", ""),
        ("BOT", "SIGNAL", ""),
        ("DRILL", "DRILL", "START_NAME=TOP\nEND_NAME=BOT"),
        ("ROUGH", "DRILL", ""),
    ]
    .iter()
    .enumerate()
    {
        let row = i + 1;
        writeln!(
            matrix,
            "LAYER {{\nROW={row}\nCONTEXT=BOARD\nTYPE={kind}\nNAME={name}\n{more}\n}}"
        )
        .unwrap();
    }
    let profile = "UNITS=MM\nS P 0\nOB 0 0 I\nOS 0 10\nOS 10 10\nOS 10 0\nOS 0 0\nOE\nSE\n";
    let mut all = vec![
        ("j/matrix/matrix".to_owned(), matrix),
        ("j/steps/pcb/profile".to_owned(), profile.to_owned()),
    ];
    for (path, text) in files {
        all.push((format!("j/steps/pcb/{path}"), (*text).to_owned()));
    }
    let list = odb_files::as_files(&all);
    let design = odb::read_files("j", &list, &Options::default()).unwrap();
    design.board.unwrap()
}

/// GT-ODB-11.1, GT-ODB-11.3, GT-ODB-11.4
#[test]
fn attributes_name_the_use_of_loose_lands() {
    use LandFunction as F;
    let features = "UNITS=MM\n@0 .smd\n@1 .test_point\n@2 .pad_usage\n@3 .mount_hole\n\
        $0 rect1000x2000\n$1 ths1000x500x0x4x100\n$2 r20\n\
        P 1 1 0 P 0 1;0\nP 2 1 0 P 0 0;0,1\nP 3 1 0 P 0 0;2=1\nP 4 1 0 P 0 0;2=3\nP 5 1 0 P 0 0;3\n\
        P 6 1 0 P 0 0\nP 7 1 1 P 0 0\nP 8 1 2 P 0 0\nP 9 1 0 N 0 0\nL 1 5 2 5 2 P 0\n";
    let board = job(&[("layers/top/features", features)]);
    let lands = &board.fabrication.lands;
    let uses: Vec<_> = lands.iter().map(|l| l.function).collect();
    let expected = [F::SurfaceMount, F::Test, F::Via, F::Fiducial, F::Mechanical];
    assert_eq!(uses[..5], expected.map(Some));
    // One without attributes. The thermal, the dot, the gap and the line are none.
    assert_eq!(uses[5..], [None]);
    let first = lands[0].flash.as_ref().unwrap();
    assert_eq!(first.position, Point::from_mm(1.0, 1.0));
    assert_eq!(first.shape, Some(PadShape::Rect));
    assert_eq!(first.size, Size::new(1_000_000, 2_000_000));
    assert!(is_about(first.rotation.rem_euclid(180.0), 90.0));
    assert_eq!(board.test_points, []);
}

/// GT-ODB-11.2, GT-ODB-11.3, GT-ODB-11.5
#[test]
fn pins_and_vias_have_the_use_that_the_net_list_gives() {
    let read = |mount: char| {
        job(&[
            (
                "eda/data",
                &format!(
                    "UNITS=MM\nLYR top drill bot\nNET A\nSNT TOP T 0 0\nFID C 0 0\nFID H 1 0\n\
                     SNT VIA\nFID C 0 1\nFID H 1 1\nFID C 2 0\n\
                     PKG X 1 0 0 1 1\nPIN 1 T 0 0 0 E {mount}\n"
                ),
            ),
            (
                "layers/comp_+_top/components",
                "UNITS=MM\nCMP 0 5 5 0 N J1 X ;\nTOP 0 5 5 0 N 0 0 1\n",
            ),
            (
                "layers/top/features",
                "UNITS=MM\n$0 r1000\nP 5 5 0 P 0 0\nP 2 2 0 P 0 0\n",
            ),
            ("layers/bot/features", "UNITS=MM\n$0 r1000\nP 2 2 0 P 0 0\n"),
            (
                "layers/drill/features",
                "UNITS=MM\n@0 .drill\n@1 .via_type\n$0 r500\n\
                 P 5 5 0 P 0 0;0=0\nP 2 2 0 P 0 0;0=2,1=1\n",
            ),
        ])
    };
    for (mount, land, hole) in [
        ('T', LandFunction::ThroughHole, HoleFunction::Component),
        ('P', LandFunction::ThroughHole, HoleFunction::PressFit),
        ('H', LandFunction::Mechanical, HoleFunction::Mechanical),
    ] {
        let board = read(mount);
        assert_eq!((board.pads.len(), board.vias.len()), (1, 1));
        let land_of = |owner| {
            let mut found = board.fabrication.lands.iter().filter(|l| l.owner == owner);
            let one = found.next().unwrap().function;
            assert!(found.next().is_none());
            one
        };
        let hole_of = |owner| {
            let found = board.fabrication.holes.iter().find(|h| h.owner == owner);
            let found = found.unwrap();
            assert_eq!(
                (found.plating, found.span),
                (Evidence::Stated, Evidence::Stated)
            );
            found.function
        };
        assert_eq!(land_of(Owner::Pad(0)), Some(land), "{mount}");
        assert_eq!(land_of(Owner::Via(0)), Some(LandFunction::Via));
        assert_eq!(hole_of(Owner::Pad(0)), Some(hole), "{mount}");
        assert_eq!(hole_of(Owner::Via(0)), Some(HoleFunction::Microvia));
    }
}

/// GT-ODB-11.5, GT-ODB-11.6, GT-ODB-11.7
#[test]
fn tool_tables_tell_which_diameter_a_hole_has() {
    use DiameterBasis::{Drilled, Finished, Unspecified};
    let tool = |n: u8, sizes: &str| format!("TOOLS {{\nNUM={n}\nTYPE=PLATED\n{sizes}\n}}\n");
    let tools = [
        "UNITS=MM\n".to_owned(),
        tool(1, "FINISH_SIZE=500\nDRILL_SIZE=600"),
        tool(2, "FINISH_SIZE=700\nDRILL_SIZE=800"),
        tool(3, "FINISH_SIZE=0\nDRILL_SIZE=0"),
        tool(4, "TYPE2=PRESS_FIT\nFINISH_SIZE=1100\nDRILL_SIZE=1200"),
        tool(5, "TYPE2=LASER\nFINISH_SIZE=1300\nDRILL_SIZE=1300"),
    ]
    .concat();
    let board = job(&[
        ("layers/drill/tools", &tools),
        (
            "layers/drill/features",
            "UNITS=MM\n$0 r500\n$1 r800\n$2 r900\n$3 r1000\n$4 r1300\n\
             P 1 1 0 P 1 0\nP 2 1 1 P 2 0\nP 3 1 2 P 3 0\nP 4 1 3 P 4 0\nP 5 1 4 P 5 0\n\
             P 6 1 0 P 0 0\n",
        ),
        (
            "layers/rough/features",
            "UNITS=MM\n$0 r500\nP 8 8 0 P 0 0\n",
        ),
    ]);
    let records = &board.fabrication.holes;
    let found: Vec<_> = records.iter().map(|h| (h.basis, h.finished)).collect();
    assert_eq!(
        found,
        [
            (Finished, None),
            (Drilled, Some(700_000)),
            (Unspecified, None),
            (Unspecified, Some(1_100_000)),
            (Finished, None),
            // The feature names no tool, and only one tool has its size.
            (Finished, None),
            (Unspecified, None),
        ]
    );
    let uses: Vec<_> = records.iter().map(|h| h.function).collect();
    assert_eq!(
        uses[3..5],
        [HoleFunction::PressFit, HoleFunction::Microvia].map(Some)
    );
    assert_eq!((uses[0], uses[6]), (None, None));
    // The second drill layer does not say where it ends, nor is there anything on plating.
    let last = &records[6];
    assert_eq!(
        (last.plating, last.span),
        (Evidence::Unknown, Evidence::Unknown)
    );
    let sources = &board.fabrication.hole_sources;
    assert_eq!(sources[last.source.unwrap()].to_uppercase(), "ROUGH");
}

/// GT-ODB-10.4, GT-ODB-10.5
#[test]
fn a_job_tells_a_stated_thickness_from_a_usual_one() {
    let silent = job(&[]);
    assert_eq!(silent.fabrication.thickness, None);
    for text in [
        "UNITS=MM\n.board_thickness=800\n",
        "UNITS=INCH\n.board_thickness=31.49606\n",
    ] {
        let board = job(&[("attrlist", text)]);
        assert_eq!(
            (board.fabrication.thickness, board.thickness),
            (Some(800_000), 800_000)
        );
    }
    // Only the top copper has a thickness of its own.
    let board = job(&[
        ("layers/d1/attrlist", "UNITS=MM\n.layer_dielectric=0.7\n"),
        ("layers/top/attrlist", "UNITS=MM\n.copper_weight=18\n"),
    ]);
    assert_eq!(
        (board.fabrication.thickness, board.stackup.len()),
        (None, 3)
    );
    assert_eq!(board.fabrication.assumed_layers, [2]);
}

/// GT-ODB-8.1: a pad with an oval symbol on a drill layer is a slot, turned with the pad.
#[test]
fn an_oval_pad_of_a_drill_layer_is_a_slot() {
    let features = "UNITS=MM\n$0 oval4000x1500\n$1 oval1500x4000\n$2 oval900x900\n\
        P 2 2 0 P 0 0\nP 9 2 0 P 0 8 90\nP 15 2 1 P 0 0\nP 20 2 2 P 0 0\n";
    let board = job(&[("layers/drill/features", features)]);
    let found: Vec<_> = board
        .holes
        .iter()
        .map(|h| (h.position, h.drill.diameter, h.drill.slot_length))
        .collect();
    let at = |x: i64| Point::new(x * 1_000_000, 2_000_000);
    assert_eq!(
        found,
        [
            (at(2), 1_500_000, Some(4_000_000)),
            (at(9), 1_500_000, Some(4_000_000)),
            (at(15), 1_500_000, Some(4_000_000)),
            (at(20), 900_000, None),
        ]
    );
    let angles = board
        .holes
        .iter()
        .map(|h| h.drill.slot_rotation.rem_euclid(180.0));
    let is_across: Vec<_> = angles.map(|angle| is_about(angle, 90.0)).collect();
    assert_eq!(is_across[..3], [false, true, true]);
}

/// GT-ODB-5.4: a mirrored pad is turned first and mirrored after that, by any angle and by quarter turns.
#[test]
fn a_mirrored_pad_is_turned_before_the_mirror() {
    let features = "UNITS=MM\n$0 rect2000x1000\n$1 oval2000x1000\n\
        P 2 2 0 P 0 9 30\nP 6 2 1 P 0 8 30\nP 9 2 0 P 0 5\n";
    let board = job(&[("layers/bot/features", features)]);
    let turned: Vec<_> = board
        .fabrication
        .lands
        .iter()
        .map(|l| {
            let flash = l.flash.as_ref().unwrap();
            flash.rotation.rem_euclid(180.0)
        })
        .collect();
    assert_eq!(turned.len(), 3);
    for (found, expected) in turned.into_iter().zip([30.0, 150.0, 90.0]) {
        assert!(is_about(found, expected), "{found} is not {expected}");
    }
}

/// GT-ODB-7.5: a line without a net is a track when the net list calls it a trace, and a drawing when it does not.
#[test]
fn a_trace_without_a_net_is_a_track() {
    let board = job(&[
        (
            "eda/data",
            "UNITS=MM\nLYR top\nNET $NONE$\nSNT TRC\nFID C 0 0\nNET A\nSNT TRC\nFID C 0 1\n",
        ),
        (
            "layers/top/features",
            "UNITS=MM\n$0 r200\nL 1 1 2 1 0 P 0\nL 1 2 2 2 0 P 0\nL 1 3 2 3 0 P 0\n",
        ),
    ]);
    let nets: Vec<_> = board.tracks.iter().map(|t| t.net.is_some()).collect();
    assert_eq!(nets, [false, true]);
}

/// GT-ODB-11.2, GT-ODB-11.5: a hole that only is taken to be plated does not tell what it is for.
#[test]
fn an_assumed_plating_names_no_use() {
    let read = |drill: &str| {
        job(&[
            (
                "eda/data",
                &format!(
                    "UNITS=MM\nLYR top {drill}\nNET A\nSNT TOP T 0 0\nFID C 0 0\nFID H 1 0\n\
                     PKG X 1 0 0 1 1\nPIN 1 T 0 0 0 U U\n"
                ),
            ),
            (
                "layers/comp_+_top/components",
                "UNITS=MM\nCMP 0 5 5 0 N J1 X ;\nTOP 0 5 5 0 N 0 0 1\n",
            ),
            ("layers/top/features", "UNITS=MM\n$0 r1000\nP 5 5 0 P 0 0\n"),
            (
                &format!("layers/{drill}/features"),
                if drill == "drill" {
                    "UNITS=MM\n@0 .drill\n$0 r500\nP 5 5 0 P 0 0;0=0\n"
                } else {
                    "UNITS=MM\n$0 r500\nP 5 5 0 P 0 0\n"
                },
            ),
        ])
    };
    let uses = |board: &Board| {
        let records = &board.fabrication;
        let land = records.lands.first().and_then(|l| l.function);
        (land, records.holes[0].function)
    };
    let stated = read("drill");
    let expected = (
        Some(LandFunction::ThroughHole),
        Some(HoleFunction::Component),
    );
    assert_eq!(uses(&stated), expected);
    let assumed = read("rough");
    assert_eq!(assumed.fabrication.holes[0].plating, Evidence::Unknown);
    assert_eq!(uses(&assumed), (None, None));
}
