//! How complete the hole data of sets and jobs is (`specs/STATISTICS-HOLES.md`).
use ecad_model::fabrication::Evidence;
use ecad_model::layer::{Layer, LayerSpan};
use gerber_tools::odb::{self, OdbFile, Options};
use gerber_tools::statistics::holes::{self, HoleCount, HoleStatistics};
use gerber_tools::{SetOptions, SetRead, SourceBytes, read_set_with};

fn set(files: &[(&str, &str)]) -> SetRead {
    let files: Vec<_> = files
        .iter()
        .map(|&(name, text)| SourceBytes {
            name,
            data: text.as_bytes(),
        })
        .collect();
    read_set_with(&files, &SetOptions::default())
}

fn count(files: &[(&str, &str)]) -> HoleStatistics {
    set(files).hole_statistics()
}

/// A drill file in millimetres with a file function, tool definitions and a body.
fn drill(function: &str, tools: &str, body: &str) -> String {
    let function = match function {
        "" => String::new(),
        _ => format!("; #@! TF.FileFunction,{function}\n"),
    };
    format!("M48\n{function}METRIC\n{tools}%\n{body}M30\n")
}

fn round(holes: usize) -> HoleCount {
    HoleCount { holes, slots: 0 }
}

#[track_caller]
fn assert_sums(found: &HoleStatistics) {
    let of = |pick: fn(HoleCount) -> usize| {
        let parts = [found.unique, found.duplicates, found.conflicting];
        assert_eq!(pick(found.all), parts.into_iter().map(pick).sum::<usize>());
        let groups: usize = found.groups.iter().map(|g| pick(g.count)).sum();
        assert_eq!(pick(found.all), groups);
    };
    of(|c| c.holes);
    of(|c| c.slots);
}

/// GT-STAT-4.1, GT-STAT-4.3, GT-STAT-4.4, GT-STAT-4.8, GT-STAT-4.9
#[test]
fn holes_count_by_file_diameter_plating_and_layers() {
    let plated = drill(
        "Plated,1,2,PTH",
        "T1C0.3\nT2C1.0\n",
        "T1\nX1.0Y1.0\nX2.0Y1.0\nT2\nX5.0Y5.0\nX6.0Y6.0G85X8.0Y6.0\n",
    );
    let guessed = drill("", "T1C3.0\n", "T1\nX9.0Y9.0\n");
    let silent = drill("", "T1C0.3\n", "T1\nX1.5Y3.0\nX2.5Y3.0\nX3.5Y3.0\n");
    let empty = drill("NonPlated,1,2,NPTH", "", "");
    let found = count(&[
        ("a.drl", &plated),
        ("a-NPTH.drl", &guessed),
        ("b.drl", &silent),
        ("c.drl", &empty),
    ]);
    let files: Vec<_> = found.files.iter().map(|f| (&*f.file, f.count)).collect();
    let mixed = HoleCount { holes: 3, slots: 1 };
    assert_eq!(
        files,
        [
            ("a.drl", mixed),
            ("a-NPTH.drl", round(1)),
            ("b.drl", round(3)),
            ("c.drl", round(0)),
        ]
    );
    let rows: Vec<_> = found
        .groups
        .iter()
        .map(|g| (g.file, g.diameter_mm, g.plated, g.span, g.count))
        .collect();
    let through = Some(LayerSpan::THROUGH);
    let slot = HoleCount { holes: 1, slots: 1 };
    assert_eq!(
        rows,
        [
            (Some(0), 0.3, Some(true), through, round(2)),
            (Some(0), 1.0, Some(true), through, slot),
            (Some(1), 3.0, Some(false), None, round(1)),
            (Some(2), 0.3, None, None, round(3)),
        ]
    );
    assert_eq!(found.groups[1].plating, Evidence::Stated);
    let shares = |s: holes::EvidenceShares| [s.stated, s.inferred, s.unknown, s.known];
    assert_eq!(shares(found.plating).map(|s| s.count), [4, 1, 3, 5]);
    assert_eq!(found.plating.known.percent, Some(62.5));
    assert_eq!(shares(found.span).map(|s| s.count), [4, 0, 4, 4]);
    assert_eq!(found.diameter.unspecified.count, 8);
    assert_eq!(found.diameter.finished_known.percent, Some(0.0));
    assert_eq!(found.unique.total(), 8);
    assert_sums(&found);

    let none = count(&[("a.gtl", "%FSLAX46Y46*%%MOMM*%%ADD10C,1*%D10*X0Y0D03*M02*")]);
    assert_eq!((none.files.len(), none.plating.stated.percent), (0, None));
}

/// GT-STAT-4.5, GT-STAT-4.7: a Gerber and an Excellon file of the same holes, which round apart.
#[test]
fn repeated_holes_are_told_from_different_ones() {
    let gerber = "%FSLAX46Y46*%%MOMM*%%TF.FileFunction,Plated,1,2,PTH,Drill*%%ADD10C,1*%D10*\
        X1002000Y1000000D03*X8000000Y6000000D02*X6000000D01*X3000000Y3000000D03*M02*";
    let program = drill(
        "",
        "T1C1.0\n",
        "T1\nX1.0Y1.0\nX6.0Y6.0G85X8.0Y6.0\nX1.01Y1.0\n",
    );
    let read = set(&[("a.drl", &program), ("a-drl.gbr", gerber)]);
    let found = read.hole_statistics();
    assert_eq!(found.all, HoleCount { holes: 4, slots: 2 });
    assert_eq!(found.unique, HoleCount { holes: 3, slots: 1 });
    assert_eq!(found.duplicates, HoleCount { holes: 1, slots: 1 });
    assert_eq!((found.conflicting.total(), found.conflicts.places), (0, 0));
    assert_eq!(found.notes, []);
    assert_sums(&found);

    // GT-STAT-4.2: the board has each hole once.
    let board = holes::of(&read.design).unwrap();
    assert_eq!((board.all, board.duplicates.total()), (found.unique, 0));
    assert_eq!(board.notes[0].code, "gerber.statistics.merged-holes");
    assert_eq!(holes::of(&ecad_model::Design::default()), None);
}

/// GT-STAT-4.6
#[test]
fn holes_that_contradict_each_other_are_counted_by_what_differs() {
    let via = |kind: &str| format!("; #@! TA.AperFunction,Plated,PTH,ViaDrill,{kind}\nT1C0.3\n");
    let at = "T1\nX1.0Y1.0\n";
    let same = drill("Plated,1,4,PTH", "T1C0.3\n", at);
    let of = |other: &str| {
        let found = count(&[("a.drl", &same), ("b.drl", other)]);
        assert_sums(&found);
        let c = found.conflicts;
        assert_eq!(found.conflicting.total(), 2 * c.places);
        [c.places, c.diameter, c.plating, c.span, c.protection]
    };
    assert_eq!(of(&drill("Plated,1,4,PTH", "T1C0.304\n", at)), [0; 5]);
    assert_eq!(of(&drill("", "T1C0.3\n", at)), [0; 5]);
    assert_eq!(of(&drill("Plated,1,4,PTH", &via("Filled"), at)), [0; 5]);
    let wider = drill("Plated,1,4,PTH", "T1C0.31\n", at);
    assert_eq!(of(&wider), [1, 1, 0, 0, 0]);
    let bare = drill("NonPlated,1,4,NPTH", "T1C0.3\n", at);
    assert_eq!(of(&bare), [1, 0, 1, 0, 0]);
    let blind = drill("Plated,1,2,Blind", "T1C0.3\n", at);
    assert_eq!(of(&blind), [1, 0, 0, 1, 0]);

    let closed = |kind: &str| drill("Plated,1,4,PTH", &via(kind), at);
    let found = count(&[
        ("a.drl", &closed("Ia")),
        ("b.drl", &closed("VII")),
        ("c.drl", &closed("V")),
    ]);
    assert_eq!(found.conflicts.protection, 1, "{found:?}");
    assert_eq!(found.conflicting, round(3));
}

/// GT-STAT-4.5: vias of one axis on different layers.
#[test]
fn stacked_vias_are_different_holes() {
    let at = "T1\nX1.0Y1.0\n";
    let tools = "T1C0.1\n";
    let top = drill("Plated,1,2,Blind", tools, at);
    let next = drill("Plated,2,3,Buried", tools, at);
    let stacked = [("a.drl", &*top), ("b.drl", &*next)];
    let found = count(&[stacked[0], stacked[1], ("n.gbr", &inner(4))]);
    assert_eq!((found.unique, found.conflicts.places), (round(2), 0));
    let spans: Vec<_> = found.groups.iter().filter_map(|g| g.span).collect();
    let span = |a, b| LayerSpan {
        from: Layer::Copper(a),
        to: Layer::Copper(b),
    };
    assert_eq!(spans, [span(0, 1), span(1, 2)]);

    // A hole through both of them makes one place of the three.
    let through = drill("Plated,1,4,PTH", tools, at);
    let found = count(&[stacked[0], ("c.drl", &through), stacked[1]]);
    assert_eq!((found.conflicting, found.conflicts.span), (round(3), 1));
}

/// GT-STAT-4.5: holes that each lie near the next are one, in whatever order the files have them.
#[test]
fn a_chain_of_holes_is_one_place_in_any_order() {
    let at = |x: &str| drill("Plated,1,2,PTH", "T1C0.3\n", &format!("T1\nX{x}Y1.0\n"));
    let [a, b, c] = ["1.0", "1.003", "1.006"].map(at);
    for order in [[&a, &b, &c], [&a, &c, &b], [&b, &c, &a], [&c, &a, &b]] {
        let found = count(&[
            ("a.drl", order[0]),
            ("b.drl", order[1]),
            ("c.drl", order[2]),
        ]);
        assert_eq!((found.unique, found.duplicates), (round(1), round(2)));
    }
    let far = count(&[("a.drl", &a), ("c.drl", &c)]);
    assert_eq!(far.unique, round(2));
}

/// GT-STAT-4.12: a back drill widens the hole of a via and contradicts it in nothing.
#[test]
fn a_back_drill_is_a_hole_of_its_own() {
    let at = "T1\nX1.0Y1.0\n";
    let via = drill("Plated,1,4,PTH", "T1C0.3\n", at);
    let bottom = inner(4);
    let of = |others: &[&str]| {
        let names = ["b.drl", "c.drl", "d.drl"];
        let others = names.into_iter().zip(others.iter().copied());
        let files: Vec<_> = [("a.drl", &*via), ("n.gbr", &*bottom)]
            .into_iter()
            .chain(others)
            .collect();
        let found = count(&files);
        assert_sums(&found);
        (found.unique, found.duplicates, found.conflicts.places)
    };
    let named = "; #@! TA.AperFunction,NonPlated,NPTH,BackDrill\nT1C0.5\n";
    let named = drill("NonPlated,3,4,Blind", named, at);
    let silent = drill("NonPlated,3,4,Blind", "T1C0.5\n", at);
    let above = drill("NonPlated,1,2,Blind", "T1C0.5\n", at);
    assert_eq!(of(&[&named]), (round(2), round(0), 0));
    assert_eq!(of(&[&silent]), (round(2), round(0), 0));
    assert_eq!(of(&[&named, &silent]), (round(2), round(1), 0));
    assert_eq!(of(&[&named, &above]), (round(3), round(0), 0));
    // An unplated hole that is no wider contradicts the plating.
    let equal = drill("NonPlated,1,4,NPTH", "T1C0.3\n", at);
    assert_eq!(of(&[&equal]), (round(0), round(0), 1));
}

/// GT-STAT-4.6, GT-STAT-4.12: the source report has the holes that the board has, whatever is in one axis.
#[test]
fn both_reports_count_the_same_holes() {
    let of = |drills: &[(&str, f64)]| {
        let texts = drills.iter().map(|(function, diameter)| {
            let tools = format!("T1C{diameter}\n");
            drill(function, &tools, "T1\nX1.0Y1.0\n")
        });
        let texts: Vec<String> = texts.collect();
        let bottom = inner(4);
        let names = ["a.drl", "b.drl", "c.drl"];
        let mut files: Vec<(&str, &str)> = names
            .into_iter()
            .zip(texts.iter().map(String::as_str))
            .collect();
        files.push(("n.gbr", &bottom));
        let read = set(&files);
        files.reverse();
        let found = read.hole_statistics();
        assert_sums(&found);
        let other = count(&files);
        assert_eq!(
            (other.unique, other.conflicts),
            (found.unique, found.conflicts)
        );
        let c = found.conflicts;
        assert_eq!(c.span, 0);
        let board = read.details().unwrap().drilling;
        let holes = found.unique.total() + c.places;
        assert_eq!(
            holes,
            board.round + board.slots + board.back_drills,
            "{drills:?}"
        );
        (holes, [c.places, c.diameter, c.plating])
    };
    let blind = ("Plated,1,2,Blind", 0.4);
    let silent = ("", 0.4);
    let deep = ("NonPlated,3,4,Blind", 0.6);
    // Nothing tells which of the two others the silent one is.
    assert_eq!(of(&[blind, silent, deep]), (3, [0; 3]));
    assert_eq!(of(&[blind, silent]), (1, [0; 3]));
    assert_eq!(of(&[blind, deep]), (2, [0; 3]));
    // A wider unplated hole on the same layers is the same opening, unless the files call it a back drill.
    let through = ("Plated,1,4,PTH", 0.4);
    let bare = ("NonPlated,1,4,NPTH", 0.6);
    assert_eq!(of(&[through, bare]), (1, [1; 3]));
    assert_eq!(of(&[through, bare, silent]), (1, [1; 3]));
    assert_eq!(of(&[through, deep, bare]), (2, [1; 3]));
    // Without known layers it may be a back drill.
    let loose = ("NonPlated", 0.6);
    assert_eq!(of(&[through, loose]), (2, [0; 3]));
    let plain = ("Plated", 0.4);
    assert_eq!(of(&[plain, deep]), (2, [0; 3]));
    assert_eq!(of(&[plain, bare]), (2, [0; 3]));
}

/// The bottom copper of a board with `count` layers.
fn inner(count: u8) -> String {
    format!("%FSLAX46Y46*%%MOMM*%%TF.FileFunction,Copper,L{count},Bot*%%ADD10C,1*%D10*X0Y0D03*M02*")
}

/// GT-STAT-4.4
#[test]
fn a_routed_cut_is_one_slot() {
    let cut = |back: bool| {
        let path = if back {
            "G00X4.0Y2.0\nM15\nG01X4.0Y1.0\nG01X1.0Y1.0\nM16\n"
        } else {
            "G00X1.0Y1.0\nM15\nG01X4.0Y1.0\nG01X4.0Y2.0\nM16\n"
        };
        drill("Plated,1,2,PTH", "T1C1.0\n", &format!("T1\n{path}"))
    };
    let other = drill("Plated,1,2,PTH", "T1C1.0\n", "T1\nX1.0Y1.0G85X4.0Y2.0\n");
    let (there, back) = (cut(false), cut(true));
    let found = count(&[("a.drl", &there), ("b.drl", &back), ("c.drl", &other)]);
    let slots = |slots| HoleCount { holes: 0, slots };
    assert_eq!((found.all, found.duplicates), (slots(3), slots(1)));
    // The straight slot has the same ends and another path.
    assert_eq!(found.unique, slots(2));
}

/// GT-STAT-4.3, 4.4 and GT-DRILL-7.4. The two plots describe the same arc.
#[test]
fn mixed_drill_formats_keep_source_order_and_count_each_arc_once() {
    let gerber = "%FSLAX46Y46*%%MOMM*%%TF.FileFunction,Plated,1,2,PTH,Route*%%ADD10C,1*%\
        D10*X0Y0D02*G03X10000000I5000000D01*M02*";
    let program = drill(
        "Plated,1,2,PTH",
        "T1C1.0\n",
        "T1\nG00X0.0Y0.0\nG03X10.0I5.0\n",
    );
    let sources = ["route.gbr", "route.drl"];
    let read = set(&[(sources[0], gerber), (sources[1], &program)]);
    let found = read.hole_statistics();
    assert_eq!(
        found
            .files
            .iter()
            .map(|f| f.file.as_str())
            .collect::<Vec<_>>(),
        sources
    );
    assert_eq!(found.all, HoleCount { holes: 0, slots: 2 });
    assert_eq!(found.duplicates.slots, 1);
    let board = read.design.board.unwrap();
    assert_eq!(board.fabrication.hole_sources, sources);
    assert!(board.holes.len() > 2);
    assert_eq!(board.fabrication.holes.len(), board.holes.len());
    assert!(board.fabrication.holes.iter().all(|h| h.source == Some(1)));
}

fn job(drill: &str, tools: &str) -> HoleStatistics {
    let matrix = "STEP {\nCOL=1\nNAME=PCB\n}\n\
        LAYER {\nROW=1\nCONTEXT=BOARD\nTYPE=SIGNAL\nNAME=TOP\n}\n\
        LAYER {\nROW=2\nCONTEXT=BOARD\nTYPE=SIGNAL\nNAME=BOT\n}\n\
        LAYER {\nROW=3\nCONTEXT=BOARD\nTYPE=DRILL\nNAME=DRILL\nSTART_NAME=TOP\nEND_NAME=BOT\n}\n\
        LAYER {\nROW=4\nCONTEXT=BOARD\nTYPE=DRILL\nNAME=DEEP\nADD_TYPE=BACKDRILL\n}\n";
    let files = [
        ("j/matrix/matrix", matrix),
        ("j/steps/pcb/layers/drill/features", drill),
        ("j/steps/pcb/layers/drill/tools", tools),
        (
            "j/steps/pcb/layers/deep/features",
            "UNITS=MM\n$0 r500\nP 1 1 0 P 0 0\n",
        ),
    ]
    .map(|(path, text)| OdbFile {
        path,
        data: text.as_bytes(),
    });
    let design = odb::read_files("j", &files, &Options::default()).unwrap();
    holes::of(&design).unwrap()
}

/// GT-STAT-4.2, GT-STAT-4.9, GT-STAT-4.11
#[test]
fn a_job_tells_its_finished_diameters() {
    let tools = "UNITS=MM\nTOOLS {\nNUM=1\nTYPE=PLATED\nFINISH_SIZE=500\nDRILL_SIZE=600\n}\n\
        TOOLS {\nNUM=2\nTYPE=PLATED\nFINISH_SIZE=700\nDRILL_SIZE=800\n}\n\
        TOOLS {\nNUM=3\nTYPE=NON_PLATED\n}\n";
    let features = "UNITS=MM\n$0 r500\n$1 r800\n$2 r900\n\
        P 1 1 0 P 1 0\nP 2 1 1 P 2 0\nP 3 1 2 P 3 0\nP 3 1 2 P 3 0\n";
    let found = job(features, tools);
    assert_eq!(found.files.len(), 1);
    assert_eq!(found.files[0].count, round(4));
    let d = found.diameter;
    let counts = [d.finished, d.drilled, d.unspecified, d.finished_known].map(|s| s.count);
    assert_eq!(counts, [1, 1, 2, 2]);
    assert_eq!((found.unique, found.duplicates), (round(3), round(1)));
    assert_eq!(found.span.stated.percent, Some(100.0));
    assert_eq!(found.notes[0].code, "odb.drill.backdrill");
    assert_sums(&found);
}

/// GT-STAT-4.5: many slots of one centre and length, and many holes at one place, take no quadratic time.
#[test]
fn crowded_places_stay_quick() {
    use std::fmt::Write as _;
    let mut body = "T1\n".to_owned();
    for i in 0..20_000 {
        let angle = f64::from(i) * std::f64::consts::PI / 20_000.0;
        let (y, x) = angle.sin_cos();
        writeln!(body, "X{x:.4}Y{y:.4}G85X{:.4}Y{:.4}", -x, -y).unwrap();
        body.push_str("X9.0Y9.0\n");
    }
    let text = drill("Plated,1,2,PTH", "T1C0.1\n", &body);
    let start = std::time::Instant::now();
    let found = count(&[("a.drl", &text)]);
    assert_eq!(found.duplicates.holes, 19_999);
    assert_sums(&found);
    assert!(start.elapsed().as_secs() < 20, "{:?}", start.elapsed());
}
