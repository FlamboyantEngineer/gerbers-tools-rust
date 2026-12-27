//! Filled, capped, plugged and covered vias in Gerber, Excellon and ODB++ files.

use std::fmt::Write as _;

use ecad_model::Board;
use ecad_model::board::ViaProtection;
use ecad_model::geometry::Point;
use ecad_model::layer::Layer;
use gerber_tools::odb::{OdbFile, Options, read_files};
use gerber_tools::{SourceFile, group_files, read_set};

const OPEN: ViaProtection = ViaProtection {
    filled: false,
    capped: false,
    plugged: [false; 2],
    covered: [false; 2],
};
/// Vias at 1, 2, 3 and 4 mm, from the top to the bottom.
const DRILL: &str = "M48\nMETRIC\nT1C0.3\n%\nT1\nX1.0Y1.0\nX2.0Y1.0\nX3.0Y1.0\nX4.0Y1.0\nM30\n";
const COPPER: &str = "%TF.FileFunction,Copper,L1,Top*%\n%FSLAX46Y46*%\n%MOMM*%\n%ADD10C,0.6*%\nD10*\nX1000000Y1000000D03*\nM02*\n";

/// Artwork with one flash of 0.3 mm at each place, in µm.
fn flashes(function: &str, places: &[(i64, i64)]) -> String {
    let mut out = format!(
        "%TF.FileFunction,{function}*%\n%FSLAX46Y46*%\n%MOMM*%\n%ADD10C,0.300000*%\nD10*\n"
    );
    for (x, y) in places {
        writeln!(out, "X{}Y{}D03*", x * 1000, y * 1000).unwrap();
    }
    out + "M02*\n"
}

fn read(files: &[(&str, &str)]) -> (Board, Vec<String>) {
    let files: Vec<_> = files
        .iter()
        .map(|&(name, text)| SourceFile { name, text })
        .collect();
    let design = read_set(&files);
    let codes = design.diagnostics.iter().map(|d| d.code.clone()).collect();
    (design.board.unwrap(), codes)
}

/// The protection of the holes, from the left.
fn holes(board: &Board) -> Vec<ViaProtection> {
    let mut holes: Vec<_> = board.holes.iter().collect();
    holes.sort_by_key(|h| h.position.x);
    holes.iter().map(|h| h.protection).collect()
}

/// GT-LAYER-8.1, GT-LAYER-8.2: the files that KiCad plots for closed vias.
#[test]
fn kicad_layers_of_closed_vias_set_the_protection_of_the_holes() {
    let fill = flashes("Other,Filling", &[(1000, 1000), (2000, 1000)]);
    let cap = flashes("Other,Capping", &[(1000, 1000)]);
    // Rounded otherwise than the drill file.
    let plug = flashes("Other,Plugging-Back", &[(3001, 999)]);
    let cover = flashes("Other,Covering-Front", &[(3000, 1000)]);
    let tent = flashes("Other,Tenting-Front", &[(4000, 1000)]);
    let (board, codes) = read(&[
        ("amp-F_Cu.gbr", COPPER),
        ("amp-filling-front-back.gbr", &fill),
        ("amp-capping-front-back.gbr", &cap),
        ("amp-plugging-back.gbr", &plug),
        ("amp-covering-front.gbr", &cover),
        ("amp-tenting-front.gbr", &tent),
        ("amp-PTH.drl", DRILL),
    ]);
    assert_eq!(
        holes(&board),
        [
            ViaProtection {
                filled: true,
                capped: true,
                ..OPEN
            },
            ViaProtection {
                filled: true,
                ..OPEN
            },
            ViaProtection {
                plugged: [false, true],
                covered: [true, false],
                ..OPEN
            },
            OPEN,
        ]
    );
    assert!(codes.is_empty(), "{codes:?}");
    // They are shown on layers of their own, not on copper or mask.
    let user = |l: Layer| matches!(l, Layer::User(_));
    assert_eq!(board.graphics.iter().filter(|g| user(g.layer)).count(), 6);
}

/// GT-LAYER-8.1
#[test]
fn a_viafill_layer_fills_vias() {
    let fill = flashes("Viafill", &[(2000, 1000)]);
    let (board, _) = read(&[("a.gbr", &fill), ("a.drl", DRILL)]);
    let filled: Vec<_> = holes(&board).iter().map(|p| p.filled).collect();
    assert_eq!(filled, [false, true, false, false]);
}

/// GT-LAYER-8.3
#[test]
fn a_layer_pair_limits_the_marks_to_its_vias() {
    let fill = flashes("Other,Filling", &[(1000, 1000), (2000, 1000)]);
    let blind = "M48\nMETRIC\nT1C0.1\n%\nT1\nX1.0Y1.0\nM30\n";
    let (board, codes) = read(&[
        ("amp-F_Cu.gbr", COPPER),
        ("amp-filling-front-in1.gbr", &fill),
        ("amp-front-in1.drl", blind),
        ("amp-PTH.drl", DRILL),
    ]);
    let filled: Vec<_> = board
        .holes
        .iter()
        .filter(|h| h.protection.filled)
        .map(|h| (h.position, h.span.is_some()))
        .collect();
    assert_eq!(filled, [(Point::from_mm(1.0, 1.0), true)]);
    // The one at 2 mm is over a through via only.
    assert_eq!(codes, ["gerber.layers.no-hole-to-protect"]);
}

/// GT-DRILL-5.3
#[test]
fn the_function_of_a_tool_says_how_its_vias_are_closed() {
    let drill = "M48\nMETRIC\n#@! TA.AperFunction,Plated,PTH,ViaDrill,VII\nT1C0.3\n\
        #@! TA.AperFunction,Plated,PTH,ViaDrill\nT2C0.4\n\
        #@! TA.AperFunction,Plated,PTH,ComponentDrill\nT3C0.8\n\
        %\nT1\nX1.0Y1.0\nT2\nX2.0Y1.0\nT3\nX3.0Y1.0\nM30\n"
        .replace("#@!", "; #@!");
    let full = ViaProtection {
        filled: true,
        capped: true,
        ..OPEN
    };
    let (board, _) = read(&[("a-PTH.drl", &drill)]);
    assert_eq!(holes(&board), [full, OPEN, OPEN]);

    let gerber = "%TF.FileFunction,Plated,1,2,PTH*%\n%FSLAX46Y46*%\n%MOMM*%\n\
        %TA.AperFunction,ViaDrill,V*%\n%ADD10C,0.3*%\n%TD*%\n%ADD11C,0.3*%\n\
        D10*\nX1000000Y1000000D03*\nD11*\nX2000000Y1000000D03*\nM02*\n";
    let filled = ViaProtection {
        filled: true,
        ..OPEN
    };
    let (board, _) = read(&[("a-PTH-drl.gbr", gerber)]);
    assert_eq!(holes(&board), [filled, OPEN]);
    // The same holes in an Excellon file that does not say it.
    let (board, _) = read(&[("a-PTH-drl.gbr", gerber), ("a-PTH.drl", DRILL)]);
    assert_eq!(holes(&board), [filled, OPEN, OPEN, OPEN]);
}

/// GT-GROUP-1.3
#[test]
fn layers_of_closed_vias_join_the_group_of_their_board() {
    let mut paths = Vec::new();
    for board in ["amp", "psu"] {
        for layer in [
            "F_Cu",
            "filling-front-back",
            "capping-in1-in2",
            "plugging-front",
            "covering-back",
            "tenting-front",
        ] {
            paths.push(format!("{board}-{layer}.gbr"));
        }
    }
    let groups = group_files(&paths, &mut |_: &str| Ok(None));
    let names: Vec<_> = groups
        .iter()
        .map(|g| (g.name.as_str(), g.documents.len()))
        .collect();
    assert_eq!(names, [("amp", 6), ("psu", 6)]);
}

/// GT-ODB-7.6
#[test]
fn odb_layers_of_closed_vias_set_the_protection_of_the_vias() {
    let rows = [
        ("TOP", "SIGNAL", ""),
        ("BOT", "SIGNAL", ""),
        ("DRILL_1-2", "DRILL", "START_NAME=TOP\nEND_NAME=BOT"),
        (
            "FILLING_TOP-BOT",
            "DOCUMENT",
            "START_NAME=TOP\nEND_NAME=BOT",
        ),
        (
            "CAPPING_TOP-BOT",
            "DOCUMENT",
            "START_NAME=TOP\nEND_NAME=BOT",
        ),
        ("PLUGGING_BACK", "DOCUMENT", ""),
        ("COVERING_FRONT", "DOCUMENT", ""),
    ];
    let mut matrix = "STEP {\nCOL=1\nNAME=PCB\n}\n".to_owned();
    for (i, (name, kind, more)) in rows.iter().enumerate() {
        let row = i + 1;
        write!(
            matrix,
            "LAYER {{\nROW={row}\nCONTEXT=BOARD\nTYPE={kind}\nNAME={name}\n{more}\n}}\n"
        )
        .unwrap();
    }
    let pads = |xs: &[i32]| {
        let mut out = "UNITS=MM\n$0 r300\n".to_owned();
        for x in xs {
            writeln!(out, "P {x} 1 0 P 0 0").unwrap();
        }
        out.into_bytes()
    };
    let eda = "UNITS=MM\nLYR drill_1-2 filling_top-bot\nNET A\nSNT VIA\nFID H 0 0\nFID H 1 0\n\
        SNT VIA\nFID H 0 1\nSNT VIA\nFID H 0 2\n";
    let files = [
        ("matrix/matrix", matrix.into_bytes()),
        ("steps/pcb/eda/data", eda.as_bytes().to_vec()),
        ("steps/pcb/layers/drill_1-2/features", pads(&[1, 2, 3])),
        ("steps/pcb/layers/filling_top-bot/features", pads(&[1])),
        ("steps/pcb/layers/capping_top-bot/features", pads(&[1])),
        ("steps/pcb/layers/plugging_back/features", pads(&[2])),
        ("steps/pcb/layers/covering_front/features", pads(&[2, 9])),
    ];
    let files: Vec<_> = files
        .iter()
        .map(|(path, data)| OdbFile { path, data })
        .collect();
    let design = read_files("job", &files, &Options::default()).unwrap();
    let mut vias = design.board.unwrap().vias;
    vias.sort_by_key(|v| v.position.x);
    let read: Vec<_> = vias.iter().map(|v| v.protection).collect();
    assert_eq!(
        read,
        [
            ViaProtection {
                filled: true,
                capped: true,
                ..OPEN
            },
            ViaProtection {
                plugged: [false, true],
                covered: [true, false],
                ..OPEN
            },
            OPEN,
        ]
    );
    let missed = design
        .diagnostics
        .iter()
        .filter(|d| d.code == "odb.vias.no-hole-to-protect");
    assert_eq!(missed.count(), 1);
}
