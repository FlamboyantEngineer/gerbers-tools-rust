//! Round 8: odd but legal ODB++ jobs, and damaged ones that must not pass in silence.

use std::fmt::Write as _;
use std::time::{Duration, Instant};

use ecad_model::board::{PadKind, PadShape};
use ecad_model::geometry::{Point, Shape};
use ecad_model::layer::{Layer, LayerSpan, Side};
use ecad_model::{Board, Design, Severity};
use gerber_tools::Error;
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
const J1: (&str, &str) = (
    "layers/comp_+_top/components",
    "UNITS=MM\nCMP 0 5 5 0 N J1 X ;\nTOP 0 5 5 0 N 0 0 1\n",
);
const J1_ON_TOP: (&str, &str) = (
    "eda/data",
    "UNITS=MM\nLYR top\nNET A\nSNT TOP T 0 0\nFID C 0 0\n",
);
const LAYERS: [&str; 5] = ["top", "l2", "l3", "bot", "drill"];

fn read_step(rows: Rows<'_>, extra: &[(&str, &str)], step: Option<&str>) -> Result<Design, Error> {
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
    for (path, text) in extra {
        let path = match path.strip_prefix('/') {
            Some(root) => format!("j/{root}"),
            None => format!("j/steps/pcb/{path}"),
        };
        files.push((path, (*text).to_owned()));
    }
    let list: Vec<OdbFile<'_>> = files
        .iter()
        .map(|(path, data)| OdbFile {
            path,
            data: data.as_bytes(),
        })
        .collect();
    let mut options = Options::default();
    options.step = step.map(str::to_owned);
    odb::read_files("j", &list, &options)
}

fn read(rows: Rows<'_>, extra: &[(&str, &str)]) -> Design {
    read_step(rows, extra, None).unwrap()
}

/// A job whose top layer holds `features`.
fn top(features: &str) -> Design {
    read(FOUR, &[("layers/top/features", features)])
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

fn on_top(d: &Design) -> Vec<&Shape> {
    board(d)
        .graphics
        .iter()
        .filter(|g| g.layer == Layer::TOP_COPPER)
        .map(|g| &g.shape)
        .collect()
}

fn mm(x: f64, y: f64) -> Point {
    Point::from_mm(x, y)
}

const PLANE: (&str, &str) = (
    "eda/data",
    "UNITS=MM\nLYR top\nNET GND\nSNT PLN S 0 0\nFID C 0 0\n",
);

fn square(kind: char, x: f64, y: f64, size: f64) -> String {
    let (r, t) = (x + size, y + size);
    format!("OB {x} {y} {kind}\nOS {x} {t}\nOS {r} {t}\nOS {r} {y}\nOS {x} {y}\nOE\n")
}

/// The corner of each island of a surface with the corners of its holes.
fn islands(contours: &[String]) -> Vec<(Point, Vec<Point>)> {
    let text = format!("UNITS=MM\nS P 0\n{}SE\n", contours.concat());
    let d = read(FOUR, &[("layers/top/features", &text), PLANE]);
    let bad = found(&d, "odb.features.bad-record");
    assert!(bad.is_empty(), "{bad:?}");
    board(&d)
        .zones
        .iter()
        .map(|z| {
            let holes = z.holes.iter().map(|h| h.bbox().min).collect();
            (z.outline.bbox().min, holes)
        })
        .collect()
}

/// GO8-2: islands only have to come before their own holes.
#[test]
fn holes_belong_to_the_island_that_contains_them() {
    let (a, b) = (square('I', 0.0, 0.0, 6.0), square('I', 7.0, 0.0, 3.0));
    let (hole_a, hole_b) = (square('H', 1.0, 1.0, 3.0), square('H', 8.0, 1.0, 1.0));
    let inner = square('I', 2.0, 2.0, 1.0);
    let want = vec![
        (mm(0.0, 0.0), vec![mm(1.0, 1.0)]),
        (mm(7.0, 0.0), vec![mm(8.0, 1.0)]),
    ];
    for order in [
        [&a, &hole_a, &b, &hole_b],
        [&a, &b, &hole_a, &hole_b],
        [&a, &b, &hole_b, &hole_a],
        [&b, &a, &hole_b, &hole_a],
    ] {
        let mut got = islands(&order.map(Clone::clone));
        got.sort_by_key(|i| i.0.x);
        assert_eq!(got, want);
    }
    // An island in a hole of A, its own hole, then another hole of A.
    let got = islands(&[
        a.clone(),
        hole_a,
        inner,
        square('H', 2.25, 2.25, 0.5),
        square('H', 4.5, 1.0, 1.0),
    ]);
    assert_eq!(got[0].1, [mm(1.0, 1.0), mm(4.5, 1.0)]);
    assert_eq!(got[1].1, [mm(2.25, 2.25)]);
    // A hole with corners on the outline of its island.
    let got = islands(&[a.clone(), b.clone(), square('H', 0.0, 1.0, 1.0)]);
    assert_eq!((got[0].1.len(), got[1].1.len()), (1, 0));
    // One that no island contains stays with the last.
    let got = islands(&[a, b, square('H', 20.0, 1.0, 1.0)]);
    assert_eq!((got[0].1.len(), got[1].1.len()), (0, 1));
}

/// GO8-2, GO8-13: a hole before any island is no copper, and unreadable records are told.
#[test]
fn bad_contour_records_are_reported() {
    let d = top(&format!(
        "UNITS=MM\nS P 0\n{}{}SE\n",
        square('H', 1.0, 1.0, 1.0),
        square('I', 0.0, 0.0, 4.0)
    ));
    let shapes = on_top(&d);
    assert_eq!(shapes.len(), 1);
    assert_eq!(shapes[0].bbox().width(), 4_000_000);
    assert_eq!(found(&d, "odb.features.bad-record").len(), 1);

    let d = top(
        "UNITS=MM\nS P 0\nOB 0 0 I\nOS 0 4\nOS 4 x\nOS 4 0\nOB x 1 H\nOS 2 1\nOS 2 2\nOE\nSE\n",
    );
    let bad = found(&d, "odb.features.bad-record");
    assert_eq!(bad.len(), 1, "{bad:?}");
    assert!(bad[0].1.contains("2 times"), "{bad:?}");
    // The segments of the unreadable hole do not join the island.
    let [Shape::Polygon(p)] = on_top(&d)[..] else {
        panic!("{:?}", on_top(&d))
    };
    assert_eq!((p.outline.segments.len(), p.holes.len()), (2, 0));

    let package = "UNITS=MM\nPKG A 1 0 0 1 1\nCT\nOB 0 0 I\nOS 1 0\nOS x 1\nOS 0 1\nOE\nCE\n";
    let d = read(FOUR, &[("eda/data", package)]);
    assert_eq!(found(&d, "odb.features.bad-record").len(), 1);
}

/// GO8-13
#[test]
fn an_orientation_that_cannot_be_read_is_reported() {
    let d = top(
        "UNITS=MM\n$0 rect2000x500\nP 5 5 0 P 0 8\nP 5 5 0 P 0 8 x\nP 5 5 0 P 0 12\nP 1 1 0 P 0\n",
    );
    assert_eq!(on_top(&d).len(), 4);
    let bad = found(&d, "odb.features.bad-record");
    assert_eq!(bad.len(), 1, "{bad:?}");
    assert!(bad[0].1.contains("3 times"), "{bad:?}");
}

fn assert_disc(d: &Design, at: Point, radius: i64) {
    let shapes = on_top(d);
    assert_eq!(
        shapes[0],
        &Shape::Circle { center: at, radius },
        "{shapes:?}"
    );
}

/// GO8-3
#[test]
fn a_user_symbol_without_units_uses_the_jobs() {
    let info = ("/misc/info", "UNITS=MM\n");
    let layer = ("layers/top/features", "$0 pad\nP 1 1 0 P 0 0\n");
    for (symbol, radius) in [
        ("$0 r1000\nP 0 0 0 P 0 0\n", 500_000),
        ("UNITS=INCH\n$0 r10\nP 0 0 0 P 0 0\n", 127_000),
    ] {
        let d = read(FOUR, &[info, layer, ("/symbols/pad/features", symbol)]);
        assert_disc(&d, mm(1.0, 1.0), radius);
    }
    // Without a unit anywhere: inches.
    let d = read(
        FOUR,
        &[layer, ("/symbols/pad/features", "$0 r10\nP 0 0 0 P 0 0\n")],
    );
    assert_disc(&d, Point::new(25_400_000, 25_400_000), 127_000);
}

/// GO8-4
#[test]
fn units_are_read_in_any_case_and_after_a_long_comment() {
    let comment = "# licence text\n".repeat(60);
    for units in ["Units=mm\n", "U\tMM\n", "UNITS  =MM\n"] {
        for before in ["", &comment] {
            let d = top(&format!("{before}{units}$0 r1000\nP 1 1 0 P 0 0\n"));
            assert_disc(&d, mm(1.0, 1.0), 500_000);
            let odd = found(&d, "odb.features.unknown-record");
            assert!(odd.is_empty(), "{odd:?}");
        }
    }
    // The component and eda files too.
    let d = read(
        FOUR,
        &[
            (
                J1.0,
                &format!("{comment}{}", J1.1.replace("UNITS", "Units")),
            ),
            ("layers/top/features", "UNITS=MM\n$0 r1000\nP 5 5 0 P 0 0\n"),
            J1_ON_TOP,
        ],
    );
    assert_eq!(board(&d).components[0].position, mm(5.0, 5.0));
}

/// GO8-5
#[test]
fn negative_text_adds_no_copper() {
    let d = top("UNITS=MM\nT 5 5 standard N 0 1 1 1 'NEG' 1\nT 5 5 standard P 0 1 1 1 'POS' 1\n");
    let texts = &board(&d).texts;
    assert_eq!(texts.len(), 1);
    assert_eq!(
        (texts[0].text.text.as_str(), texts[0].knockout),
        ("POS", false)
    );
    assert_eq!(found(&d, "odb.features.negative-text").len(), 1);
}

/// GO8-6
#[test]
fn a_slot_of_a_via_subnet_stays_a_slot() {
    let d = read(
        FOUR,
        &[
            (
                "layers/drill/features",
                "UNITS=MM\n$0 r300\nL 2 2 4 2 0 P 1\nP 8 8 0 P 1 0\n",
            ),
            (
                "layers/top/features",
                "UNITS=MM\n$0 oval3000x800\n$1 r600\nP 3 2 0 P 0 0\nP 8 8 1 P 0 0\n",
            ),
            (
                "eda/data",
                "UNITS=MM\nLYR top drill\nNET GND\nSNT VIA\nFID C 0 0\nFID H 1 0\n\
                 SNT VIA\nFID C 0 1\nFID H 1 1\n",
            ),
        ],
    );
    let b = board(&d);
    assert_eq!(b.vias.len(), 1);
    assert_eq!(b.vias[0].position, mm(8.0, 8.0));
    assert_eq!(b.holes.len(), 1);
    assert_eq!(b.holes[0].position, mm(3.0, 2.0));
    assert_eq!(b.holes[0].drill.slot_length, Some(2_300_000));
    let land = b
        .graphics
        .iter()
        .find(|g| g.layer == Layer::TOP_COPPER)
        .unwrap();
    assert_eq!(land.net, b.net_by_name("GND"));
    assert_eq!(found(&d, "odb.vias.slot").len(), 1);
}

/// GO8-7
#[test]
fn a_tool_without_a_type_does_not_decide_the_plating() {
    let features = "UNITS=MM\n$0 hole3000xnx0x0\n$1 r3000\n$2 r3000\n@0 .drill\nP 2 2 0 P 1 0\n\
        P 6 6 1 P 1 0;0=1\nP 8 8 2 P 1 0\n";
    for (kind, plated) in [
        ("", [false, false, true]),
        ("TYPE=\n", [false, false, true]),
        ("TYPE=OTHER\n", [false, false, true]),
        ("TYPE=NON_PLATED\n", [false; 3]),
        ("TYPE=PLATED\n", [true; 3]),
        ("TYPE=via\n", [true; 3]),
    ] {
        let tools = format!("UNITS=MM\nTOOLS {{\nNUM=1\n{kind}FINISH_SIZE=3000\n}}\n");
        let d = read(
            FOUR,
            &[
                ("layers/drill/tools", &tools),
                ("layers/drill/features", features),
            ],
        );
        let got: Vec<bool> = board(&d).holes.iter().map(|h| h.drill.plated).collect();
        assert_eq!(got, plated, "{kind:?}");
    }
}

/// GO8-8
#[test]
fn a_drill_span_to_a_row_without_copper_is_understood_or_reported() {
    let span = |from, to| LayerSpan { from, to };
    let (one, two) = (Layer::Copper(1), Layer::Copper(2));
    for (ends, want, warned) in [
        (
            "START_NAME=TOP\nEND_NAME=L2",
            span(Layer::TOP_COPPER, one),
            false,
        ),
        (
            "START_NAME=TOP\nEND_NAME=D1",
            span(Layer::TOP_COPPER, Layer::TOP_COPPER),
            false,
        ),
        ("START_NAME=D1\nEND_NAME=D3", span(one, two), false),
        (
            "START_NAME=D3\nEND_NAME=SMT",
            span(Layer::TOP_COPPER, two),
            false,
        ),
        ("START_NAME=SMT\nEND_NAME=BOT", LayerSpan::THROUGH, false),
        ("START_NAME=\nEND_NAME=", LayerSpan::THROUGH, false),
        ("START_NAME=TOP\nEND_NAME=NOPE", LayerSpan::THROUGH, true),
        ("START_NAME=TOP\nEND_NAME=", LayerSpan::THROUGH, true),
        ("START_NAME=D1\nEND_NAME=D1", LayerSpan::THROUGH, true),
    ] {
        let mut rows = vec![("SMT", "SOLDER_MASK", "")];
        rows.extend(FOUR);
        rows.last_mut().unwrap().2 = ends;
        let d = read(
            &rows,
            &[
                (
                    "layers/drill/features",
                    "UNITS=MM\n$0 r300\nP 2 2 0 P 1 0\nP 3 2 0 P 1 0\n",
                ),
                (
                    "eda/data",
                    "LYR drill\nNET A\nSNT VIA\nFID H 0 0\nSNT VIA\nFID H 0 1\n",
                ),
            ],
        );
        assert_eq!(board(&d).vias[0].span, want, "{ends:?}");
        let n = found(&d, "odb.drill.span").len();
        assert_eq!(n, usize::from(warned), "{ends:?}");
    }
}

/// The pads of J1 with a 2 mm round land and `more` features of the top layer.
fn cut_pad(more: &str) -> Design {
    let text = format!("UNITS=MM\n$0 r2000\n$1 r300\n$2 r3000\nP 5 5 0 P 0 0\n{more}");
    read(FOUR, &[J1, ("layers/top/features", &text), J1_ON_TOP])
}

/// GO8-9: pads are drawn after every graphic, so a later negative feature is cut out of them.
#[test]
fn a_negative_feature_after_a_pin_pad_cuts_it() {
    let d = cut_pad("L 3 5 7 5 1 N 0\n");
    let pads = &board(&d).pads;
    assert_eq!(pads.len(), 1);
    let PadShape::Custom { polygons } = &pads[0].shape else {
        panic!("{:?}", pads[0].shape)
    };
    assert_eq!(polygons.len(), 2);
    for p in polygons {
        let b = p.outline.bbox();
        assert!(b.min.y.abs().min(b.max.y.abs()) >= 149_000, "{b:?}");
    }
    let whole = found(&d, "odb.layers.negative-land");
    assert!(whole.is_empty(), "{whole:?}");

    // One that misses the pad, or comes before it, leaves its shape alone.
    for text in ["P 9 9 1 N 0 0\n", "P 6.1 6.1 1 N 0 0\n"] {
        let d = cut_pad(text);
        assert_eq!(board(&d).pads[0].shape, PadShape::Circle, "{text}");
    }
    let before = "UNITS=MM\n$0 r2000\n$1 r300\nL 3 5 7 5 1 N 0\nP 5 5 0 P 0 0\n";
    let eda = J1_ON_TOP.1.replace("FID C 0 0", "FID C 0 1");
    let d = read(
        FOUR,
        &[J1, ("layers/top/features", before), (J1_ON_TOP.0, &eda)],
    );
    assert_eq!(board(&d).pads[0].shape, PadShape::Circle);

    // One that covers the pad leaves no land; the file order erases it.
    let d = cut_pad("P 5 5 2 N 0 0\n");
    let b = board(&d);
    assert!(b.pads.is_empty(), "{:?}", b.pads);
    let clear: Vec<bool> = b
        .graphics
        .iter()
        .filter(|g| g.layer == Layer::TOP_COPPER)
        .map(|g| g.clear)
        .collect();
    assert_eq!(clear, [false, true]);
}

/// GO8-9: a cut land keeps its place in the frame of a turned pad.
#[test]
fn a_cut_in_a_turned_pad_stays_where_it_is() {
    let text = "UNITS=MM\n$0 rect2000x1000\n$1 s500\nP 5 5 0 P 0 1\nP 5 6 1 N 0 0\n";
    let d = read(FOUR, &[J1, ("layers/top/features", text), J1_ON_TOP]);
    let pad = &board(&d).pads[0];
    let copper = pad.copper_on(Layer::TOP_COPPER).unwrap();
    let placed = pad.placed_polygons(&copper, 0);
    assert_eq!(placed.len(), 1);
    let near = |p: Point| {
        let points = placed[0].outline.flatten(1.0);
        points.iter().any(|q| q.distance(p) < 100.0)
    };
    for p in [mm(4.5, 4.0), mm(4.75, 5.75), mm(5.25, 5.75), mm(5.5, 6.0)] {
        assert!(near(p), "{p:?} {placed:?}");
    }
}

/// GO8-9: a via has only round lands, so a cut one is reported and a removed one is gone.
#[test]
fn a_cut_via_land_is_reported() {
    let via = |more: &str| {
        let text = format!("UNITS=MM\n$0 r600\n$1 r100\n$2 r700\nP 5 5 0 P 0 0\n{more}");
        read(
            FOUR,
            &[
                ("layers/top/features", &text),
                ("layers/bot/features", "UNITS=MM\n$0 r600\nP 5 5 0 P 0 0\n"),
                (
                    "layers/drill/features",
                    "UNITS=MM\n$0 r300\nP 5 5 0 P 0 0\n",
                ),
                (
                    "eda/data",
                    "LYR top drill bot\nNET A\nSNT VIA\nFID C 0 0\nFID H 1 0\nFID C 2 0\n",
                ),
            ],
        )
    };
    let d = via("L 4 5 6 5 1 N 0\n");
    assert_eq!(board(&d).vias[0].land_on(Layer::TOP_COPPER), Some(600_000));
    assert_eq!(found(&d, "odb.layers.negative-land").len(), 1);
    let d = via("P 5 5 2 N 0 0\n");
    assert_eq!(board(&d).vias[0].land_on(Layer::TOP_COPPER), None);
    assert_eq!(
        board(&d).vias[0].land_on(Layer::BOTTOM_COPPER),
        Some(600_000)
    );
    let whole = found(&d, "odb.layers.negative-land");
    assert!(whole.is_empty(), "{whole:?}");
}

/// GO8-10: many lands and holes of one pin or one via, and many attribute names. All of it
/// took minutes unoptimised when it grew with the square.
#[test]
fn crowded_subnets_and_tables_stay_linear() {
    const N: usize = 20_000;
    let mut pads = "UNITS=MM\n$0 r100\n".to_owned();
    let mut fids = [String::new(), String::new()];
    let mut names = String::new();
    for i in 0..N {
        writeln!(pads, "P {} {} 0 P 0 0", i % 200, i / 200).unwrap();
        writeln!(fids[0], "FID C 0 {i}").unwrap();
        writeln!(fids[1], "FID H 1 {i}").unwrap();
        writeln!(names, "@{i} .a{i}").unwrap();
    }
    let lands = pads.replace("r100", "r200");
    let start = Instant::now();
    let files = |eda: &str| {
        read(
            FOUR,
            &[
                J1,
                ("layers/top/features", &lands),
                ("layers/drill/features", &pads),
                ("eda/data", eda),
            ],
        )
    };
    let [lands, holes] = &fids;
    let d = files(&format!(
        "LYR top drill\nNET A\nSNT TOP T 0 0\n{lands}{holes}"
    ));
    let b = board(&d);
    assert_eq!(b.pads.len(), N);
    assert!(b.pads.iter().all(|p| p.kind == PadKind::ThroughHole));
    let d = files(&format!("LYR top drill\nNET A\nSNT VIA\n{lands}{holes}"));
    let vias = &board(&d).vias;
    assert_eq!(vias.len(), N);
    assert!(vias.iter().all(|v| v.land_on(Layer::TOP_COPPER).is_some()));
    let d = read(FOUR, &[("layers/drill/features", &(names + &pads))]);
    assert_eq!(board(&d).holes.len(), N);
    let took = start.elapsed();
    assert!(took < Duration::from_mins(1), "{took:?}");
}

/// GO8-10: finding the step looks at each file a few times, not once per step.
#[test]
fn many_steps_are_searched_in_linear_time() {
    const N: usize = 20_000;
    let mut matrix = String::new();
    let mut paths = vec!["matrix/matrix".to_owned()];
    for i in 0..N {
        write!(matrix, "STEP {{\nCOL={i}\nNAME=s{i}\n}}\n").unwrap();
        paths.push(format!("steps/s{i}/x"));
    }
    paths.push(format!("steps/s{}/layers/comp_+_top/components", N - 1));
    let files: Vec<OdbFile<'_>> = paths
        .iter()
        .map(|path| OdbFile {
            path,
            data: if path.starts_with('m') {
                matrix.as_bytes()
            } else {
                b""
            },
        })
        .collect();
    let start = Instant::now();
    let d = odb::read_files("j", &files, &Options::default()).unwrap();
    let took = start.elapsed();
    assert!(took < Duration::from_secs(30), "{took:?}");
    let step = found(&d, "odb.job.step");
    assert!(step[0].1.ends_with("read `s19999`"));
}

/// GO8-14
#[test]
fn missing_layer_files_are_reported() {
    let d = top("UNITS=MM\n$0 r1000\nP 5 5 0 P 0 0\n");
    let missing = found(&d, "odb.layers.missing");
    assert_eq!(missing.len(), 2, "{missing:?}");
    assert_eq!(missing[0].0, Severity::Warning);
    assert!(missing[0].1.ends_with(": L2, L3, BOT"), "{missing:?}");
    assert_eq!(missing[1].0, Severity::Info);
    assert!(missing[1].1.ends_with(": DRILL"), "{missing:?}");
    let paths = LAYERS.map(|l| format!("layers/{l}/features"));
    let all: Vec<(&str, &str)> = paths.iter().map(|p| (p.as_str(), "UNITS=MM\n")).collect();
    let missing = read(FOUR, &all);
    let missing = found(&missing, "odb.layers.missing");
    assert!(missing.is_empty(), "{missing:?}");
}

/// GO8-14
#[test]
fn dangling_eda_references_are_counted() {
    let features = "UNITS=MM\n$0 r1000\nP 5 5 0 P 0 0\nL 1 1 2 2 0 P 0\n";
    let count = |eda: &str| {
        let d = read(
            FOUR,
            &[J1, ("layers/top/features", features), ("eda/data", eda)],
        );
        let found = found(&d, "odb.eda.reference");
        found
            .first()
            .map(|f| f.1.split(' ').next().unwrap().to_owned())
    };
    // No component 7, no feature 99, line 1 claimed by two nets.
    let eda = "LYR top\nNET G\nSNT TOP T 7 0\nFID C 0 0\nFID C 0 99\nNET S\nSNT TRC\nFID C 0 1\n\
        NET G\nSNT TRC\nFID C 0 1\n";
    assert_eq!(count(eda).as_deref(), Some("3"));
    // No layer at all.
    assert_eq!(count("NET S\nSNT TRC\nFID C 0 1\n").as_deref(), Some("1"));
    assert_eq!(count(J1_ON_TOP.1), None);
    // The same net may name a feature twice.
    let twice = "LYR top\nNET S\nSNT TRC\nFID C 0 1\nSNT PLN\nFID C 0 1\n";
    assert_eq!(count(twice), None);
}

/// GO8-15
#[test]
fn lands_a_nanometre_apart_are_one_pin() {
    let pads = |bottom: &str| {
        let d = read(
            FOUR,
            &[
                J1,
                (
                    "layers/top/features",
                    "UNITS=MM\n$0 r1000\nP 5.000499 5 0 P 0 0\n",
                ),
                (
                    "layers/bot/features",
                    &format!("UNITS=MM\n$0 r1000\nP {bottom} 5 0 P 0 0\n"),
                ),
                (
                    "layers/drill/features",
                    "UNITS=MM\n$0 r500\nP 5.0005 5 0 P 1 0\n",
                ),
                (
                    "eda/data",
                    "LYR top bot drill\nNET A\nSNT TOP T 0 0\nFID C 0 0\nFID C 1 0\nFID H 2 0\n",
                ),
            ],
        );
        d.board.unwrap().pads
    };
    for bottom in ["5.000500", "5.001499", "4.999499"] {
        let pads = pads(bottom);
        assert_eq!(pads.len(), 1, "{bottom}: {pads:?}");
        assert_eq!(pads[0].kind, PadKind::ThroughHole);
        assert_eq!(pads[0].copper, Some(LayerSpan::THROUGH));
    }
    assert_eq!(pads("5.0016").len(), 2);
}

/// GO8-16, GO8-19 (e)
#[test]
fn text_keeps_its_apostrophes_and_a_bounded_width() {
    let d = top(
        "UNITS=MM\nT 1 1 standard P 0 1 1 1 'DON'T TOUCH' 1\nT 1 1 standard P 0 1 1 1e300 'x' 1\n\
         T 1 1 standard P 0 1 1 -1 'y' 1\n",
    );
    let texts = &board(&d).texts;
    assert_eq!(texts.len(), 2);
    assert_eq!(texts[0].text.text, "DON'T TOUCH");
    assert_eq!(texts[0].text.style.thickness, 304_800);
    assert_eq!(texts[1].text.style.thickness, 100_000_000_000);
    assert_eq!(found(&d, "odb.features.bad-record").len(), 1);
    let parts = J1.1.replace("TOP 0", "PRP Note 'fit '5V' it's'\nTOP 0");
    let d = read(FOUR, &[(J1.0, &parts)]);
    assert_eq!(board(&d).components[0].properties["Note"], "fit '5V");
}

/// GO8-17
#[test]
fn a_top_component_row_below_the_copper_is_still_the_top() {
    let rows: Rows<'_> = &[
        ("COMP_+_BOT", "COMPONENT", ""),
        ("TOP", "SIGNAL", ""),
        ("BOT", "SIGNAL", ""),
        ("COMP_+_TOP", "COMPONENT", ""),
    ];
    let d = read(
        rows,
        &[
            ("layers/comp_+_top/components", "CMP 0 5 5 0 N U1 X ;\n"),
            ("layers/comp_+_bot/components", "CMP 0 5 5 0 N U2 X ;\n"),
        ],
    );
    let sides: Vec<_> = board(&d)
        .components
        .iter()
        .map(|c| (c.designator.as_str(), c.side))
        .collect();
    assert_eq!(sides, [("U2", Side::Bottom), ("U1", Side::Top)]);
}

/// GO8-18 (a): a user symbol comes before the standard one of its name, for a pin too. A copy
/// of the standard shape keeps the simple pad.
#[test]
fn a_user_symbol_named_like_a_standard_one_wins_everywhere() {
    let layer = "UNITS=MM\n$0 rect2000x1000\nP 5 5 0 P 0 0\nP 8 8 0 P 0 0\n";
    let pad = |symbol: &str| {
        let d = read(
            FOUR,
            &[
                J1,
                ("/symbols/rect2000x1000/features", symbol),
                ("layers/top/features", layer),
                J1_ON_TOP,
            ],
        );
        let pad = &board(&d).pads[0];
        (pad.shape.clone(), pad.size, on_top(&d)[0].bbox())
    };
    let (shape, size, free) = pad("UNITS=MM\n$0 r500\nP 0 0 0 P 0 0\n");
    assert!(matches!(shape, PadShape::Custom { .. }), "{shape:?}");
    assert_eq!((size.width, size.height), (500_000, 500_000));
    assert_eq!(free.width(), 500_000);
    let copy =
        "UNITS=MM\nS P 0\nOB -1 -0.5 I\nOS -1 0.5\nOS 1 0.5\nOS 1 -0.5\nOS -1 -0.5\nOE\nSE\n";
    let (shape, size, _) = pad(copy);
    assert_eq!(shape, PadShape::Rect);
    assert_eq!((size.width, size.height), (2_000_000, 1_000_000));
}

/// GO8-19 (a), (b), (c)
#[test]
fn symbols_are_counted_by_feature() {
    let d =
        top("UNITS=MM\n$0 nosuch\nP 1 1 0 P 0 0\nP 2 1 0 P 0 0\nP 3 1 0 P 0 0\nL 1 1 2 2 7 P 0\n");
    let unknown = found(&d, "odb.symbols.unknown");
    assert!(unknown[0].1.starts_with("3 features use 1 "), "{unknown:?}");
    assert_eq!(found(&d, "odb.features.symbol-index").len(), 1);
    let other = found(&d, "odb.features.line-symbol");
    assert!(other.is_empty(), "{other:?}");
    // A pin's pad counts once, and a negative one too.
    let text = "UNITS=MM\n$0 nosuch\nP 5 5 0 P 0 0\nP 5 5 0 N 0 0\n";
    let d = read(FOUR, &[J1, ("layers/top/features", text), J1_ON_TOP]);
    let unknown = found(&d, "odb.symbols.unknown");
    assert!(unknown[0].1.starts_with("2 features use 1 "), "{unknown:?}");
    let text = "UNITS=MM\n$0 r1000\nP 5 5 -1 0 200 P 0 0\n";
    let d = read(FOUR, &[J1, ("layers/top/features", text), J1_ON_TOP]);
    assert_eq!(board(&d).pads.len(), 1);
    assert_eq!(found(&d, "odb.features.resized").len(), 1);
}

/// GO8-19 (d)
#[test]
fn an_empty_step_name_is_an_error() {
    for step in ["", "/", "pcb/layers", "nope"] {
        let r = read_step(FOUR, &[], Some(step));
        assert!(matches!(r, Err(Error::MissingStep { .. })), "{step:?}");
    }
    assert!(read_step(FOUR, &[], Some("pcb")).is_ok());
}
