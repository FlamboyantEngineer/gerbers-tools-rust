//! ODB++ jobs as other programs write them: what a host learns of nets, masks, parts and steps.

use std::collections::BTreeMap;
use std::fmt::Write as _;

use ecad_model::board::{Ipc4761, ViaMask};
use ecad_model::layer::{Layer, Side};
use ecad_model::ratsnest::Ratsnest;
use ecad_model::{Board, Design, Point};
use gerber_tools::Error;
use gerber_tools::odb::{self, OdbFile, Options, Step, archive};

const PROFILE: &str = "UNITS=MM\nS P 0\nOB 0 0 I\nOS 0 10\nOS 10 10\nOS 10 0\nOS 0 0\nOE\nSE\n";

/// The files of a job in the folder `j`: the matrix `rows` (name, type, more fields), the files
/// `extra` of its step, and an outline of 10 by 10 mm.
fn job(rows: &[(&str, &str, &str)], extra: &[(&str, &str)]) -> Vec<(String, String)> {
    let mut matrix = "STEP {\nCOL=1\nNAME=PCB\n}\n".to_owned();
    for (i, (name, kind, more)) in rows.iter().enumerate() {
        let row = i + 1;
        write!(
            matrix,
            "LAYER {{\nROW={row}\nCONTEXT=BOARD\nTYPE={kind}\nNAME={name}\n{more}\n}}\n"
        )
        .unwrap();
    }
    let mut files = vec![
        ("j/matrix/matrix".to_owned(), matrix),
        ("j/steps/pcb/profile".to_owned(), PROFILE.to_owned()),
    ];
    let step = extra.iter();
    files.extend(step.map(|(p, d)| (format!("j/steps/pcb/{p}"), (*d).to_owned())));
    files
}

fn as_files(files: &[(String, String)]) -> Vec<OdbFile<'_>> {
    files
        .iter()
        .map(|(path, data)| OdbFile {
            path,
            data: data.as_bytes(),
        })
        .collect()
}

fn read(rows: &[(&str, &str, &str)], extra: &[(&str, &str)]) -> Design {
    let files = job(rows, extra);
    odb::read_files("j", &as_files(&files), &Options::default()).unwrap()
}

fn board(d: &Design) -> &Board {
    d.board.as_ref().unwrap()
}

fn count(d: &Design, code: &str) -> usize {
    d.diagnostics.iter().filter(|x| x.code == code).count()
}

fn mm(x: f64, y: f64) -> Point {
    Point::from_mm(x, y)
}

/// GT-ODB-7.7: the thermals of two pins join them through the net of a negative plane.
#[test]
fn a_negative_plane_has_the_net_that_eda_data_names() {
    let rows = [
        ("COMP_+_TOP", "COMPONENT", ""),
        ("TOP", "SIGNAL", ""),
        ("PWR", "POWER_GROUND", "POLARITY=NEGATIVE"),
        ("BOT", "SIGNAL", ""),
        ("DRILL", "DRILL", ""),
    ];
    let two = "UNITS=MM\n$0 r1000\nP 2 2 0 P 0 0\nP 8 8 0 P 0 0\n";
    let read = |second: &str| {
        let eda = format!(
            "UNITS=MM\nLYR top pwr drill\nNET GND\nSNT TOP T 0 0\nFID C 0 0\nFID H 2 0\n\
             SNT TOP T 1 0\nFID C 0 1\nFID H 2 1\nSNT PLN S 0 0\nFID C 1 0\n{second}\
             FID C 1 1\nPKG ONE 1 0 0 1 1\nPIN 1 T 0 0 0 E T\n"
        );
        read(
            &rows,
            &[
                (
                    "layers/comp_+_top/components",
                    "UNITS=MM\nCMP 0 2 2 0 N J1 X ;\nTOP 0 2 2 0 N 0 0 1\n\
                     CMP 0 8 8 0 N J2 X ;\nTOP 0 8 8 0 N 0 0 1\n",
                ),
                ("layers/top/features", two),
                (
                    "layers/pwr/features",
                    "UNITS=MM\n$0 thr1400x1000x45x4x300\nP 2 2 0 P 0 0\nP 8 8 0 P 0 0\n",
                ),
                ("layers/bot/features", "UNITS=MM\n"),
                (
                    "layers/drill/features",
                    "UNITS=MM\n$0 r500\nP 2 2 0 P 0 0\nP 8 8 0 P 0 0\n",
                ),
                ("eda/data", &eda),
            ],
        )
    };
    let d = read("");
    let b = board(&d);
    assert_eq!(b.pads.len(), 2);
    let [zone] = b.zones.as_slice() else {
        panic!("{:?}", b.zones);
    };
    assert_eq!(zone.layer, Layer::Copper(1));
    assert_eq!(b.nets[zone.net.unwrap()].name, "GND");
    assert_eq!(zone.outline, b.outlines[0]);
    assert_eq!(zone.fill.len(), 0);
    assert_eq!(Ratsnest::of(b).open.len(), 0);
    assert_eq!(count(&d, "odb.layers.negative-plane-net"), 0);

    // Nobody knows which half of a split plane is where.
    let d = read("NET VCC\nSNT PLN S 0 0\n");
    assert_eq!(board(&d).zones.len(), 0);
    assert_eq!(count(&d, "odb.layers.negative-plane-net"), 1);
}

/// GT-ODB-7.8: the mask over a via is what the mask layers draw.
#[test]
fn a_via_is_open_where_the_mask_layer_opens_it() {
    let rows = [
        ("SMT", "SOLDER_MASK", ""),
        ("TOP", "SIGNAL", ""),
        ("BOT", "SIGNAL", ""),
        ("SMB", "SOLDER_MASK", ""),
        ("DRILL", "DRILL", ""),
    ];
    let mask = |smt: &str| {
        let d = read(
            &rows,
            &[
                (
                    "layers/smt/features",
                    &format!("UNITS=MM\n$0 r500\n$1 r800\n$2 rect3000x3000\n{smt}"),
                ),
                ("layers/smb/features", "UNITS=MM\n"),
                ("layers/top/features", "UNITS=MM\n$0 r600\nP 7 5 0 P 0 0\n"),
                ("layers/bot/features", "UNITS=MM\n$0 r600\nP 7 5 0 P 0 0\n"),
                (
                    "layers/drill/features",
                    "UNITS=MM\n$0 r300\nP 7 5 0 P 0 0\n",
                ),
                (
                    "eda/data",
                    "UNITS=MM\nLYR top bot drill\nNET A\nSNT VIA\nFID C 0 0\nFID C 1 0\n\
                     FID H 2 0\n",
                ),
            ],
        );
        let [via] = board(&d).vias.as_slice() else {
            panic!("{:?}", board(&d).vias);
        };
        assert!(via.tented(Side::Bottom));
        assert_eq!(via.position, mm(7.0, 5.0));
        (via.mask[0], via.ipc4761())
    };
    let open = |diameter| ViaMask::Open { diameter };
    assert_eq!(mask(""), (ViaMask::Covered, Some(Ipc4761::Ib)));
    let one_side = Some(Ipc4761::Ia);
    assert_eq!(mask("P 7 5 1 P 0 0\n"), (open(800_000), one_side));
    // An opening of something else that the via is in shows its land.
    assert_eq!(mask("P 8 5 2 P 0 0\n"), (open(600_000), one_side));
    assert_eq!(mask("P 9 5 2 P 0 0\n").0, ViaMask::Covered);
    // The order of the file counts.
    let both = "P 7 5 0 P 0 0\nP 7 5 1 P 0 0\n";
    assert_eq!(mask(both).0, open(800_000));
    assert_eq!(mask("P 8 5 2 P 0 0\nP 7 5 1 N 0 0\n").0, ViaMask::Covered);
}

/// GT-ODB-9.1, 9.5: attributes of a part say whether it is fitted and what the user wrote.
#[test]
fn attributes_of_a_part_are_read() {
    let d = read(
        &[("COMP_+_TOP", "COMPONENT", ""), ("TOP", "SIGNAL", "")],
        &[
            ("layers/top/features", "UNITS=MM\n"),
            (
                "layers/comp_+_top/components",
                "UNITS=MM\n@0 .no_pop\n@1 mpn\n@2 .comp_mount_type\n@3 critical\n&0 no\n\
                 &3 ACME-1\nCMP 0 2 2 0 N R1 X ;0,1=3,2=1,3\nCMP 0 4 4 0 N R2 X ;1=3\n\
                 PRP MPN 'P-2'\nPRP mpn 'P-3'\nCMP 0 6 6 0 N R3 X ;0=0\n",
            ),
        ],
    );
    let parts = &board(&d).components;
    let empty: Vec<bool> = parts.iter().map(|c| c.do_not_populate).collect();
    assert_eq!(empty, [true, false, false]);
    let own = |i: usize| -> Vec<(&str, &str)> {
        let p = parts[i].properties.iter();
        p.map(|(k, v)| (k.as_str(), v.as_str())).collect()
    };
    let name = ("part_name", "X");
    assert_eq!(own(0), [("critical", "true"), ("mpn", "ACME-1"), name]);
    assert_eq!(own(1), [("MPN", "P-2"), ("mpn", "P-3"), name]);
}

/// The CRC-32 of a zip.
fn crc32(data: &[u8]) -> u32 {
    !data.iter().fold(!0, |mut crc, &byte| {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            crc = (crc >> 1) ^ (0xEDB8_8320 & (crc & 1).wrapping_neg());
        }
        crc
    })
}

/// A zip of `files`, not compressed. The checksum of the file `damaged` is wrong.
fn zip(files: &[(String, String)], damaged: &str) -> Vec<u8> {
    let (mut out, mut directory) = (Vec::new(), Vec::new());
    for (path, text) in files {
        let at = u32::try_from(out.len()).unwrap().to_le_bytes();
        let size = u32::try_from(text.len()).unwrap().to_le_bytes();
        let crc = crc32(text.as_bytes()) ^ u32::from(path == damaged);
        let name = u16::try_from(path.len()).unwrap().to_le_bytes();
        // Method, time and date, then what both headers share.
        let mut shared = vec![0; 6];
        shared.extend([crc.to_le_bytes(), size, size].concat());
        shared.extend(name);
        shared.extend([0; 2]);
        out.extend(b"PK\x03\x04\x14\0\0\0");
        out.extend(&shared);
        out.extend(path.as_bytes());
        out.extend(text.as_bytes());
        directory.extend(b"PK\x01\x02\x14\0\x14\0\0\0");
        directory.extend(&shared);
        directory.extend([0; 10]);
        directory.extend(at);
        directory.extend(path.as_bytes());
    }
    let count = u16::try_from(files.len()).unwrap().to_le_bytes();
    let at = u32::try_from(out.len()).unwrap().to_le_bytes();
    let size = u32::try_from(directory.len()).unwrap().to_le_bytes();
    out.extend(directory);
    out.extend(b"PK\x05\x06\0\0\0\0");
    out.extend([count, count].concat());
    out.extend([size, at].concat());
    out.extend([0; 2]);
    out
}

/// A job with one copper layer that holds `pads` pads.
fn small(pads: usize) -> Vec<(String, String)> {
    let features = "UNITS=MM\n$0 r500\n".to_owned() + &"P 1 1 0 P 0 0\n".repeat(pads);
    job(
        &[("TOP", "SIGNAL", "")],
        &[("layers/top/features", &features)],
    )
}

/// GT-ARCHIVE-1.6: only the files that the board needs are unpacked and checked.
#[test]
fn files_of_a_zip_that_the_board_does_not_need_stay_packed() {
    let mut files = small(3);
    let top = "j/steps/pcb/layers/top/features";
    for extra in ["j/user/big", "j/steps/pcb/notes", "readme"] {
        files.push((extra.to_owned(), "x".repeat(5_000)));
    }
    let read = |damaged: &str, unpacked: usize| {
        let mut options = Options::default();
        options.limits.unpacked = unpacked;
        odb::read_archive("j.zip", &zip(&files, damaged), &options)
    };
    let refused = |r: Result<Design, Error>| matches!(r, Err(Error::Damaged(_)));
    for unneeded in ["j/user/big", "j/steps/pcb/notes", "readme"] {
        let d = read(unneeded, 1 << 20).unwrap();
        assert_eq!(board(&d).graphics.len(), 4, "{unneeded}");
        let all = archive::unpack("j.zip", &zip(&files, unneeded), &odb::Limits::default());
        assert!(matches!(all, Err(Error::Damaged(_))), "{unneeded}");
    }
    // Damage to a file that it needs is an error, not a board with less.
    assert!(refused(read(top, 1 << 20)));
    assert!(refused(read("j/matrix/matrix", 1 << 20)));
    // Only what lies in the folders of the job counts for its size.
    let needed: usize = files.iter().take(3).map(|(_, text)| text.len()).sum();
    assert!(read("", needed + 5_000).is_ok());
    assert!(matches!(read("", needed + 4_999), Err(Error::TooLarge(_))));
    let steps = odb::archive_steps("j.zip", &zip(&files, top), &Options::default()).unwrap();
    assert_eq!(steps[0].name, "PCB");
}

/// GT-LIMIT-1.1: a host chooses what a job may cost.
#[test]
fn the_limits_of_a_job_are_the_hosts() {
    let files = small(100);
    let bytes = zip(&files, "");
    let size: usize = files.iter().map(|(_, text)| text.len()).sum();
    let mut options = Options::default();
    options.limits.unpacked = size;
    let d = odb::read_archive("j.zip", &bytes, &options).unwrap();
    assert_eq!(count(&d, "odb.job.too-large"), 0);
    options.limits.unpacked = size - 1;
    let too_large = |r: Result<Design, Error>| matches!(r, Err(Error::TooLarge(_)));
    assert!(too_large(odb::read_archive("j.zip", &bytes, &options)));
    options.limits.unpacked = size;
    options.limits.entries = files.len() - 1;
    assert!(too_large(odb::read_archive("j.zip", &bytes, &options)));
    let names = archive::entry_names("j.zip", &bytes, &options.limits);
    assert!(matches!(names, Err(Error::TooLarge(_))));
    options.limits.entries = files.len();
    options.limits.records = 30;
    let d = odb::read_archive("j.zip", &bytes, &options).unwrap();
    assert_eq!(count(&d, "odb.job.too-large"), 1);
    assert!(board(&d).graphics.len() < 20);
}

/// GT-ODB-1.9: a job that is left unread is named, and can be asked for.
#[test]
fn the_other_jobs_of_an_archive_are_named() {
    let mut files = Vec::new();
    for (root, pads) in [("RevA", 1), ("RevB", 2)] {
        let own = small(pads).into_iter();
        files.extend(own.map(|(p, d)| (format!("{root}{}", &p[1..]), d)));
    }
    // An older job that the first one keeps is part of it.
    files.push(("RevA/user/old/matrix/matrix".to_owned(), String::new()));
    let read = |root: Option<&str>| {
        let mut options = Options::default();
        options.root = root.map(str::to_owned);
        odb::read_archive("fab.zip", &zip(&files, ""), &options)
    };
    // The outline is one graphic more.
    let pads = |d: &Design| board(d).graphics.len() - 1;
    let d = read(None).unwrap();
    assert_eq!(pads(&d), 1);
    let several = d.diagnostics.iter().find(|x| x.code == "odb.job.several");
    let several = several.unwrap();
    assert_eq!(
        several.message,
        "job: there is more than one job; read the one in RevA, not RevB"
    );
    assert_eq!(several.items, ["RevB"]);
    let limits = odb::Limits::default();
    let names = archive::entry_names("fab.zip", &zip(&files, ""), &limits).unwrap();
    let jobs = odb::find_jobs(&names);
    assert_eq!(jobs[2].root, "RevB");
    let d = read(Some(&jobs[2].root)).unwrap();
    assert_eq!((pads(&d), count(&d, "odb.job.several")), (2, 0));
    assert_eq!(read(Some("revc")).unwrap_err(), Error::NotAJob);
}

/// GT-ODB-1.1, 1.6, 1.9: discovering an unpacked archive and selecting a root in the ZIP
/// must give the same board even when the writer varied the folder spelling.
#[test]
fn a_job_keeps_its_layers_across_root_spellings() {
    let mut files = small(2);
    files[0].0 = "./J/MATRIX/matrix".to_owned();
    files[2].0 = "././j/steps/pcb/layers/top/features".to_owned();
    files.insert(0, ("j/matrix/matrix.Z".to_owned(), String::new()));
    files.push(("J/matrix/matrix".to_owned(), String::new()));
    let duplicate = "J/STEPS/PCB/LAYERS/TOP/FEATURES";
    files.push((duplicate.to_owned(), String::new()));
    files.extend(
        small(3)
            .into_iter()
            .map(|(p, d)| (format!("j2{}", &p[1..]), d)),
    );

    let bytes = zip(&files, duplicate);
    let mut options = Options::default();
    let names = archive::entry_names("fab.zip", &bytes, &options.limits).unwrap();
    let jobs = odb::find_jobs(&names);
    assert_eq!(jobs.len(), 2);
    let job = &jobs[0];
    assert_eq!(job.root, "./J");
    assert_eq!(job.matrix, names[1]);
    assert_eq!(job.files, names[..6]);
    assert!(odb::is_job_file(
        &job.root,
        "j/STEPS/pcb/layers/new/features"
    ));
    assert!(!odb::is_job_file(&job.root, "j2/steps/pcb/profile"));

    options.root = Some(job.root.clone());
    let packed = odb::read_archive("fab.zip", &bytes, &options).unwrap();
    assert_eq!(board(&packed).graphics.len(), 3);
    assert_eq!(
        odb::read_files("fab.zip", &as_files(&files), &options).unwrap(),
        packed
    );
    let mut source: BTreeMap<_, _> = files
        .into_iter()
        .map(|(p, d)| (p, d.into_bytes()))
        .collect();
    let opened = odb::open_job("fab.zip", job, &mut source, &options).unwrap();
    assert_eq!(opened.design, packed);
    assert_eq!(opened.read, [names[3].as_str(), &names[1], &names[2]]);
}

/// GT-ODB-1.1, 1.6, 1.9. Extra separators at the job boundary leave the
/// matrix and layers together, with their original names for a source.
#[test]
fn repeated_separators_after_the_job_folder_keep_one_board() {
    let mut files = small(2);
    files[0].0 = "j//matrix/matrix".to_owned();
    files[2].0 = "j///steps/pcb/layers/top/features".to_owned();
    files.push(("J/matrix/matrix.Z".to_owned(), String::new()));
    let bytes = zip(&files, "");
    let mut options = Options::default();
    let names = archive::entry_names("fab.zip", &bytes, &options.limits).unwrap();
    let jobs = odb::find_jobs(&names);
    assert_eq!(jobs.len(), 1);
    let job = &jobs[0];
    assert_eq!(job.matrix, names[0]);
    assert_eq!(job.files, names);
    assert!(job.files.iter().all(|p| odb::is_job_file(&job.root, p)));
    assert!(!odb::is_job_file(&job.root, "j2//steps/pcb/profile"));

    let packed = odb::read_archive("fab.zip", &bytes, &options).unwrap();
    assert_eq!(board(&packed).graphics.len(), 3);
    assert_eq!(count(&packed, "odb.job.several"), 0);
    options.root = Some("J/".to_owned());
    assert_eq!(
        odb::read_files("fab.zip", &as_files(&files), &options).unwrap(),
        packed
    );
    let mut source: BTreeMap<_, _> = files
        .into_iter()
        .map(|(p, d)| (p, d.into_bytes()))
        .collect();
    let opened = odb::open_job("fab.zip", job, &mut source, &options).unwrap();
    assert_eq!(opened.design, packed);
    assert_eq!(opened.read.len(), 3);
}

/// GT-ODB-1.6, 1.9: an absolute root must never select the current folder or vice versa.
#[test]
fn an_archive_can_hold_both_absolute_and_relative_jobs() {
    let mut files = Vec::new();
    for (prefix, pads) in [("/", 1), ("./", 2)] {
        files.extend(
            small(pads)
                .into_iter()
                .map(|(p, d)| (format!("{prefix}{}", &p[2..]), d)),
        );
    }
    let bytes = zip(&files, "");
    let mut options = Options::default();
    let names = archive::entry_names("fab.zip", &bytes, &options.limits).unwrap();
    let jobs = odb::find_jobs(&names);
    assert_eq!(jobs.len(), 2);
    let first = odb::read_archive("fab.zip", &bytes, &options).unwrap();
    let note = first
        .diagnostics
        .iter()
        .find(|d| d.code == "odb.job.several")
        .unwrap();
    assert_eq!(note.items, ["/"]);
    for (job, graphics) in jobs.iter().zip([3, 2]) {
        assert_eq!(job.files.len(), 3);
        options.root = Some(job.root.clone());
        let design = odb::read_archive("fab.zip", &bytes, &options).unwrap();
        assert_eq!(board(&design).graphics.len(), graphics);
    }
}

/// GT-ODB-2.1: an invalid step in the matrix must not replace a valid board.
#[test]
fn the_matrix_cannot_name_an_empty_step_or_a_nested_folder() {
    for name in ["", "pcb/layers", r"pcb\layers"] {
        let mut files = job(&[], &[]);
        writeln!(files[0].1, "STEP {{\nCOL=0\nNAME={name}\n}}").unwrap();
        let input = as_files(&files);
        let mut options = Options::default();
        let steps = odb::steps(&input, &options).unwrap();
        assert_eq!(steps.len(), 1);
        assert_eq!(steps[0].name, "PCB");
        let read = odb::read_files_with("j", &input, &options).unwrap();
        assert_eq!(read.step, "PCB");
        options.step = Some(name.to_owned());
        let wanted = odb::read_files("j", &input, &options);
        assert!(matches!(wanted, Err(Error::MissingStep { .. })));
    }
}

/// GT-ODB-2.3: what a host needs to offer the steps of a job.
#[test]
fn the_steps_say_what_they_are() {
    let matrix = "STEP {\nCOL=2\nNAME=Board\n}\nSTEP {\nCOL=1\nNAME=Panel\n}\n";
    let files: Vec<(String, String)> = [
        ("j/matrix/matrix", matrix),
        ("j/steps/panel/stephdr", "STEP-REPEAT {\nNAME=BOARD\n}\n"),
        ("j/steps/board/eda/data", "UNITS=MM\n"),
        ("j/steps/board/profile", PROFILE),
    ]
    .map(|(path, text)| (path.to_owned(), text.to_owned()))
    .into();
    let options = Options::default();
    let steps = odb::steps(&as_files(&files), &options).unwrap();
    let of = |s: &Step| (s.name.clone(), s.panel, s.parts, s.preferred);
    let got: Vec<_> = steps.iter().map(of).collect();
    assert_eq!(
        got,
        [
            ("Panel".to_owned(), true, false, false),
            ("Board".to_owned(), false, true, true)
        ]
    );
    let packed = odb::archive_steps("j.zip", &zip(&files, ""), &options);
    assert_eq!(packed.unwrap(), steps);
    let mut source: BTreeMap<String, Vec<u8>> = files
        .into_iter()
        .map(|(path, text)| (path, text.into_bytes()))
        .collect();
    let paths: Vec<String> = source.keys().cloned().collect();
    let jobs = odb::find_jobs(&paths);
    let listed = odb::job_steps(&jobs[0], &mut source, &options);
    assert_eq!(listed.unwrap(), steps);
    let d = odb::open_job("j", &jobs[0], &mut source, &options).unwrap();
    assert!(
        d.design
            .diagnostics
            .iter()
            .any(|x| x.code == "odb.job.step" && x.items == ["Board", "Panel"])
    );
    source.clear();
    let gone = odb::job_steps(&jobs[0], &mut source, &options);
    assert!(matches!(gone, Err(Error::Unreadable(_))));
}

/// GT-DIAG-1.6: what a note is about is in its fields, with every name.
#[test]
fn notes_carry_their_layer_step_and_names() {
    let rows = [
        ("COMP_+_TOP", "COMPONENT", ""),
        ("TOP", "SIGNAL", ""),
        ("BOT", "SIGNAL", ""),
        ("DRILL", "DRILL", "START_NAME=NONE\nEND_NAME=NONE"),
    ];
    let mut top = "UNITS=MM\n".to_owned();
    for k in 0..9 {
        writeln!(top, "${k} odd{k}").unwrap();
    }
    for k in 0..9 {
        writeln!(top, "P {k} 1 {k} P 0 0").unwrap();
    }
    top.push_str("X 1\n");
    let parts = "UNITS=MM\nCMP 0 2 2 0 M U1 P\nCMP 0 4 4 0 M U2 P\n";
    let d = read(
        &rows,
        &[
            ("layers/top/features", &top),
            ("layers/comp_+_top/components", parts),
            (
                "layers/drill/features",
                "UNITS=MM\n$0 r500\nP 5 5 0 P 0 0\n",
            ),
        ],
    );
    let of = |code: &str| {
        let note = d.diagnostics.iter().find(|x| x.code == code).expect(code);
        let items: Vec<&str> = note.items.iter().map(String::as_str).collect();
        (note.layer.as_deref(), items, note.count)
    };
    let symbols: Vec<String> = (0..9).map(|k| format!("odd{k}")).collect();
    let symbols = symbols.iter().map(String::as_str).collect();
    assert_eq!(of("odb.symbols.unknown"), (Some("TOP"), symbols, Some(9)));
    assert_eq!(
        of("odb.features.unknown-record"),
        (Some("TOP"), vec![], None)
    );
    assert_eq!(of("odb.drill.span"), (Some("DRILL"), vec![], None));
    assert_eq!(of("odb.layers.missing"), (None, vec!["BOT"], None));
    assert_eq!(
        of("odb.components.mirror"),
        (None, vec!["U1", "U2"], Some(2))
    );
    assert_eq!(of("odb.eda.missing"), (None, vec!["PCB"], None));
}

/// GT-ODB-7.7: the plane has the gaps of its layer and no other ones.
#[test]
fn a_negative_plane_gets_no_other_gaps() {
    let rows = |polarity| {
        [
            ("TOP", "SIGNAL", "POLARITY=POSITIVE"),
            ("GND", "POWER_GROUND", polarity),
        ]
    };
    let files = [("layers/gnd/features", "UNITS=MM\n$0 r900\nP 5 5 0 P 0 0\n")];
    let clearance = |polarity| board(&read(&rows(polarity), &files)).plane_clearance;
    assert_eq!(clearance("POLARITY=NEGATIVE"), Some(0));
    assert_eq!(clearance("POLARITY=POSITIVE"), None);
}

/// GT-ODB-7.2: a hole that the job has twice gives its pin one pad. The other record stays.
#[test]
fn a_pin_with_two_records_of_its_hole_has_one_pad() {
    let rows = [
        ("COMP_+_TOP", "COMPONENT", ""),
        ("TOP", "SIGNAL", ""),
        ("BOT", "SIGNAL", ""),
        ("DRILL", "DRILL", "START_NAME=TOP\nEND_NAME=BOT"),
    ];
    let land = "UNITS=MM\n$0 r1500\nP 5 5 0 P 0 0\n";
    let eda = "HDR test\nUNITS=MM\nLYR TOP BOT DRILL\nNET A\nSNT TOP T 0 0\nFID C 0 0\nFID C 1 0\n\
        FID H 2 0\nFID H 2 1\n#\nPKG P 1 0 0 1 1\nPIN 1 T 0 0 0 E S\n";
    let part = "UNITS=MM\nCMP 0 5 5 0 N J1 P\nTOP 0 5 5 0 N 0 0 1\n";
    let of = |second: &str| {
        let holes = format!("UNITS=MM\n$0 r800\nP 5 5 0 P 0 0\n{second}\n");
        let files = [
            ("layers/top/features", land),
            ("layers/bot/features", land),
            ("layers/drill/features", &holes),
            ("layers/comp_+_top/components", part),
            ("eda/data", eda),
        ];
        let d = read(&rows, &files);
        let b = board(&d);
        (b.pads.len(), b.holes.len(), b.fabrication.holes.len())
    };
    assert_eq!(of("P 5.002 5 0 P 0 0"), (1, 1, 2));
    // Another hole of the pin is another pad.
    assert_eq!(of("P 6 5 0 P 0 0"), (2, 0, 2));
}

/// GT-ODB-8.5: a layer that the model has no name for says what the matrix calls it.
#[test]
fn a_layer_without_a_kind_of_its_own_keeps_its_type() {
    let rows = [
        ("TOP", "SIGNAL", ""),
        ("MILL", "ROUT", ""),
        ("NOTES", "DOCUMENT", "ADD_TYPE=FLEX_AREA"),
    ];
    let d = read(&rows, &[]);
    let functions: Vec<_> = board(&d)
        .layers
        .iter()
        .map(|l| (l.name.as_str(), l.function.as_deref()))
        .collect();
    assert_eq!(
        functions,
        [
            ("TOP", None),
            ("MILL", Some("ROUT")),
            ("NOTES", Some("DOCUMENT,FLEX_AREA")),
            ("profile", None)
        ]
    );
}

/// GT-ODB-7.10: the items of a job have the ids that its records have.
#[test]
fn items_have_the_ids_of_their_records() {
    let rows = [
        ("COMP_+_TOP", "COMPONENT", ""),
        ("TOP", "SIGNAL", ""),
        ("BOT", "SIGNAL", ""),
        ("DRILL", "DRILL", ""),
    ];
    let top = "UNITS=MM\n$0 r1000\n$1 r200\nP 2 2 0 P 0 0;;ID=p1\nP 5 5 0 P 0 0;;ID=v-top\n\
               L 2 2 5 5 1 P 0;;ID=t1\nS P 0;;ID=z1\nOB 6 6 I\nOS 6 7\nOS 7 7\nOS 6 6\nOE\nSE\n";
    let bottom = "UNITS=MM\n$0 r1000\nP 5 5 0 P 0 0;;ID=v-bot\nP 8 2 0 N 0 0;;ID=g1\n";
    let drill = "UNITS=MM\n$0 r300\nP 5 5 0 P 0 0;;ID=v1\nP 9 9 0 P 0 0;;ID=h1\n";
    let eda = "UNITS=MM\nLYR top bot drill\nNET GND\nSNT TOP T 0 0\nFID C 0 0\nSNT VIA\n\
               FID C 0 1\nFID C 1 0\nFID H 2 0\nSNT TRC\nFID C 0 2\nFID C 0 3\n\
               PKG ONE 1 0 0 1 1\nPIN 1 T 0 0 0 E S\n";
    let parts = "UNITS=MM\nCMP 0 2 2 0 N U1 P ;;ID=c1\nTOP 0 2 2 0 N 0 0 1\n";
    let d = read(
        &rows,
        &[
            ("eda/data", eda),
            ("layers/top/features", top),
            ("layers/bot/features", bottom),
            ("layers/drill/features", drill),
            ("layers/comp_+_top/components", parts),
        ],
    );
    let b = board(&d);
    let id = |id: &Option<String>| id.clone().unwrap_or_default();
    let cleared = b.graphics.iter().find(|g| g.clear).unwrap();
    assert_eq!(
        [
            id(&b.components[0].id),
            id(&b.pads[0].id),
            id(&b.vias[0].id),
            id(&b.tracks[0].id),
            id(&b.zones[0].id),
            id(&cleared.id),
            id(&b.holes[0].id),
        ],
        ["c1", "p1", "v1", "t1", "z1", "g1", "h1"]
    );
}
