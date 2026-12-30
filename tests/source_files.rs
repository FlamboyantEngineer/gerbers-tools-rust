//! Boards read from a source of files, one file at a time (specs/GROUPS.md, GT-GROUP-4, and
//! specs/ODB.md, GT-ODB-1).

use ecad_model::Severity;
use gerber_tools::odb::{self, OdbFile, Options, find_jobs, open_archive, open_job, read_files};
use gerber_tools::{Error, GerberGroup, SourceBytes, group_files, open_group, read_group};
use std::collections::BTreeMap;
use std::io;
use std::sync::Arc;

type Files = BTreeMap<String, Arc<Vec<u8>>>;

fn files(list: &[(&str, &str)]) -> Files {
    let owned = |&(path, text): &(&str, &str)| (path.to_owned(), Arc::new(text.into()));
    list.iter().map(owned).collect()
}

fn paths(files: &Files) -> Vec<String> {
    files.keys().cloned().collect()
}

const COPPER: &str = "%FSLAX46Y46*%%MOMM*%%ADD10C,1.6*%D10*X10000000Y10000000D03*M02*";
/// The digits are not declared, so the artwork decides how the numbers are read.
const DRILL: &str = "METRIC,LZ\nT1C0.3\n%\nT1\nX1Y1\nM30\n";
const NETLIST: &str = "P  UNITS CUST 1\n\
    327SIG              R1    -1          A01X+010000Y+010000X1600Y1600R000 S0\n999\n";
const JOB: &str = r#"{"GeneralSpecs": {"BoardThickness": 0.8}, "FilesAttributes": [
    {"Path": "top.gbr", "FileFunction": "Copper,L1,Top"},
    {"Path": "bottom.gbr", "FileFunction": "Copper,L2,Bot"}]}"#;

fn fabrication() -> Files {
    files(&[
        ("fab/amp.gbrjob", JOB),
        ("fab/top.gbr", COPPER),
        ("fab/bottom.gbr", COPPER),
        ("fab/amp.drl", DRILL),
        ("fab/amp.ipc", NETLIST),
        ("loose/psu.gtl", COPPER),
        ("loose/psu.gbl", COPPER),
        ("loose/psu.drl", DRILL),
    ])
}

fn groups(files: &Files) -> Vec<GerberGroup> {
    let groups = group_files(&paths(files), &mut files.clone());
    assert_eq!(groups.len(), 2, "{groups:?}");
    groups
}

/// Codes, severities and messages of the errors.
fn errors(design: &ecad_model::Design) -> Vec<(&str, &str)> {
    let errors = design.diagnostics.iter();
    errors
        .filter(|d| d.severity == Severity::Error)
        .map(|d| (d.code.as_str(), d.message.as_str()))
        .collect()
}

/// GT-GROUP-4.4: with and without a job file, each document is asked for once, in order.
#[test]
fn a_group_from_a_source_is_the_group_from_memory() {
    let files = fabrication();
    for group in groups(&files) {
        let stored: Vec<_> = group
            .documents
            .iter()
            .map(|name| SourceBytes {
                name,
                data: &files[name],
            })
            .collect();
        let expected = read_group(&stored).unwrap();
        assert_eq!(expected.board.as_ref().unwrap().holes.len(), 1);
        let codes: Vec<_> = expected.diagnostics.iter().map(|d| &d.code).collect();
        assert_eq!(codes, ["gerber.drill.format-from-artwork"]);

        let mut asked = Vec::new();
        let mut source = |path: &str| -> io::Result<Option<Vec<u8>>> {
            asked.push(path.to_owned());
            Ok(files.get(path).map(|b| b.to_vec()))
        };
        let opened = open_group(&group, &mut source).unwrap();
        assert_eq!(opened.design, expected);
        assert_eq!(asked, group.documents);
        let mut documents = group.documents.clone();
        documents.sort();
        assert_eq!(opened.read, documents);
        assert_eq!(opened.missing, [] as [String; 0]);
        // A map lends what it holds.
        assert_eq!(open_group(&group, &mut files.clone()).unwrap(), opened);
    }
}

/// GT-GROUP-4.5: a layer out of reach is an error of the design, and says why.
#[test]
fn a_document_out_of_reach_is_named() {
    let files = fabrication();
    let group = &groups(&files)[0];
    let mut source = |path: &str| match path {
        "fab/bottom.gbr" => Err(io::Error::other("locked by another program")),
        "fab/amp.drl" => Ok(None),
        _ => Ok(files.get(path).map(|b| b.to_vec())),
    };
    let opened = open_group(group, &mut source).unwrap();
    assert_eq!(
        errors(&opened.design),
        [
            (
                "gerber.layers.unreadable-file",
                "fab/bottom.gbr cannot be read: locked by another program"
            ),
            ("gerber.layers.unreadable-file", "fab/amp.drl is missing"),
        ]
    );
    assert_eq!(opened.missing, ["fab/amp.drl", "fab/bottom.gbr"]);
    let board = opened.design.board.unwrap();
    assert_eq!((board.graphics.len(), board.thickness), (1, 800_000));
}

/// GT-GROUP-4.2, 4.5
#[test]
fn a_group_without_a_readable_file_is_an_error() {
    let files = fabrication();
    let groups = groups(&files);
    let mut nothing = |_: &str| -> io::Result<Option<Vec<u8>>> { Ok(None) };
    let mut faults = |group| match open_group(group, &mut nothing) {
        Err(Error::Unreadable(faults)) => faults,
        other => panic!("{other:?}"),
    };
    let job = faults(&groups[0]);
    assert_eq!(
        (job[0].path.as_str(), job[0].kind),
        ("fab/amp.gbrjob", None)
    );
    let job = Error::from(job[0].clone()).to_string();
    assert_eq!(job, "fab/amp.gbrjob is missing");
    let loose = &groups[1];
    let all: Vec<_> = loose
        .documents
        .iter()
        .map(|p| format!("{p} is missing"))
        .collect();
    let text = open_group(loose, &mut nothing).unwrap_err().to_string();
    assert_eq!(text, all.join("\n"));
    let empty = GerberGroup {
        documents: Vec::new(),
        ..loose.clone()
    };
    assert_eq!(open_group(&empty, &mut nothing), Err(Error::NoFiles));
}

const MATRIX: &str = "STEP {\nCOL=1\nNAME=PCB\n}\nLAYER {\nROW=1\nTYPE=SIGNAL\nNAME=TOP\n}\n\
    LAYER {\nROW=2\nTYPE=SIGNAL\nNAME=BOT\n}\n";
const FEATURES: &str = "UNITS=MM\n$0 r500\nP 0 0 0 P 0 0\n";

fn job() -> Files {
    files(&[
        ("fab/Amp/matrix/matrix", MATRIX),
        ("fab/Amp/steps/pcb/layers/top/features", FEATURES),
        ("fab/Amp/steps/pcb/layers/bot/features", FEATURES),
        ("fab/Amp/steps/other/layers/top/features", FEATURES),
        ("fab/Amp/readme.txt", "notes"),
    ])
}

/// GT-ODB-1.8: only the files of the step are read.
#[test]
fn an_unpacked_job_from_a_source_is_the_job_from_memory() {
    let mut files = job();
    let list = files.clone();
    let stored: Vec<_> = list
        .iter()
        .map(|(path, data)| OdbFile { path, data })
        .collect();
    let expected = read_files("amp", &stored, &Options::default()).unwrap();
    assert_eq!(expected.board.as_ref().unwrap().graphics.len(), 2);

    let found = &find_jobs(&paths(&files))[0];
    let opened = open_job("amp", found, &mut files, &Options::default()).unwrap();
    assert_eq!(opened.design, expected);
    assert_eq!(
        opened.read,
        [
            "fab/Amp/matrix/matrix",
            "fab/Amp/steps/pcb/layers/bot/features",
            "fab/Amp/steps/pcb/layers/top/features",
        ]
    );
}

/// GT-ODB-1.6, GT-ODB-1.8: a discovered tree opens with its original paths, even from a source
/// that can supply each file only once.
#[test]
fn an_unpacked_job_reads_its_matrix_once_at_each_root() {
    for (prefix, root) in [
        ("", ""),
        ("./", "."),
        ("/", "/"),
        ("./fab/", "./fab"),
        ("fab//", "fab/"),
        (".//", "./"),
        ("//", "/"),
    ] {
        let matrix = format!("{prefix}matrix/matrix");
        let layer = format!("{prefix}steps/pcb/layers/top/features");
        let files = files(&[(&matrix, MATRIX), (&layer, FEATURES)]);
        let jobs = find_jobs(&paths(&files));
        assert_eq!(jobs.len(), 1, "{prefix}");
        assert_eq!(jobs[0].root, root);
        assert_eq!(jobs[0].files.len(), 2);
        let mut remaining = files.clone();
        let mut source = |path: &str| Ok(remaining.remove(path).map(|b| b.to_vec()));
        let options = Options::default();
        let steps = odb::job_steps(&jobs[0], &mut source, &options).unwrap();
        assert_eq!(steps[0].name, "PCB");
        assert!(remaining.contains_key(&layer));
        let mut remaining = files;
        let mut source = |path: &str| Ok(remaining.remove(path).map(|b| b.to_vec()));
        let opened = open_job("amp", &jobs[0], &mut source, &options).unwrap();
        assert_eq!(opened.design.board.unwrap().graphics.len(), 1);
        assert!(remaining.is_empty());
    }
}

/// GT-ODB-1.6, GT-ODB-1.8: keep the discovered matrix even on case-sensitive file systems.
#[test]
fn the_first_of_two_matrix_aliases_is_the_one_read() {
    let upper = "fab/MATRIX/MATRIX";
    let lower = "fab/matrix/matrix";
    let layer = "fab/steps/pcb/layers/top/features";
    for (first, second) in [(upper, lower), (lower, upper)] {
        let mut source = files(&[(first, MATRIX), (second, "bad"), (layer, FEATURES)]);
        let job = &find_jobs(&[first, second, layer])[0];
        assert_eq!(job.matrix, first);
        let opened = open_job("amp", job, &mut source, &Options::default()).unwrap();
        assert_eq!(opened.read, [first, layer]);
        source.remove(first);
        assert!(matches!(
            open_job("amp", job, &mut source, &Options::default()),
            Err(Error::Unreadable(_))
        ));
    }
}

/// GT-ODB-1.8: a layer out of reach is an error of the design, a matrix out of reach one of
/// the job.
#[test]
fn a_file_of_a_job_out_of_reach_is_named() {
    let files = job();
    let found = &find_jobs(&paths(&files))[0];
    let open = |lost: &str| {
        let mut source = |path: &str| {
            if path == lost {
                return Err(io::Error::other("locked"));
            }
            Ok(files.get(path).map(|b| b.to_vec()))
        };
        open_job("amp", found, &mut source, &Options::default())
    };
    let layer = "fab/Amp/steps/pcb/layers/top/features";
    let opened = open(layer).unwrap();
    let message = format!("job: {layer} cannot be read: locked");
    assert_eq!(
        errors(&opened.design),
        [("odb.job.unreadable-file", message.as_str())]
    );
    assert_eq!(opened.missing, [layer]);
    assert_eq!(opened.design.board.unwrap().graphics.len(), 1);

    let matrix = "fab/Amp/matrix/matrix";
    let message = format!("{matrix} cannot be read: locked");
    let error = open(matrix).unwrap_err();
    assert_eq!(error.to_string(), message);
    let Error::Unreadable(faults) = error else {
        panic!("{error:?}");
    };
    assert_eq!(faults[0].path, matrix);
    assert_eq!(faults[0].kind, Some(io::ErrorKind::Other));
}

/// GT-ODB-1.8
#[test]
fn an_archive_is_read_from_a_source() {
    let mut archive = Vec::new();
    for (name, text) in [
        ("matrix/matrix", MATRIX),
        ("steps/pcb/layers/top/features", FEATURES),
    ] {
        let mut header = [0; 512];
        header[..name.len()].copy_from_slice(name.as_bytes());
        header[124..135].copy_from_slice(format!("{:011o}", text.len()).as_bytes());
        header[156] = b'0';
        header[257..263].copy_from_slice(b"ustar\0");
        archive.extend(header);
        archive.extend(text.as_bytes());
        archive.resize(archive.len().next_multiple_of(512), 0);
    }
    let mut files = Files::from([("fab/amp.tar".to_owned(), Arc::new(archive.clone()))]);
    let options = Options::default();
    let opened = open_archive("fab/amp.tar", &mut files, &options).unwrap();
    let expected = odb::read_archive("amp.tar", &archive, &options).unwrap();
    assert_eq!(opened.design, expected);
    assert_eq!(opened.read, ["fab/amp.tar"]);
    let gone = open_archive("fab/gone.tar", &mut files, &options);
    assert_eq!(gone.unwrap_err().to_string(), "fab/gone.tar is missing");
}
