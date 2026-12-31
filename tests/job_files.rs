//! Job files, the paths around them and the files that are not there.
use std::collections::BTreeMap;
use std::io;

use ecad_model::files::Loaded;
use ecad_model::layer::{Layer, Side, StackMaterial};
use gerber_tools::{Error, GerberGroup, JobProblem, SourceFile, group_files, job};
use gerber_tools::{open_group, read_group};

const FLASH: &str = "%FSLAX46Y46*%%MOMM*%%ADD10C,1*%D10*X0Y0D03*M02*";

type Files = BTreeMap<String, Vec<u8>>;

fn files(list: &[(&str, &str)]) -> Files {
    let owned = |&(path, text): &(&str, &str)| (path.to_owned(), text.as_bytes().to_vec());
    list.iter().map(owned).collect()
}

fn one_group(files: &Files) -> GerberGroup {
    let paths: Vec<&String> = files.keys().collect();
    let mut groups = group_files(&paths, &mut files.clone());
    assert_eq!(groups.len(), 1, "{groups:?}");
    groups.remove(0)
}

/// GT-GROUP-1.1: a path is a path however the system writes it, and comes back as it was given.
#[test]
fn absolute_dotted_and_windows_paths_make_groups() {
    for folder in [
        "/tmp/fab/",
        "./fab/",
        "fab//",
        "C:/fab/",
        "C:\\fab\\",
        "..\\fab\\",
        "/",
    ] {
        let paths = [".gbl", ".gtl"].map(|end| format!("{folder}amp{end}"));
        let groups = group_files(&paths, &mut |_: &str| Ok(None));
        assert_eq!(groups.len(), 1, "{folder}");
        assert_eq!(
            (groups[0].name.as_str(), &groups[0].path),
            ("amp", &paths[0])
        );
        assert_eq!(groups[0].documents, paths);
    }
    // Two spellings of one path are one file.
    let groups = group_files(&["./amp.gtl", "amp.gtl"], &mut |_: &str| Ok(None));
    assert_eq!(groups[0].documents, ["./amp.gtl"]);
}

fn open_both(entries: &[(&str, &str)]) -> Loaded {
    let group = GerberGroup {
        path: entries[0].0.to_owned(),
        name: "amp".to_owned(),
        documents: entries.iter().map(|(name, _)| (*name).to_owned()).collect(),
    };
    let opened = open_group(&group, &mut files(entries)).unwrap();
    let stored: Vec<_> = entries
        .iter()
        .map(|&(name, text)| SourceFile { name, text })
        .collect();
    assert_eq!(read_group(&stored).unwrap(), opened.design);
    opened
}

/// GT-GROUP-1.1, 3.2, 4.3: a manifest resolves one path to its first spelling,
/// while two loose documents with the same name are both read.
#[test]
fn a_manifest_uses_the_first_spelling_in_memory_and_from_a_source() {
    let entries = [
        (
            "fab/amp.gbrjob",
            r#"{"FilesAttributes":[{"Path":"TOP.GTL"}]}"#,
        ),
        (r"fab\.\top.gtl", FLASH),
        ("fab/top.gtl", "M02*"),
    ];
    let opened = open_both(&entries);
    assert_eq!(opened.read, [entries[0].0, entries[1].0]);
    assert_eq!(opened.design.board.unwrap().graphics.len(), 1);

    let (name, text) = entries[1];
    let loose = read_group(&[SourceFile { name, text }; 2]).unwrap();
    assert_eq!(loose.board.unwrap().graphics.len(), 2);
}

/// GT-GROUP-4.1, 4.3: the manifest orders its layers, with the first copy of each path.
#[test]
fn in_memory_files_follow_the_job_even_when_given_in_reverse() {
    let job =
        r#"{"FilesAttributes":[{"Path":"amp.gtl"},{"Path":"amp.gbl"},{"Path":"missing.gto"}]}"#;
    let entries = [
        ("amp.gbrjob", job),
        ("amp.gbl", "M02*"),
        ("./amp.gtl", FLASH),
        ("amp.gtl", "M02*"),
    ];
    let opened = open_both(&entries);
    assert_eq!(opened.missing, ["missing.gto"]);
    let board = opened.design.board.unwrap();
    assert_eq!(board.layers[0].layer, Layer::TOP_COPPER);
    assert_eq!(board.graphics.len(), 1);
    assert_eq!(board.graphics[0].layer, Layer::TOP_COPPER);
}

/// GT-GROUP-3.3: the caller can supply more than one board when opening a job directly.
#[test]
fn an_unlisted_netlist_stays_with_its_loose_artwork_on_open() {
    let job = r#"{"FilesAttributes":[{"Path":"amp.gtl"}]}"#;
    let entries = [
        ("amp.gbrjob", job),
        ("amp.gtl", FLASH),
        ("other.gtl", FLASH),
        (
            "other.ipc",
            "P  UNITS SI\n327SIG              U1    -1          A01X+000000Y+000000\n999\n",
        ),
    ];
    let opened = open_both(&entries);
    assert_eq!(opened.read, ["amp.gbrjob", "amp.gtl"]);
    assert_eq!(opened.design.board.unwrap().nets.len(), 0);

    let sole = open_both(&[entries[0], entries[1], entries[3]]);
    assert_eq!(sole.read, ["amp.gbrjob", "amp.gtl", "other.ipc"]);
    assert!(sole.design.board.unwrap().net_by_name("SIG").is_some());
}

/// GT-GROUP-3.3 applies both at discovery and when callers supply the whole folder.
#[test]
fn a_listed_netlist_or_loose_drill_prevents_netlist_fallback() {
    let job = r#"{"FilesAttributes":[{"Path":"amp.gtl"}]}"#;
    let listed = r#"{"FilesAttributes":[{"Path":"amp.gtl"},{"Path":"amp.ipc"}]}"#;
    for (manifest, third, claimed) in [(job, "other.drl", 2), (listed, "amp.ipc", 3)] {
        let entries = [
            ("amp.gbrjob", manifest),
            ("amp.gtl", FLASH),
            (third, ""),
            ("other.ipc", ""),
        ];
        let paths = entries.map(|e| e.0);
        let groups = group_files(&paths, &mut files(&entries));
        assert_eq!(groups.len(), 2);
        assert_eq!(groups[0].documents, paths[..claimed]);
        assert_eq!(groups[1].documents, paths[claimed..]);
        assert_eq!(open_both(&entries).read, paths[..claimed]);
    }
    let missing = [
        ("amp.gbrjob", listed),
        ("amp.gtl", FLASH),
        ("other.ipc", ""),
    ];
    let opened = open_both(&missing);
    assert_eq!(opened.read, ["amp.gbrjob", "amp.gtl"]);
    assert_eq!(opened.missing, ["amp.ipc"]);
}

/// GT-GROUP-1.1, GT-GROUP-3.3: artwork and drills in separate roots stay separate.
#[test]
fn a_rooted_job_cannot_take_a_relative_drill() {
    let job = r#"{"FilesAttributes":[{"Path":"amp.gtl"}]}"#;
    let mut files = files(&[("/amp.gbrjob", job), ("/amp.gtl", FLASH), ("amp.drl", "")]);
    let paths: Vec<_> = files.keys().cloned().collect();
    let groups = group_files(&paths, &mut files);
    assert_eq!(groups.len(), 2);
    assert_eq!(groups[0].documents, ["/amp.gbrjob", "/amp.gtl"]);
    assert_eq!(groups[1].documents, ["amp.drl"]);
}

/// GT-GROUP-1.1, GT-GROUP-3.2
#[test]
fn a_job_finds_its_files_beside_a_rooted_or_windows_path() {
    let job = r#"{"FilesAttributes":[{"Path":"amp-F_Cu.gbr"},{"Path":"../ink/amp-F_Silk.gbr"}]}"#;
    for (base, sub) in [
        ("/tmp/fab/", "/tmp/ink/"),
        ("C:\\fab\\", "C:\\ink\\"),
        ("../fab/", "../ink/"),
    ] {
        let mut files = files(&[
            (&format!("{base}amp-job.gbrjob"), job),
            (&format!("{base}amp-F_Cu.gbr"), FLASH),
            (&format!("{sub}amp-F_Silk.gbr"), FLASH),
        ]);
        let group = one_group(&files);
        assert_eq!(group.documents.len(), 3, "{group:?}");
        let opened = open_group(&group, &mut files).unwrap();
        assert_eq!(opened.missing, [] as [&str; 0]);
        assert_eq!(opened.design.diagnostics, []);
        assert_eq!(opened.design.board.unwrap().layers.len(), 2);
    }
}

/// GT-GROUP-1.1, GT-GROUP-1.2, GT-GROUP-2.3
#[test]
fn loose_drills_and_netlists_count_but_text_needs_artwork() {
    let paths = [
        "notes.gbr/readme.md",
        "fab/amp.TXT",
        r"fab\amp.DRL\.\",
        "fab/amp.DRL",
        "fab/amp.ipc",
        "fab/amp.gtl",
    ];
    let mut reads = Vec::new();
    let mut source = |p: &str| {
        reads.push(p.to_owned());
        Ok(None)
    };
    assert_eq!(group_files(&paths[..2], &mut source), []);
    let loose = group_files(&paths[..5], &mut source);
    assert_eq!(loose.len(), 1);
    assert_eq!(loose[0].documents, [paths[2], paths[4]]);
    let board = group_files(&paths, &mut source);
    assert_eq!(board.len(), 1);
    assert_eq!(board[0].documents, [paths[2], paths[1], paths[5], paths[4]]);
    assert_eq!(reads, Vec::<String>::new());
}

/// GT-GROUP-3.2: even a job without a known layer extension can describe its own artwork.
#[test]
fn only_the_job_names_the_layer() {
    let job = r#"{"FilesAttributes":[{"Path":"BOARD.raw","FileFunction":"Copper,L1,Top"}]}"#;
    let paths = [r"fab\board.raw", "notes.txt", "fab/board.GbrJob/."];
    let groups = group_files(&paths, &mut |path: &str| {
        assert_eq!(path, paths[2]);
        Ok(Some(job.as_bytes().to_vec()))
    });
    assert_eq!(groups.len(), 1);
    assert_eq!(groups[0].documents, [paths[2], paths[0]]);
    let mut files = files(&[(paths[2], job), (paths[0], FLASH)]);
    let opened = open_group(&groups[0], &mut files).unwrap();
    assert_eq!(opened.read.len(), 2);
    assert_eq!(
        opened.design.board.unwrap().layers[0].layer,
        Layer::TOP_COPPER
    );
}

/// GT-GROUP-3.2: a job must not lead out of the files it is given with.
#[test]
fn a_job_does_not_follow_unsafe_paths() {
    for reference in ["/etc/x.gbr", "../../x.gbr", "C:/x.gbr", "../../../x.gbr"] {
        for folder in ["fab/", "/fab/", "C:/", "../"] {
            let job =
                format!(r#"{{"FilesAttributes":[{{"Path":"amp.gtl"}},{{"Path":"{reference}"}}]}}"#);
            let files = files(&[
                (&format!("{folder}amp.gbrjob"), &job),
                (&format!("{folder}amp.gtl"), FLASH),
                ("/etc/x.gbr", FLASH),
                ("x.gbr", FLASH),
                ("/x.gbr", FLASH),
                ("C:/x.gbr", FLASH),
                ("../x.gbr", FLASH),
                ("../../x.gbr", FLASH),
            ]);
            let paths: Vec<&String> = files.keys().collect();
            let groups = group_files(&paths, &mut files.clone());
            let group = groups.iter().find(|g| g.name == "amp").unwrap();
            assert_eq!(group.documents.len(), 2, "{folder} {reference}: {group:?}");
            let opened = open_group(group, &mut files.clone()).unwrap();
            // It is named, and not among the files to look for.
            assert_eq!(opened.missing, [] as [&str; 0], "{folder} {reference}");
            let notes = &opened.design.diagnostics;
            assert_eq!(notes.len(), 1, "{notes:?}");
            assert_eq!(notes[0].code, "gerber.layers.missing-file");
            assert_eq!(notes[0].file.as_deref(), Some(reference));
        }
    }
}

const JOB: &str = r#"{"Header":{"GenerationSoftware":{"Vendor":"KiCad","Application":"Pcbnew","Version":"9.0.1"}},
    "GeneralSpecs":{"LayerNumber":4,"BoardThickness":1.6},"FilesAttributes":[
    {"Path":"amp-F_Cu.gbr","FileFunction":"Copper,L1,Top"},
    {"Path":"amp-In1_Cu.gbr","FileFunction":"Copper,L2,Inr"},
    {"Path":"amp-B_Cu.gbr","FileFunction":"Copper,L4,Bot"},
    {"Path":"amp-B_Mask.gbr","FileFunction":"SolderMask,Bot"},
    {"Path":"readme.pdf"}]}"#;

/// GT-GROUP-3.2: an incomplete job says what is missing.
#[test]
fn files_that_only_the_job_names_are_reported() {
    let mut files = files(&[("o/amp-job.gbrjob", JOB), ("o/amp-F_Cu.gbr", FLASH)]);
    let group = one_group(&files);
    let opened = open_group(&group, &mut files).unwrap();
    let missing = ["o/amp-B_Cu.gbr", "o/amp-B_Mask.gbr", "o/amp-In1_Cu.gbr"];
    assert_eq!(opened.missing, missing);
    let notes = &opened.design.diagnostics;
    let codes: Vec<&str> = notes.iter().map(|d| d.code.as_str()).collect();
    assert_eq!(codes, ["gerber.layers.missing-file"; 3]);
    assert_eq!(notes[0].file.as_deref(), Some("o/amp-In1_Cu.gbr"));
    assert_eq!(
        notes[0].message,
        "amp-job.gbrjob: amp-In1_Cu.gbr (Copper,L2,Inr) is listed, but not among the files"
    );
    assert_eq!(opened.design.board.unwrap().copper_layer_count, 4);

    for path in missing {
        files.insert(path.to_owned(), FLASH.into());
    }
    let opened = open_group(&one_group(&files), &mut files).unwrap();
    assert_eq!(opened.missing, [] as [&str; 0]);
    assert_eq!(opened.design.diagnostics, []);
    assert_eq!(
        opened.design.source.generator.as_deref(),
        Some("KiCad Pcbnew 9.0.1")
    );
}

/// GT-GROUP-3.2
#[test]
fn many_missing_files_are_counted() {
    let listed: Vec<String> = (1..=20)
        .map(|n| format!(r#"{{"Path":"amp.g{n}"}}"#))
        .collect();
    let job = format!(r#"{{"FilesAttributes":[{}]}}"#, listed.join(","));
    let file = |name, text| SourceFile { name, text };
    let design = read_group(&[file("amp.gbrjob", &job), file("amp.g1", FLASH)]).unwrap();
    assert_eq!(design.diagnostics.len(), 8);
    let last = &design.diagnostics[7];
    assert!(last.message.ends_with("; and 11 more of this kind"));
    assert_eq!(last.count, Some(12));
}

/// GT-GROUP-4.2, GT-GROUP-4.5: errors tell the file and the reason as data.
#[test]
fn errors_name_files_and_reasons() {
    let group = GerberGroup {
        path: "o/a.gtl".to_owned(),
        name: "a".to_owned(),
        documents: vec!["o/a.gtl".to_owned(), "o/b.gbl".to_owned()],
    };
    let mut source = |path: &str| -> io::Result<Option<Vec<u8>>> {
        if path == "o/b.gbl" {
            return Err(io::Error::new(io::ErrorKind::PermissionDenied, "locked"));
        }
        Ok(None)
    };
    let error = open_group(&group, &mut source).unwrap_err();
    assert_eq!(
        error.to_string(),
        "o/a.gtl is missing\no/b.gbl cannot be read: locked"
    );
    let Error::Unreadable(faults) = error else {
        panic!("{error:?}");
    };
    let faults: Vec<_> = faults.iter().map(|f| (f.path.as_str(), f.kind)).collect();
    let denied = Some(io::ErrorKind::PermissionDenied);
    assert_eq!(faults, [("o/a.gtl", None), ("o/b.gbl", denied)]);

    for (text, problem) in [
        ("{", JobProblem::NotJson),
        ("{}", JobProblem::NoFileList),
        (r#"{"FilesAttributes":[]}"#, JobProblem::NoFilesPresent),
    ] {
        let name = "a.gbrjob";
        let path = name.to_owned();
        let error = read_group(&[SourceFile { name, text }]).unwrap_err();
        assert_eq!(error, Error::Manifest { path, problem });
        assert!(std::error::Error::source(&error).is_some());
    }
}

const STACK: &str = r#""MaterialStackup":[
    {"Type":"Legend","Color":"White","Name":"Top Silk Screen"},
    {"Type":"SolderMask","Color":"R10G20B30","Thickness":0.01,"Name":"Top Solder Mask"},
    {"Type":"Copper","Thickness":0.035,"Name":"F.Cu"},
    {"Type":"Dielectric","Thickness":1.51,"Material":"FR4","DielectricConstant":"4.5","LossTangent":0.02,"Name":"F.Cu/B.Cu"},
    {"Type":"Copper","Thickness":0.035,"Name":"B.Cu"},
    {"Type":"SolderMask","Thickness":0.01,"Name":"Bottom Solder Mask"},
    {"Type":"Unknown"}]"#;

/// GT-LAYER-5.3: the stack-up of the job is the board's when it fits its copper.
#[test]
fn a_job_gives_the_stackup() {
    let job = |layers: u8| {
        format!(
            r#"{{"GeneralSpecs":{{"LayerNumber":{layers}}},{STACK},"FilesAttributes":[{{"Path":"a.gtl"}}]}}"#
        )
    };
    let read = job::read(job(2).as_bytes()).unwrap();
    assert_eq!(read.files[0].path, "a.gtl");
    assert_eq!(read.stackup.len(), 6);
    let board = |layers| {
        let text = job(layers);
        let file = |name, text| SourceFile { name, text };
        read_group(&[file("a.gbrjob", &text), file("a.gtl", FLASH)]).unwrap()
    };
    let design = board(2);
    assert_eq!(design.diagnostics, []);
    let fitted = design.board.unwrap();
    assert_eq!(fitted.stackup, read.stackup);
    let layers: Vec<_> = fitted.stackup.iter().map(|e| e.layer).collect();
    assert_eq!(
        layers,
        [
            Some(Layer::Silkscreen(Side::Top)),
            Some(Layer::SolderMask(Side::Top)),
            Some(Layer::TOP_COPPER),
            None,
            Some(Layer::BOTTOM_COPPER),
            Some(Layer::SolderMask(Side::Bottom)),
        ]
    );
    let core = &fitted.stackup[3];
    assert_eq!(core.material, StackMaterial::Dielectric);
    assert_eq!(
        (core.thickness, core.substance.as_str()),
        (1_510_000, "FR4")
    );
    assert_eq!(
        (core.dielectric_constant, core.loss_tangent),
        (Some(4.5), Some(0.02))
    );
    let mask = fitted.mask_color.unwrap();
    assert_eq!((mask.r, mask.g, mask.b), (10, 20, 30));

    let design = board(4);
    assert_eq!(design.diagnostics[0].code, "gerber.layers.stackup-mismatch");
    assert_eq!(design.board.unwrap().stackup.len(), 0);
}
