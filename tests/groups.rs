//! Fabrication group discovery and loading using synthetic workspace files.
use ecad_model::layer::{Layer, Side};
use gerber_tools::{SourceFile, group_files, read_group};
use std::sync::Arc;

fn names(files: &[&str]) -> Vec<String> {
    let mut names: Vec<_> = files.iter().map(|s| (*s).to_owned()).collect();
    names.sort();
    names
}

#[test]
fn job_preserves_layer_order_and_only_attaches_matching_drills() {
    let paths = names(&[
        "fab/control-job.gbrjob",
        "fab/board.gbr",
        "fab/layers/Paste.gbr",
        "fab/ink.gbr",
        "fab/board-PTH.xln",
        "fab/CONTROL-NPTH.drl",
        "fab/unrelated.drl",
        "other/control.drl",
        "fab/unused.gbr",
        "summary.txt",
    ]);
    let job = "\u{feff}".to_owned()
        + r#"{"FilesAttributes":[
        {"Path":"ink.gbr","FileFunction":"Legend,Bot"},
        {"Path":"./layers\\paste.gbr","FileFunction":["SolderPaste","Top"]},
        {"Path":"board.gbr","FileFunction":"Copper,L1,Top"},
        {"Path":"missing.gbr"},
        {"Path":"ink.gbr","FileFunction":"Legend,Bot"}
    ]}"#;
    let mut reads = Vec::new();
    let sets = group_files(&paths, |p| {
        reads.push(p.to_owned());
        Some(Arc::new(job.as_bytes().to_vec()))
    });
    assert_eq!(reads, ["fab/control-job.gbrjob"]);
    let group = sets.iter().find(|g| g.name == "control").unwrap();
    assert_eq!(
        group.documents,
        [
            "fab/control-job.gbrjob",
            "fab/ink.gbr",
            "fab/layers/Paste.gbr",
            "fab/board.gbr",
            "fab/CONTROL-NPTH.drl",
            "fab/board-PTH.xln"
        ]
    );
    let plot = "%FSLAX24Y24*%%MOMM*%%ADD10C,1*%D10*X200000Y100000D03*M02*";
    let bottom = format!("%TF.FileFunction,Copper,L2,Bot*%{plot}");
    let sources: Vec<_> = group
        .documents
        .iter()
        .map(|path| SourceFile {
            name: path,
            text: match path.as_str() {
                "fab/control-job.gbrjob" => &job,
                "fab/board.gbr" => &bottom,
                "fab/CONTROL-NPTH.drl" | "fab/board-PTH.xln" => {
                    "M48\nMETRIC\nT01C1.6\n%\nT01\nX20.0Y10.0\nM30\n"
                }
                _ => plot,
            },
        })
        .collect();
    let board = read_group(&sources).unwrap().board.unwrap();
    assert_eq!(
        board.layers.iter().map(|l| l.layer).collect::<Vec<_>>(),
        [
            Layer::Silkscreen(Side::Bottom),
            Layer::SolderPaste(Side::Top),
            Layer::BOTTOM_COPPER,
            // Both drill files draw the one drill layer, listed once.
            Layer::Drill
        ]
    );
    assert_eq!(board.layers[1].name, "layers/Paste.gbr");
    assert_eq!(board.holes.len(), 2);
    assert!(!board.holes[0].drill.plated && board.holes[1].drill.plated);
}

#[test]
fn jobs_share_artwork_and_reject_unsafe_or_ambiguous_references() {
    let paths = names(&[
        "jobs/a.gbrjob",
        "jobs/b.gbrjob",
        "shared.GTL",
        "x.GBL",
        "X.GBL",
        "safe.gto",
        "jobs/sub.gbr",
        "jobs/README.txt",
        "../bad.gbrjob",
    ]);
    let job = br#"{"FilesAttributes":[
        {"Path":"../shared.gtl"},{"Path":"../x.gbl"},{"Path":"../X.GBL"},
        {"Path":"../../safe.gto"},{"Path":"/safe.gto"},{"Path":"C:\\safe.gto"},
        {"Path":"../jobs/b.gbrjob"},{"Path":"README.txt"},{"Path":"./sub.gbr"},{}
    ]}"#;
    let groups = group_files(&paths, |path| {
        assert!(path.starts_with("jobs/"));
        Some(Arc::new(job.to_vec()))
    });
    for name in ["jobs/a.gbrjob", "jobs/b.gbrjob"] {
        let group = groups.iter().find(|g| g.path == name).unwrap();
        assert_eq!(
            group.documents,
            [name, "shared.GTL", "X.GBL", "jobs/sub.gbr"]
        );
    }
}

#[test]
fn a_broken_job_does_not_claim_its_neighbors() {
    let paths = names(&["broken.gbrjob", "broken.gtl", "broken-pth.drl"]);
    for (text, error) in [
        ("{", "valid JSON"),
        ("{}", "FilesAttributes"),
        (
            r#"{"FilesAttributes":[{"Path":"missing.gbr"}]}"#,
            "no available",
        ),
    ] {
        let sets = group_files(&paths, |_| Some(Arc::new(text.as_bytes().to_vec())));
        assert_eq!(sets.len(), 2);
        assert!(sets.iter().any(|g| g.documents == ["broken.gbrjob"]));
        assert!(
            read_group(&[SourceFile {
                name: "broken.gbrjob",
                text
            }])
            .unwrap_err()
            .contains(error)
        );
    }
}

#[test]
fn loose_boards_group_by_repeated_stems_and_generic_files_by_folder() {
    let mut files = names(&[
        "pair/control.GTL",
        "pair/control.GP3",
        "pair/control.GBL",
        "pair/misc.gbr",
        "plots/top.gtl",
        "plots/bottom.gbl",
        "plots/outline.gko",
    ]);
    for suffix in [
        "F_Cu",
        "B_CrtYd",
        "F_Courtyard",
        "User_1",
        "User_Drawings",
        "Cmts_User",
        "PTH-drl_map",
        "Edge_Cuts",
        "In2.Cu",
        "Margin",
    ] {
        files.push(format!("pair/sensor-{suffix}.gbr"));
    }
    files.sort();
    let sets = group_files(&files, |_| panic!("discovery should not read artwork"));
    assert_eq!(sets.len(), 4);
    for (name, count) in [("control", 3), ("misc", 1), ("sensor", 10), ("plots", 3)] {
        let set = sets.iter().find(|g| g.name == name).unwrap();
        assert_eq!(set.documents.len(), count);
        assert_eq!(set.path, set.documents[0]);
    }
}

/// GB23 and GB4: the job's general specs and file polarity reach the board.
#[test]
fn job_specs_and_polarity_reach_the_board() {
    let job = r#"{"GeneralSpecs":{"LayerNumber":4,"BoardThickness":1.2,"Finish":"ENIG"},
        "FilesAttributes":[
        {"Path":"b-F_Cu.gbr","FileFunction":"Copper,L1,Top","FilePolarity":"Positive"},
        {"Path":"b-In1_Cu.gbr","FileFunction":"Copper,L2,Inr","FilePolarity":"Negative"}
    ]}"#;
    let plot = "%FSLAX24Y24*%%MOMM*%%ADD10C,1*%D10*X0Y0D03*M02*";
    let board = read_group(&[
        SourceFile {
            name: "b-job.gbrjob",
            text: job,
        },
        SourceFile {
            name: "b-F_Cu.gbr",
            text: plot,
        },
        SourceFile {
            name: "b-In1_Cu.gbr",
            text: plot,
        },
    ])
    .unwrap()
    .board
    .unwrap();
    assert_eq!(board.copper_layer_count, 4);
    assert_eq!(board.thickness, 1_200_000);
    assert_eq!(board.finish.as_deref(), Some("ENIG"));
    assert_eq!(board.negative_planes, [Layer::Copper(1)]);
}

/// GB17: Altium NC drill `.TXT` files and `.dim`/`.top` artwork join their board.
#[test]
fn altium_drills_and_legacy_extensions_join_the_board() {
    let paths = names(&[
        "fab/board.GTL",
        "fab/board.GBL",
        "fab/board.GKO",
        "fab/board.TXT",
        "fab/board-RoundHoles.TXT",
        "fab/board.drl",
        "fab/board.dim",
        "fab/board.top",
        "fab/notes.txt",
        "readme.txt",
    ]);
    let sets = group_files(&paths, |_| None);
    assert_eq!(sets.len(), 1);
    let docs = &sets[0].documents;
    for name in [
        "fab/board.TXT",
        "fab/board-RoundHoles.TXT",
        "fab/board.dim",
        "fab/board.top",
    ] {
        assert!(docs.iter().any(|d| d == name), "{name}: {docs:?}");
    }
    assert!(!docs.iter().any(|d| d.ends_with("notes.txt")));
    assert_eq!(docs.len(), 8);
}

/// GB2 (round 3): KiCad's blind and buried drill files (`-front-in1`, `-in1-in2`,
/// `-in2-back`) and their maps belong to the board of the job that lists only the Gerbers.
#[test]
fn job_attaches_layer_pair_drill_files() {
    let paths = names(&[
        "out/board-job.gbrjob",
        "out/board-F_Cu.gbr",
        "out/board-B_Cu.gbr",
        "out/board-In1_Cu.gbr",
        "out/board-In2_Cu.gbr",
        "out/board-Edge_Cuts.gbr",
        "out/board-PTH.drl",
        "out/board-NPTH.drl",
        "out/board-front-in1.drl",
        "out/board-in1-in2.drl",
        "out/board-in2-back.drl",
        "out/board-front-in1-drl_map.gbr",
        "out/other-1-2.drl",
    ]);
    let job = br#"{"FilesAttributes":[
      {"Path":"board-F_Cu.gbr","FileFunction":"Copper,L1,Top"},
      {"Path":"board-In1_Cu.gbr","FileFunction":"Copper,L2,Inr"},
      {"Path":"board-In2_Cu.gbr","FileFunction":"Copper,L3,Inr"},
      {"Path":"board-B_Cu.gbr","FileFunction":"Copper,L4,Bot"},
      {"Path":"board-Edge_Cuts.gbr","FileFunction":"Profile,NP"}]}"#;
    let sets = group_files(&paths, |_| Some(Arc::new(job.to_vec())));
    let board = sets.iter().find(|g| g.name == "board").unwrap();
    for drill in [
        "out/board-PTH.drl",
        "out/board-NPTH.drl",
        "out/board-front-in1.drl",
        "out/board-in1-in2.drl",
        "out/board-in2-back.drl",
    ] {
        assert!(
            board.documents.iter().any(|d| d == drill),
            "{drill}: {sets:?}"
        );
    }
    assert!(
        !board.documents.iter().any(|d| d == "out/other-1-2.drl"),
        "{sets:?}"
    );
    let rest: Vec<_> = sets.iter().filter(|g| g.name != "board").collect();
    assert_eq!(rest.len(), 1, "{sets:?}");
    assert_eq!(
        rest[0].documents,
        ["out/board-front-in1-drl_map.gbr", "out/other-1-2.drl"]
    );
}
