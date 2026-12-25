//! Round 8: the stack-up of ODB++ jobs.

use std::fmt::Write as _;

use ecad_model::layer::DEFAULT_BOARD_THICKNESS;
use ecad_model::{Board, Design, Severity};
use gerber_tools::odb::{self, OdbFile, Options};

type Rows<'a> = &'a [(&'a str, &'a str, &'a str)];

/// Component layer, four coppers with dielectrics between them, and a through drill.
const FOUR: Rows<'static> = &[
    ("COMP_+_TOP", "COMPONENT", ""),
    ("TOP", "SIGNAL", ""),
    ("D1", "DIELECTRIC", ""),
    ("L2", "SIGNAL", ""),
    ("D2", "DIELECTRIC", ""),
    ("L3", "SIGNAL", ""),
    ("D3", "DIELECTRIC", ""),
    ("BOT", "SIGNAL", ""),
    ("DRILL", "DRILL", "START_NAME=TOP\nEND_NAME=BOT"),
];
fn read(rows: Rows<'_>, extra: &[(&str, &str)]) -> Design {
    read_from("", rows, extra)
}

/// Reads a job whose `misc/info` is `info`.
fn read_from(info: &str, rows: Rows<'_>, extra: &[(&str, &str)]) -> Design {
    let mut matrix = "STEP {\nCOL=1\nNAME=PCB\n}\n".to_owned();
    for (i, (name, kind, more)) in rows.iter().enumerate() {
        write!(
            matrix,
            "LAYER {{\nROW={}\nCONTEXT=BOARD\nTYPE={kind}\nNAME={name}\n{more}\n}}\n",
            i + 1
        )
        .unwrap();
    }
    let mut files = vec![
        ("j/matrix/matrix".to_owned(), matrix),
        (
            "j/steps/pcb/profile".to_owned(),
            "UNITS=MM\nS P 0\nOB 0 0 I\nOS 0 10\nOS 10 10\nOS 10 0\nOS 0 0\nOE\nSE\n".to_owned(),
        ),
    ];
    if !info.is_empty() {
        files.push(("j/misc/info".to_owned(), info.to_owned()));
    }
    for (path, text) in extra {
        let path = format!("j/steps/pcb/{path}");
        files.push((path, (*text).to_owned()));
    }
    let list: Vec<OdbFile<'_>> = files
        .iter()
        .map(|(path, data)| OdbFile {
            path,
            data: data.as_bytes(),
        })
        .collect();
    odb::read_files("j", &list, &Options::default()).unwrap()
}

fn board(d: &Design) -> &Board {
    d.board.as_ref().unwrap()
}

/// The severity and messages of the diagnostics with `code`.
fn found<'d>(d: &'d Design, code: &str) -> Vec<(Severity, &'d str)> {
    d.diagnostics
        .iter()
        .filter(|x| x.code == code)
        .map(|x| (x.severity, x.message.as_str()))
        .collect()
}

fn stack(copper: &str) -> Design {
    stack_from("", copper)
}

fn stack_from(info: &str, copper: &str) -> Design {
    let dielectric = "UNITS=MM\n.layer_dielectric=0.4\n";
    let extra: Vec<(&str, &str)> = [
        ("layers/top/attrlist", copper),
        ("layers/l2/attrlist", copper),
        ("layers/l3/attrlist", copper),
        ("layers/bot/attrlist", copper),
        ("layers/d1/attrlist", dielectric),
        ("layers/d2/attrlist", dielectric),
        ("layers/d3/attrlist", dielectric),
    ]
    .to_vec();
    read_from(info, FOUR, &extra)
}

/// GO8-1: a metric copper weight is a thickness in micrometres; a small one is in ounces.
#[test]
fn metric_copper_weight_is_micrometres() {
    for (file, copper, noted) in [
        ("UNITS=MM\n.copper_weight=35\n", 35_000, false),
        ("UNITS=MM\n.copper_weight=17.5\n", 17_500, false),
        ("UNITS=MM\n.copper_weight=9\n", 9_000, true),
        ("UNITS=MM\n.copper_weight=5\n", 5_000, true),
        ("UNITS=MM\n.copper_weight=1\n", 34_798, true),
        ("UNITS=MM\n.copper_weight=0.5\n", 17_399, true),
        ("UNITS=INCH\n.copper_weight=1\n", 34_798, false),
        ("UNITS=INCH\n.copper_weight=10\n", 347_980, false),
    ] {
        let d = stack(file);
        assert_eq!(board(&d).stackup[0].thickness, copper, "{file}");
        assert_eq!(board(&d).thickness, 1_200_000 + 4 * copper, "{file}");
        let notes = found(&d, "odb.stackup.copper-weight");
        assert_eq!(!notes.is_empty(), noted, "{file}: {notes:?}");
        assert!(notes.iter().all(|n| n.0 == Severity::Info), "{notes:?}");
    }
}

/// The order of GT-ODB-10.2: KiCad's explicit thickness, then the weight, then one ounce.
#[test]
fn an_explicit_copper_thickness_comes_before_the_weight() {
    let kicad = "UNITS=MM\nODB_SOURCE=KiCad EDA\n";
    let other = "UNITS=MM\nODB_SOURCE=Other\n";
    for (info, file, copper, noted) in [
        (
            kicad,
            ".layer_dielectric=0.07\n.copper_weight=35\n",
            70_000,
            false,
        ),
        // The weight is not looked at, so there is nothing to say about it.
        (
            kicad,
            ".layer_dielectric=0.009\n.copper_weight=9\n",
            9_000,
            false,
        ),
        (
            kicad,
            "UNITS=INCH\n.layer_dielectric=0.0014\n.copper_weight=1\n",
            35_560,
            false,
        ),
        // Without a usable thickness the rule of the weight stays.
        (kicad, ".copper_weight=35\n", 35_000, false),
        (
            kicad,
            ".layer_dielectric=0\n.copper_weight=70\n",
            70_000,
            false,
        ),
        (kicad, ".copper_weight=1\n", 34_798, true),
        (kicad, "", 34_798, false),
        // Only KiCad is known to mean the copper with it.
        (
            other,
            ".layer_dielectric=0.07\n.copper_weight=35\n",
            35_000,
            false,
        ),
    ] {
        let d = stack_from(info, file);
        assert_eq!(board(&d).stackup[0].thickness, copper, "{info}{file}");
        assert_eq!(board(&d).thickness, 1_200_000 + 4 * copper, "{info}{file}");
        let notes = found(&d, "odb.stackup.copper-weight");
        assert_eq!(!notes.is_empty(), noted, "{info}{file}: {notes:?}");
    }
}

/// GO8-19 (g)
#[test]
fn a_stack_without_its_core_is_partial() {
    let rows: Rows<'_> = &[
        ("TOP", "SIGNAL", ""),
        ("PP1", "DIELECTRIC", ""),
        ("L2", "SIGNAL", ""),
        ("L3", "SIGNAL", ""),
        ("PP2", "DIELECTRIC", ""),
        ("BOT", "SIGNAL", ""),
    ];
    let a = "UNITS=MM\n.layer_dielectric=0.1\n";
    let d = read(
        rows,
        &[("layers/pp1/attrlist", a), ("layers/pp2/attrlist", a)],
    );
    assert_eq!(board(&d).thickness, DEFAULT_BOARD_THICKNESS);
    assert_eq!(board(&d).stackup.len(), 0);
    assert_eq!(found(&d, "odb.stackup.partial").len(), 1);
    // The tool table of a through drill tells whether the sum is the whole board.
    let mut rows = rows.to_vec();
    rows.push(("DRILL", "DRILL", ""));
    for (thickness, want, entries) in [(1_600, 1_600_000, 0), (350, 339_192, 6)] {
        let tools = format!("UNITS=MM\nTHICKNESS={thickness}\n");
        let d = read(
            &rows,
            &[
                ("layers/pp1/attrlist", a),
                ("layers/pp2/attrlist", a),
                ("layers/drill/tools", &tools),
            ],
        );
        assert_eq!(board(&d).thickness, want);
        assert_eq!(board(&d).stackup.len(), entries);
    }
}

/// GT-ODB-10.2: the matrix tells core from prepreg and names the material.
#[test]
fn the_matrix_names_the_kind_and_material_of_a_dielectric() {
    use ecad_model::stackup::DielectricKind;
    let rows = [
        ("TOP", "SIGNAL", ""),
        (
            "D1",
            "DIELECTRIC",
            "DIELECTRIC_TYPE=PREPREG\nDIELECTRIC_NAME=PP-006",
        ),
        ("L2", "SIGNAL", ""),
        ("D2", "DIELECTRIC", "DIELECTRIC_TYPE=CORE"),
        ("L3", "SIGNAL", ""),
        ("D3", "DIELECTRIC", "DIELECTRIC_TYPE=NONE"),
        ("BOT", "SIGNAL", ""),
    ];
    let thick = "UNITS=MM\n.layer_dielectric=0.4\n";
    let design = read(
        &rows,
        &[
            ("layers/d1/attrlist", thick),
            ("layers/d2/attrlist", thick),
            ("layers/d3/attrlist", thick),
        ],
    );
    let entries = board(&design)
        .stackup
        .iter()
        .filter(|e| e.name.starts_with('D'));
    let got: Vec<_> = entries.map(|e| (e.kind, e.substance.as_str())).collect();
    let expected = [
        (Some(DielectricKind::Prepreg), "PP-006"),
        (Some(DielectricKind::Core), ""),
        (None, ""),
    ];
    assert_eq!(got, expected);
}
