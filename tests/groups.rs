//! Fabrication group discovery and loading using synthetic workspace files.
use ecad_model::layer::{Layer, Side};
use ecad_model::{Board, Design};
use gerber_tools::ipc356::TestPoint;
use gerber_tools::{
    Error, GerberGroup, SetOptions, SourceFile, group_files, group_files_with, open_group_with,
    read_group,
};

/// The design of a group in memory, and the records of its netlists.
fn read_with_points(files: &[SourceFile<'_>]) -> Result<(Design, Vec<TestPoint>), Error> {
    let documents: Vec<String> = files.iter().map(|f| f.name.to_owned()).collect();
    let group = GerberGroup {
        path: documents[0].clone(),
        name: String::new(),
        documents,
    };
    let find = |path: &str| files.iter().find(|f| f.name == path);
    let mut source = |path: &str| Ok(find(path).map(|f| f.text.into()));
    let set = open_group_with(&group, &mut source, &SetOptions::default())?;
    let netlists = set.netlist.into_iter().flat_map(|n| n.netlists);
    let points = netlists.flat_map(|n| n.netlist.points).collect();
    Ok((set.design, points))
}

fn job_board<'a>(group: &'a GerberGroup, text: impl Fn(&str) -> &'a str) -> Board {
    let sources: Vec<_> = group
        .documents
        .iter()
        .map(|path| SourceFile {
            name: path,
            text: text(path),
        })
        .collect();
    read_group(&sources).unwrap().board.unwrap()
}

fn names(files: &[&str]) -> Vec<String> {
    let mut names: Vec<_> = files.iter().map(|s| (*s).to_owned()).collect();
    names.sort();
    names
}

#[test]
fn loose_netlists_keep_their_first_spelling_and_stay_in_their_folder() {
    let paths = [
        r".\fab\board.ipc",
        "fab/board.ipc",
        "fab//./board.d356",
        "/fab/board.ipc",
        "//fab/./board.ipc",
    ];
    let groups = group_files(&paths, &mut |_: &str| Ok(None));
    assert_eq!(groups.len(), 2);
    assert_eq!(groups[0].documents, [paths[3]]);
    assert_eq!(groups[1].documents, [paths[2], paths[0]]);
}

#[test]
fn manifest_keeps_matching_altium_sibling_drills_and_test_points() {
    let job = r#"{"FilesAttributes":[{"Path":"Board_A_Copper_Signal_Top.gbr","FileFunction":"Copper,L1,Top"}]}"#;
    let files = [
        SourceFile {
            name: "fab/Gerber/Board_A.gbrjob",
            text: job,
        },
        SourceFile {
            name: "fab/Gerber/Board_A_Copper_Signal_Top.gbr",
            text: "%FSLAX46Y46*%%MOMM*%%ADD10C,1*%D10*X1000000Y1000000D03*M02*",
        },
        SourceFile {
            name: "fab/NC Drill/Board_A.TXT",
            text: "METRIC,TZ\nT1C0.3\nX1000Y1000\nM30\n",
        },
        SourceFile {
            name: "fab/Test Points/Fabrication Testpoint Report for Board_A.ipc",
            text: "P  UNITS SI\n327SIG              U1    -1          A01X+001000Y+001000\n999\n",
        },
    ];
    let paths = files.map(|f| f.name.to_owned());
    let groups = group_files(&paths, &mut |_: &str| Ok(Some(job.as_bytes().to_vec())));
    assert_eq!(groups.len(), 1, "{groups:?}");
    assert_eq!(groups[0].documents, paths);
    let (design, points) = read_with_points(&files).unwrap();
    let board = design.board.unwrap();
    assert_eq!(board.holes.len(), 1);
    assert_eq!(points.len(), 1);
    assert_eq!(points[0].net.as_deref(), Some("SIG"));
    assert_eq!(board.nets[board.graphics[0].net.unwrap()].name, "SIG");
}

fn jobs_for_top_copper(paths: &[String], suffix: &str) -> Vec<GerberGroup> {
    group_files(paths, &mut |path: &str| {
        let stem = path.strip_suffix("-job.gbrjob").unwrap();
        let job = format!(r#"{{"FilesAttributes":[{{"Path":"{stem}{suffix}"}}]}}"#);
        Ok(Some(job.into_bytes()))
    })
}

/// GT-GROUP-1.3, 3.3: keep a plating word when it is part of the artwork stem.
#[test]
fn exact_board_stem_can_end_in_a_drill_word() {
    let drills = ["amp-PTH-drl.gbr", "amp-PTH.TXT", "amp-PTH.drl"];
    for suffix in ["-F_Cu.gbr", ".gtl"] {
        let top = format!("amp{suffix}");
        let other = format!("amp-PTH{suffix}");
        let mut paths = names(&["amp-job.gbrjob", &top]);
        paths.extend(drills.map(str::to_owned));
        let short = jobs_for_top_copper(&paths, suffix);
        assert_eq!(short.len(), 1);
        assert_eq!(&short[0].documents[2..], drills);
        paths.extend(names(&["amp-PTH-job.gbrjob", &other]));
        let groups = jobs_for_top_copper(&paths, suffix);
        assert_eq!(groups.len(), 2, "{groups:?}");
        let short = groups.iter().find(|g| g.name == "amp").unwrap();
        assert_eq!(short.documents, ["amp-job.gbrjob", &top]);
        let exact = groups.iter().find(|g| g.name == "amp-PTH").unwrap();
        assert_eq!(&exact.documents[2..], drills);
    }
}

/// GT-GROUP-3.3: different jobs can name the same board through their listed layers.
#[test]
fn jobs_with_artwork_in_subfolders_share_only_exact_companions() {
    let paths = [
        "a.gbrjob",
        "b.gbrjob",
        "c.gbrjob",
        "layers/amp.gtl",
        "layers/amp-PTH.gtl",
        "amp-PTH.drl",
        "amp-PTH.ipc",
        "amp.ipc",
    ];
    let groups = group_files(&paths, &mut |job: &str| {
        let board = if job == paths[0] { "amp" } else { "amp-PTH" };
        let text = format!(r#"{{"FilesAttributes":[{{"Path":"layers/{board}.gtl"}}]}}"#);
        Ok(Some(text.into_bytes()))
    });
    assert_eq!(groups.len(), 3);
    assert_eq!(groups[0].documents, [paths[0], paths[3], paths[7]]);
    for i in [1, 2] {
        assert_eq!(
            groups[i].documents,
            [paths[i], paths[4], paths[5], paths[6]]
        );
    }
}

/// GT-GROUP-2.3: a plating suffix can belong to a netlist's board name too.
#[test]
fn netlists_match_the_longest_loose_board_name() {
    let paths = [
        "amp.gbl",
        "amp.gtl",
        "amp.ipc",
        "amp-PTH.gbl",
        "amp-PTH.gtl",
        "AMP-pth.d356",
    ];
    let groups = group_files(&paths, &mut |_: &str| Ok(None));
    assert_eq!(groups.len(), 2);
    assert_eq!(groups[0].documents, paths[3..]);
    assert_eq!(groups[1].documents, paths[..3]);

    // Without that board, the shorter match is still available.
    let other = [paths[0], paths[1], paths[5], "psu.gbl", "psu.gtl"];
    let groups = group_files(&other, &mut |_: &str| Ok(None));
    assert_eq!(groups.len(), 2);
    assert_eq!(groups[0].documents, other[..3]);
    assert_eq!(groups[1].documents, other[3..]);
}

#[test]
fn a_known_non_drill_needs_an_explicit_job_function() {
    let paths = [
        r"fab\amp-job.gbrjob",
        r"fab\amp.gtl",
        r"fab\amp.txt",
        r"fab\amp-PTH.txt",
    ];
    for explicit in [false, true] {
        let extra = if explicit {
            r#",{"Path":"amp.txt","FileFunction":"Copper,L2,Bot"}"#
        } else {
            ""
        };
        let job = format!(r#"{{"FilesAttributes":[{{"Path":"amp.gtl"}}{extra}]}}"#);
        let groups = group_files_with(
            &paths,
            &mut |_: &str| Ok(Some(job.clone().into_bytes())),
            |path| path != paths[2],
        );
        assert_eq!(groups.len(), 1);
        let documents = &groups[0].documents;
        assert_eq!(documents.iter().any(|path| path == paths[2]), explicit);
        assert_eq!(documents.last().map(String::as_str), Some(paths[3]));
    }
}

#[test]
fn exact_board_stem_keeps_drills_out_of_a_shorter_job() {
    let paths = names(&[
        "amp-job.gbrjob",
        "amp-F_Cu.gbr",
        "amp_1_2-job.gbrjob",
        "amp_1_2-F_Cu.gbr",
        "amp_1_2-PTH.drl",
        "amp-front-in1.drl",
    ]);
    let groups = jobs_for_top_copper(&paths, "-F_Cu.gbr");
    assert_eq!(groups.len(), 2);
    for (stem, drill) in [("amp", "amp-front-in1.drl"), ("amp_1_2", "amp_1_2-PTH.drl")] {
        let group = groups.iter().find(|g| g.name == stem).unwrap();
        assert_eq!(group.documents.len(), 3, "{groups:?}");
        assert_eq!(group.documents[2], drill);
    }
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
    let sets = group_files(&paths, &mut |p: &str| {
        reads.push(p.to_owned());
        Ok(Some(job.as_bytes().to_vec()))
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
    let board = job_board(group, |path| match path {
        "fab/control-job.gbrjob" => &job,
        "fab/board.gbr" => &bottom,
        "fab/CONTROL-NPTH.drl" | "fab/board-PTH.xln" => {
            "M48\nMETRIC\nT01C1.6\n%\nT01\nX20.0Y10.0\nM30\n"
        }
        _ => plot,
    });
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
fn a_job_cannot_claim_another_boards_netlist_by_fallback() {
    let mut paths = names(&["a.gbrjob", "a.gtl", "b.gbrjob", "b.gtl", "b.d356"]);
    let discover = |paths: &[String]| {
        group_files(paths, &mut |p: &str| {
            let layer = p.replace(".gbrjob", ".gtl");
            let job = format!(r#"{{"FilesAttributes":[{{"Path":"{layer}"}}]}}"#);
            Ok(Some(job.into_bytes()))
        })
    };
    for _ in 0..2 {
        let sets = discover(&paths);
        assert_eq!(sets.len(), 2);
        assert_eq!(sets[0].documents, ["a.gbrjob", "a.gtl"]);
        assert_eq!(sets[1].documents, ["b.gbrjob", "b.gtl", "b.d356"]);
        paths.reverse();
    }

    // A loose board can also be the exact match.
    paths.retain(|p| p != "b.gbrjob");
    let sets = discover(&paths);
    assert_eq!(sets[0].documents, ["a.gbrjob", "a.gtl"]);
    assert_eq!(sets[1].documents, ["b.gtl", "b.d356"]);
    // The fallback still works if the folder really only has one board.
    paths.retain(|p| p != "b.gtl");
    let sets = discover(&paths);
    assert_eq!(sets.len(), 1);
    assert_eq!(sets[0].documents, ["a.gbrjob", "a.gtl", "b.d356"]);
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
    let groups = group_files(&paths, &mut |path: &str| {
        assert!(
            path.starts_with("jobs/") || path == "../bad.gbrjob",
            "{path}"
        );
        Ok(path.starts_with("jobs/").then(|| job.to_vec()))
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
        let sets = group_files(&paths, &mut |_: &str| Ok(Some(text.as_bytes().to_vec())));
        assert_eq!(sets.len(), 2);
        assert!(sets.iter().any(|g| g.documents == ["broken.gbrjob"]));
        assert!(
            read_group(&[SourceFile {
                name: "broken.gbrjob",
                text
            }])
            .unwrap_err()
            .to_string()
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
    let sets = group_files(&files, &mut |_: &str| {
        panic!("discovery should not read artwork")
    });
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
    let sets = group_files(&paths, &mut |_: &str| Ok(None));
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

/// G6-5: an `OrCAD` Layout set (copper, mask, silkscreen, paste and assembly files by
/// extension, `.tap` drills) is one board, and each file gets its layer.
#[test]
fn orcad_layout_sets_are_one_board() {
    let paths = names(&[
        "out/board.TOP",
        "out/board.BOT",
        "out/board.SMT",
        "out/board.SMB",
        "out/board.SST",
        "out/board.SPT",
        "out/board.AST",
        "out/board.tap",
    ]);
    let sets = group_files(&paths, &mut |_: &str| Ok(None));
    assert_eq!(sets.len(), 1, "{sets:?}");
    let mut docs = sets[0].documents.clone();
    docs.sort();
    assert_eq!(docs, paths);
    let plot = "%FSLAX24Y24*%%MOMM*%%ADD10C,1*%D10*X0Y0D03*M02*";
    let drill = "M48\nMETRIC\nT1C0.3\n%\nT1\nX0.0Y0.0\nM30\n";
    let files: Vec<SourceFile<'_>> = paths
        .iter()
        .map(|name| SourceFile {
            name,
            text: if name.contains(".tap") { drill } else { plot },
        })
        .collect();
    let board = read_group(&files).unwrap().board.unwrap();
    for layer in [
        Layer::TOP_COPPER,
        Layer::BOTTOM_COPPER,
        Layer::SolderMask(Side::Top),
        Layer::SolderMask(Side::Bottom),
        Layer::Silkscreen(Side::Top),
        Layer::SolderPaste(Side::Top),
        Layer::Fabrication(Side::Top),
    ] {
        assert!(
            board.layers.iter().any(|l| l.layer == layer),
            "{layer:?}: {:?}",
            board.layers
        );
    }
    assert_eq!(board.holes.len(), 1);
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
    let sets = group_files(&paths, &mut |_: &str| Ok(Some(job.to_vec())));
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

/// G4-3: a board name that ends in two numbers (`amp_1_2`) is not a layer pair: its drill
/// files join the job, and without a job the folder stays one board.
#[test]
fn board_names_ending_in_numbers_keep_their_drills() {
    let mut paths = names(&[
        "out/amp_1_2-job.gbrjob",
        "out/amp_1_2-F_Cu.gbr",
        "out/amp_1_2-B_Cu.gbr",
        "out/amp_1_2-F_Mask.gbr",
        "out/amp_1_2-Edge_Cuts.gbr",
        "out/amp_1_2-PTH.drl",
        "out/amp_1_2-NPTH.drl",
        "out/amp_1_2-in1-in2.drl",
    ]);
    let job = br#"{"FilesAttributes":[
      {"Path":"amp_1_2-F_Cu.gbr","FileFunction":"Copper,L1,Top"},
      {"Path":"amp_1_2-B_Cu.gbr","FileFunction":"Copper,L2,Bot"},
      {"Path":"amp_1_2-F_Mask.gbr","FileFunction":"SolderMask,Top"},
      {"Path":"amp_1_2-Edge_Cuts.gbr","FileFunction":"Profile"}]}"#;
    let sets = group_files(&paths, &mut |_: &str| Ok(Some(job.to_vec())));
    assert_eq!(sets.len(), 1, "{sets:?}");
    assert_eq!(sets[0].name, "amp_1_2");
    assert_eq!(sets[0].documents.len(), 8, "{sets:?}");
    // Without the job.
    paths.retain(|p| !p.ends_with(".gbrjob"));
    let sets = group_files(&paths, &mut |_: &str| Ok(None));
    assert_eq!(sets.len(), 1, "{sets:?}");
    assert_eq!(sets[0].name, "amp_1_2");
    assert_eq!(sets[0].documents.len(), 7, "{sets:?}");
}

/// G4-7: KiCad's Gerber X2 drill files (`<board>-PTH-drl.gbr`) join the job, and the board
/// opened from the job has their holes.
#[test]
fn job_attaches_gerber_drill_files() {
    let paths = names(&[
        "out/board-job.gbrjob",
        "out/board-F_Cu.gbr",
        "out/board-Edge_Cuts.gbr",
        "out/board-PTH-drl.gbr",
        "out/board-NPTH-drl.gbr",
        "out/board-PTH-drl_map.gbr",
    ]);
    let job = r#"{"FilesAttributes":[
      {"Path":"board-F_Cu.gbr","FileFunction":"Copper,L1,Top"},
      {"Path":"board-Edge_Cuts.gbr","FileFunction":"Profile,NP"}]}"#;
    let sets = group_files(&paths, &mut |_: &str| Ok(Some(job.as_bytes().to_vec())));
    let group = sets
        .iter()
        .find(|g| g.path == "out/board-job.gbrjob")
        .unwrap();
    assert_eq!(
        group.documents,
        [
            "out/board-job.gbrjob",
            "out/board-F_Cu.gbr",
            "out/board-Edge_Cuts.gbr",
            "out/board-NPTH-drl.gbr",
            "out/board-PTH-drl.gbr",
        ],
        "{sets:?}"
    );
    let plot = "%FSLAX46Y46*%%MOMM*%%ADD10C,1*%D10*X0Y0D03*M02*";
    let pth = "%TF.FileFunction,Plated,1,2,PTH,Drill*%%FSLAX46Y46*%%MOMM*%%ADD10C,0.8*%D10*\
        X1000000Y1000000D03*M02*";
    let npth = "%TF.FileFunction,NonPlated,1,2,NPTH,Drill*%%FSLAX46Y46*%%MOMM*%%ADD10C,3*%D10*\
        X5000000Y1000000D03*M02*";
    let board = job_board(group, |path| match path {
        "out/board-job.gbrjob" => job,
        "out/board-PTH-drl.gbr" => pth,
        "out/board-NPTH-drl.gbr" => npth,
        _ => plot,
    });
    assert_eq!(board.holes.len(), 2);
}

/// G7-14: the extension lists behind [`group_files`], for callers that classify files.
#[test]
fn fabrication_extensions_are_public_and_do_not_overlap() {
    use gerber_tools::layers::{
        is_drill_extension, is_gerber_extension, is_job_extension, is_netlist_extension,
    };
    let lists = [
        is_gerber_extension,
        is_drill_extension,
        is_netlist_extension,
        is_job_extension,
    ];
    for (extension, list) in [
        ("GTL", 0),
        ("gm12", 0),
        ("DRL", 1),
        ("txt", 1),
        ("D356", 2),
        ("ipc", 2),
        ("GbrJob", 3),
    ] {
        let hits: Vec<usize> = (0..lists.len()).filter(|&i| lists[i](extension)).collect();
        assert_eq!(hits, [list], "{extension}");
    }
    assert!(!lists.iter().any(|f| f("kicad_pcb") || f("")));
}

/// GT-GROUP-4.2: each reason has its kind and keeps its text, also through `?` into a `String`.
#[test]
fn group_errors_have_a_kind_and_convert_into_their_text() {
    fn text(files: &[SourceFile<'_>]) -> Result<(), String> {
        read_group(files)?;
        Ok(())
    }
    let job = |name| SourceFile { name, text: "{" };
    assert_eq!(
        read_group::<SourceFile<'_>>(&[]).unwrap_err(),
        Error::NoFiles
    );
    assert_eq!(text(&[]).unwrap_err(), "No fabrication files available");
    let two = [job("a.gbrjob"), job("b.gbrjob")];
    assert_eq!(read_group(&two).unwrap_err(), Error::MisplacedJob);
    assert_eq!(
        text(&two).unwrap_err(),
        "Expected a single Gerber job as the first document"
    );
    let error = read_group(&two[..1]).unwrap_err();
    assert!(matches!(error, Error::Manifest { .. }), "{error:?}");
    assert_eq!(
        text(&two[..1]).unwrap_err(),
        "a.gbrjob must contain valid JSON"
    );
}

/// GT-GROUP-1.3: every name part that names a layer comes off the board name, so two boards in
/// one folder stay two groups.
#[test]
fn layer_name_parts_are_no_part_of_the_board_name() {
    for layer in [
        "F_Cu",
        "In1_Cu",
        "B_Mask",
        "F_Silk",
        "B_Silk",
        "F_SilkS",
        "F_Silkscreen",
        "B_Paste",
        "F_Fab",
        "B_CrtYd",
        "F_Courtyard",
        "F_Adhes",
        "B_Adhesive",
        "Edge_Cuts",
        "Margin",
        "Outline",
        "Profile",
        "Dwgs_User",
        "User_Comments",
        "User_3",
    ] {
        let paths: Vec<String> = ["a", "b"]
            .iter()
            .flat_map(|board| [format!("{board}-B_Cu.gbr"), format!("{board}-{layer}.gbr")])
            .collect();
        let groups = group_files(&paths, &mut |_: &str| Ok(None));
        let names: Vec<&str> = groups.iter().map(|g| g.name.as_str()).collect();
        assert_eq!(names, ["a", "b"], "{layer}");
    }
}
