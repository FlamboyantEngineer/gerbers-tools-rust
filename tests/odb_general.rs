//! ODB++ jobs as other programs write them: what a host learns of nets, masks, parts and steps.

use std::fmt::Write as _;

use ecad_model::board::{Ipc4761, ViaMask};
use ecad_model::layer::{Layer, Side};
use ecad_model::ratsnest::Ratsnest;
use ecad_model::{Board, Design, Point};
use gerber_tools::odb::{self, OdbFile, Options};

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
    assert!(zone.fill.is_empty());
    assert!(Ratsnest::of(b).open.is_empty());
    assert_eq!(count(&d, "odb.layers.negative-plane-net"), 0);

    // Nobody knows which half of a split plane is where.
    let d = read("NET VCC\nSNT PLN S 0 0\n");
    assert!(board(&d).zones.is_empty());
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
