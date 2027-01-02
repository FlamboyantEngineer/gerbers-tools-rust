//! What a caller says about the files of a set, and what it learns about each.
use std::collections::BTreeMap;

use ecad_model::layer::{Layer, LayerSpan, Side};
use gerber_tools::excellon::Format;
use gerber_tools::{
    FileHint, FileKind, Limits, SetOptions, SetRead, SourceBytes, group_files, identify,
    open_group_with, read_set_with,
};

const FLASH: &str = "%FSLAX46Y46*%%MOMM*%%ADD10C,1*%D10*X0Y0D03*M02*";

fn read(files: &[(&str, &str)], options: &SetOptions) -> SetRead {
    let files: Vec<SourceBytes<'_>> = files
        .iter()
        .map(|&(name, text)| SourceBytes {
            name,
            data: text.as_bytes(),
        })
        .collect();
    read_set_with(&files, options)
}

fn on(layer: Layer) -> FileHint {
    FileHint {
        layer: Some(layer),
        ..FileHint::default()
    }
}

fn kinds(set: &SetRead) -> Vec<(&str, FileKind)> {
    set.files
        .iter()
        .map(|f| (f.name.as_str(), f.kind))
        .collect()
}

/// GT-LAYER-2.1 and 5.5: an identification-only read must agree with the full plot.
#[test]
fn an_escaped_profile_function_survives_the_object_limit() {
    let name = "outline.gtl";
    let text = "%FSLAX46Y46*%%MOMM*%G04 #@! TF.FileFunction,Copper,L1,Top*\
        %TF.FileFunc\ntion,Pro\\u0066ile,\\u0050*%G04 TF.FileFunction,Legend*\
        M02*%TF.FileFunction,Copper,L2,Bot*%";
    let expected = FileKind::Gerber(Some(Layer::BoardOutline));
    assert_eq!(identify(name, text), expected);
    let mut options = SetOptions::default();
    for limit in [usize::MAX, 0] {
        options.limits.objects = limit;
        let set = read(&[(name, text)], &options);
        assert_eq!(set.files[0].kind, expected);
        assert_eq!(set.files[0].function.as_deref(), Some("Profile,P"));
        assert!(set.design.board.unwrap().build.edge_plating);
    }
}

/// GT-DRILL-5.1 and 5.3: a tool can override the file's declared plating.
#[test]
fn drill_reports_and_tools_use_decoded_active_attributes() {
    let name = "a-PTH.drl";
    let text = "M48\n; #@! TF.FileFunction,Plated,1,4,PTH\n\
        ; #@! TF.FileFunction,Non\\u0050lated,1,\\u0032,NPTH*\nMETRIC\n\
        T1C0.5\n; #@! TA.AperFunction,Pl\\u0061ted,PTH,ViaDrill,V\\u0049I\n\
        T2C0.3\n%\nT1\nX1.0Y1.0\nT2\nX2.0Y1.0\nM30\n; #@! TF.FileFunction,Plated,1,4,PTH\n";
    let expected = FileKind::Drill {
        plated: Some(false),
    };
    assert_eq!(identify(name, text), expected);
    let set = read(&[(name, text)], &SetOptions::default());
    let file = &set.files[0];
    assert_eq!(file.kind, expected);
    assert_eq!(file.function.as_deref(), Some("NonPlated,1,2,NPTH"));
    let board = set.design.board.unwrap();
    assert_eq!(board.copper_layer_count, 2);
    assert!(!board.holes[0].drill.plated);
    assert!(board.holes[1].drill.plated && board.holes[1].protection.capped);
}

/// GT-SET-1.1, GT-SET-2.1: layers that no name tells are given by the caller.
#[test]
fn a_caller_assigns_layers() {
    let names = ["TOP.art", "L2_GND.art", "L3_PWR.art", "BOTTOM.art"];
    let files = names.map(|name| (name, FLASH));
    let options = SetOptions::default()
        .with_hint(
            "L2_GND.art",
            FileHint {
                negative: Some(true),
                ..on(Layer::Copper(1))
            },
        )
        .with_hint("L3_PWR.art", on(Layer::Copper(2)));
    let set = read(&files, &options);
    let layers = [
        Layer::TOP_COPPER,
        Layer::Copper(1),
        Layer::Copper(2),
        Layer::BOTTOM_COPPER,
    ];
    let expected: Vec<_> = names
        .into_iter()
        .zip(layers.map(|l| FileKind::Gerber(Some(l))))
        .collect();
    assert_eq!(kinds(&set), expected);
    assert_eq!(set.files.iter().filter(|f| f.negative).count(), 1);
    assert_eq!(set.design.diagnostics, []);
    let board = set.design.board.unwrap();
    assert_eq!(board.copper_layer_count, 4);
    assert_eq!(board.negative_planes, [Layer::Copper(1)]);
    assert_eq!(
        board.graphics.iter().map(|g| g.layer).collect::<Vec<_>>(),
        layers
    );
}

/// GT-SET-1.2: a layer that was chosen stays, and files that share numbers go around it.
#[test]
fn a_chosen_inner_layer_is_never_renumbered() {
    let options = SetOptions::default()
        .with_hint("x.gbr", on(Layer::Copper(2)))
        .with_hint("a.gtl", on(Layer::Silkscreen(Side::Bottom)));
    let set = read(
        &[
            ("a.gtl", FLASH),
            ("a.g1", FLASH),
            ("a.gp1", FLASH),
            ("x.gbr", FLASH),
        ],
        &options,
    );
    let layers: Vec<_> = set.files.iter().map(|f| f.kind).collect();
    let expected = [
        Layer::Silkscreen(Side::Bottom),
        Layer::Copper(1),
        Layer::Copper(3),
        Layer::Copper(2),
    ];
    assert_eq!(layers, expected.map(|l| FileKind::Gerber(Some(l))));
}

/// GT-SET-1.3, GT-SET-2.2: plating, span and number format of drill files.
#[test]
fn a_caller_describes_drill_files() {
    let drill = "M48\nMETRIC,TZ\nT1C0.3\n%\nT1\nX10000Y0\nM30\n";
    let format = Format {
        metric: true,
        int_digits: 4,
        dec_digits: 2,
        leading_kept: false,
    };
    let hint = FileHint {
        plated: Some(false),
        span: Some((2, 1)),
        drill_format: Some(format),
        ..FileHint::default()
    };
    let files = [
        ("a.gtl", FLASH),
        ("a.g1", FLASH),
        ("a.gbl", FLASH),
        ("a.drl", drill),
    ];
    let set = read(&files, &SetOptions::default().with_hint("a.drl", hint));
    let report = &set.files[3];
    let blind = LayerSpan {
        from: Layer::TOP_COPPER,
        to: Layer::Copper(1),
    };
    assert_eq!(
        report.kind,
        FileKind::Drill {
            plated: Some(false)
        }
    );
    assert_eq!(
        (report.span, report.drill_format),
        (Some(blind), Some(format))
    );
    assert!(!report.drill_format_assumed);
    let hole = &set.design.board.unwrap().holes[0];
    assert_eq!((hole.position.x, hole.drill.plated), (100_000_000, false));
    assert_eq!(hole.span, Some(blind));

    // Without a hint, the format is a guess that the artwork corrects.
    let near = FLASH.replace("X0Y0", "X1000000Y0");
    let set = read(
        &[("a.gtl", &near), ("a.drl", drill)],
        &SetOptions::default(),
    );
    let guess = &set.files[1];
    assert!(guess.drill_format_assumed);
    let guess = guess.drill_format.unwrap();
    assert_eq!((guess.int_digits, guess.dec_digits), (2, 4));

    // Gerber artwork without a file function gives holes when it is said to be a drill file.
    let hint = FileHint {
        plated: Some(true),
        ..on(Layer::Drill)
    };
    let set = read(
        &[("holes.gbr", FLASH)],
        &SetOptions::default().with_hint("holes.gbr", hint),
    );
    let board = set.design.board.unwrap();
    assert_eq!((board.holes.len(), board.graphics.len()), (1, 0));
}

/// GT-SET-2.1, GT-LAYER-2.4: a function without a layer is not lost.
#[test]
fn a_function_without_a_layer_is_named() {
    let score =
        format!("%TF.GenerationSoftware,KiCad,Pcbnew,9.0.1*%%TF.FileFunction,Vcut*%{FLASH}");
    let set = read(
        &[("amp-score.gbr", &score), ("amp-x.gbr", FLASH)],
        &SetOptions::default(),
    );
    assert_eq!(set.files[0].function.as_deref(), Some("Vcut"));
    let notes: Vec<_> = set
        .design
        .diagnostics
        .iter()
        .map(|d| d.code.as_str())
        .collect();
    assert_eq!(
        notes,
        [
            "gerber.layers.unmapped-function",
            "gerber.layers.unidentified"
        ]
    );
    assert!(set.design.diagnostics[0].message.contains("Vcut"));
    assert_eq!(
        set.design.source.generator.as_deref(),
        Some("KiCad Pcbnew 9.0.1")
    );
    assert_eq!(set.thickness, None);
    let plain = read(&[("a.gtl", FLASH)], &SetOptions::default());
    assert_eq!(plain.design.source.generator, None);
}

/// GT-SET-3.1: records of a netlist and hints by path, from a set in Latin-1 on any source.
#[test]
fn a_group_takes_options_and_gives_the_netlist_records() {
    let lands = "%FSLAX46Y46*%%MOMM*%%ADD10C,1.6*%D10*X10000000Y10000000D03*M02*";
    let netlist = "P  UNITS CUST 1\n\
        327L\u{e4}rm            R1    -1          A01X+010000Y+010000X1600Y1600R000 S0\n999\n";
    let netlist: Vec<u8> = netlist.chars().map(|c| c as u8).collect();
    let job = r#"{"GeneralSpecs":{"BoardThickness":0.8},"FilesAttributes":[{"Path":"L1.art"}]}"#;
    let mut files = BTreeMap::from([
        ("/fab/amp.gbrjob".to_owned(), job.as_bytes().to_vec()),
        ("/fab/L1.art".to_owned(), lands.into()),
        ("/fab/amp.ipc".to_owned(), netlist),
    ]);
    let paths: Vec<String> = files.keys().cloned().collect();
    let groups = group_files(&paths, &mut files);
    assert_eq!(groups.len(), 1, "{groups:?}");
    let options = SetOptions::default().with_hint("/fab/L1.art", on(Layer::TOP_COPPER));
    let set = open_group_with(&groups[0], &mut files, &options).unwrap();
    let points = &set.netlist.as_ref().unwrap().netlists[0].netlist.points;
    assert_eq!(points.len(), 1);
    assert_eq!(points[0].net.as_deref(), Some("L\u{e4}rm"));
    assert_eq!(set.files[0].name, "/fab/L1.art");
    assert_eq!(set.files[1].kind, FileKind::Netlist);
    assert_eq!(set.thickness, Some(800_000));
    assert_eq!(set.read.len(), 3);
    let board = set.design.board.unwrap();
    assert_eq!(board.nets[board.graphics[0].net.unwrap()].name, "L\u{e4}rm");
}

/// GT-LIMIT-1.1: a caller can lower the limits, and not raise them.
#[test]
fn limits_can_be_lowered() {
    let grid = FLASH.replace("%ADD10C,1*%", "%ADD10C,1*%%SRX100Y100I2J2*%");
    let macros = FLASH.replace(
        "%ADD10C,1*%",
        &format!("%AMA*{}%%ADD10A*%", "21,1,1,1,0,0,0*".repeat(1_000)),
    );
    let with = |limits| SetOptions {
        limits,
        ..SetOptions::default()
    };
    let objects = |n| Limits {
        objects: n,
        ..Limits::default()
    };
    for (limit, expected, codes) in [
        (1_000, 1_000, &["gerber.gerber.limit"][..]),
        (usize::MAX, 10_000, &[]),
    ] {
        let set = read(&[("a.gtl", &grid)], &with(objects(limit)));
        assert_eq!(set.design.board.unwrap().graphics.len(), expected);
        let found: Vec<_> = set
            .design
            .diagnostics
            .iter()
            .map(|d| d.code.as_str())
            .collect();
        assert_eq!(found, codes);
    }
    // Without work no copper is followed, and the netlist names none.
    let netlist =
        "P  UNITS CUST 1\n327SIG              R1    -1          A01X+000000Y+000000\n999\n";
    for (work, named) in [(0.0, 0), (1.0, 1)] {
        let limits = Limits {
            work,
            ..Limits::default()
        };
        let set = read(&[("a.gtl", FLASH), ("a.ipc", netlist)], &with(limits));
        let board = set.design.board.unwrap();
        let found = board.graphics.iter().filter(|g| g.net.is_some()).count();
        assert_eq!(found, named, "{work}");
    }
    for (work, drawn) in [(0.0, false), (1.0, true), (f64::INFINITY, true)] {
        let limits = Limits {
            work,
            ..Limits::default()
        };
        let set = read(&[("a.gtl", &macros)], &with(limits));
        let graphics = &set.design.board.unwrap().graphics;
        assert_eq!(!graphics.is_empty(), drawn, "{work}");
    }
}

/// GT-DIAG-1.5: a diagnostic has its file, line and count as data.
#[test]
fn a_problem_has_its_file_and_line() {
    let drill =
        "M48\r\nMETRIC\r\nT1C0.5\r\n%\r\nT1\r\nX1.0Y1.0\r\nT2X2.0Y1.0\r\nX3.0Y1.0\r\nM30\r\n";
    let gerber = "%FSLAX46Y46*%\n%MOMM*%\nD10*\nX0Y0D03*\nX1Y0D03*\nM02*\n";
    let set = read(
        &[("a: b.drl", drill), ("a.gtl", gerber)],
        &SetOptions::default(),
    );
    let found: Vec<_> = set
        .design
        .diagnostics
        .iter()
        .map(|d| (d.code.as_str(), d.file.as_deref(), d.line, d.count))
        .collect();
    assert_eq!(
        found,
        [
            (
                "gerber.drill.undefined-tool",
                Some("a: b.drl"),
                Some(7),
                Some(2)
            ),
            (
                "gerber.gerber.undefined-aperture",
                Some("a.gtl"),
                Some(4),
                Some(2)
            ),
        ]
    );
    let cut = read(
        &[("a.gtl", "%FSLAX46Y46*%\n%MOMM*%\n")],
        &SetOptions::default(),
    );
    assert_eq!(cut.design.diagnostics[0].code, "gerber.gerber.no-end");
    assert_eq!(cut.design.diagnostics[0].line, None);
}

/// GT-LAYER-2.4, GT-WRITE-2.2: what a layer is for stays with it, and comes back when the layer is
/// written.
#[test]
fn a_layer_keeps_a_function_that_the_model_has_no_layer_for() {
    let file = |function: &str| {
        format!(
            "%TF.FileFunction,{function}*%%FSLAX46Y46*%%MOMM*%%ADD10C,0.2*%D10*X0Y0D02*X9000000D01*M02*"
        )
    };
    let functions = |board: &ecad_model::Board| -> Vec<Option<String>> {
        board.layers.iter().map(|l| l.function.clone()).collect()
    };
    let (cut, copper) = (file("Vcut,Top"), file("Copper,L1,Top"));
    let set = read(
        &[("a.gbr", &cut), ("b.gbr", &copper)],
        &SetOptions::default(),
    );
    let board = set.design.board.unwrap();
    assert_eq!(functions(&board), [Some("Vcut,Top".to_owned()), None]);
    let options = gerber_tools::write::Options::default();
    let written = gerber_tools::write::layer(&board, board.layers[0].layer, &options).unwrap();
    assert!(written.text.contains("%TF.FileFunction,Vcut,Top*%"));
    let mut other = board.clone();
    other.layers[0].function = Some("ROUT".to_owned());
    let written = gerber_tools::write::layer(&other, board.layers[0].layer, &options).unwrap();
    assert!(written.text.contains("%TF.FileFunction,OtherDrawing,"));
}
