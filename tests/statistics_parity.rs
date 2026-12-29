//! Every number of the statistics of one board from its native model, a Gerber set and an ODB++ job.
#![cfg(feature = "serde")]

mod sources;

use ecad_model::board::StackRegion;
use ecad_model::geometry::{Contour, Polygon};
use ecad_model::{Design, Layer};
use gerber_tools::statistics::holes::{self, HoleStatistics};
use gerber_tools::statistics::layers::LayerCoverage;
use gerber_tools::statistics::{self, DetailOptions, Prepared, Provenance, StatisticsOptions};
use serde_json::Value;
use sources::*;

/// What depends on the form: which object has a value, how a note words it, and what a file calls a layer.
const SKIPPED: [&str; 13] = [
    "owner", "owners", "others", "hole", "position", "notes", "center", "name", "number", "land",
    "places", "from", "to",
];

/// All 15 parts of the details, and the summary.
fn measured(prepared: &Prepared<'_>) -> Value {
    let measured = prepared.measurements();
    let details = measured.details(&DetailOptions::default());
    let mut all = serde_json::to_value(details).unwrap();
    let parts = all.as_object_mut().unwrap();
    assert_eq!(parts.len(), 15);
    let summary = serde_json::to_value(measured.summary()).unwrap();
    parts.insert("summary".to_owned(), summary);
    all
}

fn of(design: &Design, origin: At) -> Value {
    let prepared = statistics::prepare(design, &StatisticsOptions::default()).unwrap();
    let mut found = measured(&prepared);
    from_corner(&mut found, origin);
    ordered(&mut found);
    found
}

/// Takes the lower left corner of the board from every place.
fn from_corner(value: &mut Value, origin: At) {
    match value {
        Value::Object(fields) => {
            if let (2, Some(x), Some(y)) = (fields.len(), fields.get("x"), fields.get("y")) {
                let x = x.as_i64().unwrap() - mm(origin.0);
                let y = y.as_i64().unwrap() - mm(origin.1);
                *value = serde_json::json!({ "x": x, "y": y });
                return;
            }
            if let Some(Value::Array(center)) = fields.get_mut("center_mm") {
                for (v, by) in center.iter_mut().zip([origin.0, origin.1]) {
                    *v = (v.as_f64().unwrap() - by).into();
                }
            }
            fields.values_mut().for_each(|v| from_corner(v, origin));
        }
        Value::Array(items) => items.iter_mut().for_each(|v| from_corner(v, origin)),
        _ => {}
    }
}

/// Puts what is listed by place in the order of the places, since each form has its own.
fn ordered(value: &mut Value) {
    match value {
        Value::Object(fields) => fields.values_mut().for_each(ordered),
        Value::Array(items) => {
            items.iter_mut().for_each(ordered);
            items.sort_by_cached_key(|item| {
                let place = item.get("position").or(item.get("center"));
                let words = |v: Option<&Value>| v.map(Value::to_string);
                place.map(|p| {
                    let layer = item.get("layer").or(item.get("side"));
                    (words(layer), p["x"].as_i64(), p["y"].as_i64())
                })
            });
        }
        _ => {}
    }
}

/// The fields in which two forms differ, by more than a thousandth.
fn differences(path: &str, a: &Value, b: &Value, out: &mut Vec<String>) {
    match (a, b) {
        (Value::Object(a), Value::Object(b)) => {
            // A span has the same words for its layers.
            let is_place =
                |name: &str, v: &Value| matches!(name, "from" | "to") && v.get("kind").is_some();
            let is_kept = |(name, v): &(&String, &Value)| {
                let is_list = *name == "holes" && v[0].is_string();
                (!SKIPPED.contains(&&***name) || is_place(name, v)) && !is_list
            };
            for (name, a) in a.iter().filter(is_kept) {
                let dot = if path.is_empty() { "" } else { "." };
                differences(&format!("{path}{dot}{name}"), a, &b[name], out);
            }
        }
        (Value::Array(a), Value::Array(b)) if a.len() == b.len() => {
            for (i, (a, b)) in a.iter().zip(b).enumerate() {
                differences(&format!("{path}[{i}]"), a, b, out);
            }
        }
        _ => {
            let is_same = match (a.as_f64(), b.as_f64()) {
                (Some(a), Some(b)) => (a - b).abs() <= 1e-3 * a.abs().max(0.2),
                _ => a == b,
            };
            if !is_same {
                out.push(format!("{path}: {a} / {b}"));
            }
        }
    }
}

fn four_layers() -> Plain {
    let through = |at| via_land("A", at, 0.8);
    Plain {
        size: (20.0, 10.0),
        copper: vec![
            vec![
                pin("U1", "1", "A", Form::Rect((3.0, 5.0), 2.0, 1.0)),
                pin("U1", "2", "B", Form::Rect((7.0, 5.0), 2.0, 1.0)),
                pin("J1", "1", "A", Form::Disc((15.0, 3.0), 1.6)),
                through((10.0, 8.0)),
                copper("A", Form::Line(0.3, (3.0, 5.0), (3.0, 8.0))),
                copper("A", Form::Line(0.3, (3.0, 8.0), (10.0, 8.0))),
            ],
            vec![
                pin("J1", "1", "A", Form::Disc((15.0, 3.0), 1.6)),
                through((10.0, 8.0)),
            ],
            vec![
                pin("J1", "1", "A", Form::Disc((15.0, 3.0), 1.6)),
                through((10.0, 8.0)),
            ],
            vec![
                pin("J1", "1", "A", Form::Disc((15.0, 3.0), 1.6)),
                through((10.0, 8.0)),
                copper("A", Form::Line(0.25, (10.0, 8.0), (15.0, 3.0))),
            ],
        ],
        mask: [
            Some(vec![
                drawn(Form::Rect((3.0, 5.0), 2.1, 1.1)),
                drawn(Form::Rect((7.0, 5.0), 2.1, 1.1)),
                drawn(Form::Disc((15.0, 3.0), 1.7)),
            ]),
            Some(vec![drawn(Form::Disc((15.0, 3.0), 1.7))]),
        ],
        legend: [
            Some(vec![drawn(Form::Line(0.15, (2.0, 2.0), (8.0, 2.0)))]),
            None,
        ],
        paste: [
            Some(vec![
                drawn(Form::Rect((3.0, 5.0), 1.9, 0.9)),
                drawn(Form::Rect((7.0, 5.0), 1.9, 0.9)),
            ]),
            None,
        ],
        bores: vec![
            bore(Kind::Pin("J1", "1", "A"), (15.0, 3.0), 0.9, (1, 4)),
            bore(Kind::Via("A"), (10.0, 8.0), 0.4, (1, 4)),
            bore(Kind::Mechanical, (18.0, 8.0), 1.0, (1, 4)),
        ],
        stack: vec![
            Slab::Copper(0.035),
            Slab::Dielectric(0.2),
            Slab::Copper(0.035),
            Slab::Dielectric(1.0),
            Slab::Copper(0.035),
            Slab::Dielectric(0.2),
            Slab::Copper(0.035),
        ],
        thickness: Some(1.54),
        ..Plain::default()
    }
}

/// A plane that is drawn as its gaps, clears between dark objects, all kinds of spans, a slot, and vias that are closed.
fn dense() -> Plain {
    let mut plain = four_layers();
    plain.planes = vec![(2, "B")];
    plain.copper[1] = vec![
        drawn(Form::Disc((15.0, 3.0), 2.2)),
        drawn(Form::Disc((10.0, 8.0), 1.4)),
        drawn(Form::Disc((17.0, 6.0), 0.6)),
        drawn(Form::Rect((3.0, 3.0), 1.0, 2.0)),
    ];
    // A pour with a gap, and a pad in the gap.
    plain.copper[3].extend([
        copper("B", Form::Area((1.0, 1.0), (8.0, 6.0))),
        clear(Form::Disc((4.0, 3.0), 2.0)),
        clear(Form::Line(0.4, (6.0, 1.0), (6.0, 7.0))),
        drawn(Form::Area((3.6, 2.6), (4.4, 3.4))),
    ]);
    plain.copper[0].push(via_land("B", (12.0, 5.0), 0.5));
    plain.copper[2].push(via_land("A", (17.0, 6.0), 0.5));
    plain.copper[2].push(via_land("A", (13.0, 6.0), 0.5));
    plain.copper[3].push(via_land("A", (13.0, 6.0), 0.5));
    let closed = |kind, at, span| Bore {
        filled: true,
        capped: true,
        ..bore(kind, at, 0.2, span)
    };
    plain.bores.extend([
        closed(Kind::Via("B"), (12.0, 5.0), (1, 2)),
        bore(Kind::Via("A"), (17.0, 6.0), 0.2, (2, 3)),
        Bore {
            filled: true,
            ..bore(Kind::Via("A"), (13.0, 6.0), 0.2, (3, 4))
        },
        Bore {
            ends: [(16.0, 8.5), (18.0, 9.0)],
            ..bore(Kind::Mechanical, (0.0, 0.0), 0.8, (1, 4))
        },
    ]);
    plain.mask[1] = None;
    plain.legend[1] = Some(vec![
        drawn(Form::Area((5.0, 7.0), (9.0, 8.0))),
        clear(Form::Disc((7.0, 7.5), 0.6)),
    ]);
    plain
}

/// Where the forms have their lower left corners.
const HERE: At = (0.0, 0.0);
const GERBER_AT: At = (50.0, -30.0);
const JOB_AT: At = (-20.0, 15.0);

/// What a drill file cannot say of a via: that the mask of its layout covers it.
const NO_TENTS: [&str; 5] = [
    "protection.by_span[].protection.tented",
    "protection.by_span[].protection.unspecified",
    "protection.protection.tented",
    "protection.protection.unspecified",
    "protection.unspecified",
];
/// A job has no words for these lands.
const NO_WORDS: [&str; 2] = [
    "pads.sides[].bga: 0 / null",
    "pads.sides[].thermal: 0 / null",
];

/// The fields that differ are those that `expected` begins, and each of these has one.
#[track_caller]
fn differ_in(form: &str, own: &Value, found: &Value, expected: &[&str]) {
    let mut out = Vec::new();
    differences("", own, found, &mut out);
    let general = |text: &str| {
        let (path, values) = text.split_once(':').unwrap();
        let mut parts = path.split('[');
        let first = parts.next().unwrap_or_default().to_owned();
        let rest = parts.filter_map(|p| p.split_once(']'));
        rest.fold(first, |path, (_, rest)| path + "[]" + rest) + ":" + values
    };
    let out: Vec<String> = out.iter().map(|d| general(d)).collect();
    let is_expected = |d: &&String| expected.iter().any(|e| d.starts_with(e));
    let others: Vec<_> = out.iter().filter(|d| !is_expected(d)).collect();
    assert!(others.is_empty(), "{form}, native / {form}: {others:#?}");
    for start in expected {
        assert!(
            out.iter().any(|d| d.starts_with(start)),
            "{form}: {start} is equal"
        );
    }
}

/// GT-STAT-4.12: the holes of the files are those of the board.
#[track_caller]
fn holes_agree(form: &str, found: &HoleStatistics, all: &Value) {
    let count = |name: &str| usize::try_from(all["drilling"][name].as_u64().unwrap()).unwrap();
    assert_eq!(found.conflicts.span, 0, "{form}");
    let places = found.unique.total() + found.conflicts.places;
    let physical = count("round") + count("slots") + count("back_drills");
    assert_eq!(places, physical, "{form}: {found:?}");
    let shared = all["drilling"]["shared_holes"].as_array().unwrap();
    let is_contradicted = |h: &&Value| {
        let conflicts = h["conflicts"].as_object().unwrap();
        conflicts.values().any(|v| v == &Value::Bool(true))
    };
    let contradicted = shared.iter().filter(is_contradicted).count();
    assert_eq!(found.conflicts.places, contradicted, "{form}");
}

/// The layers have in the source report what they have in the shared statistics.
#[track_caller]
fn layers_agree(form: &str, found: &LayerCoverage, all: &Value) {
    let resolved = found.resolved.as_ref().unwrap();
    assert_eq!(resolved.profile, Provenance::Stated, "{form}");
    let area = |layer: Layer| match layer {
        Layer::SolderMask(side) => &all["summary"]["solder_mask"][side as usize]["uncovered_mm2"],
        Layer::Silkscreen(side) => &all["summary"]["silkscreen"][side as usize]["covered_mm2"],
        Layer::SolderPaste(side) => &all["paste"]["sides"][side as usize]["covered_mm2"],
        _ => {
            let rows = all["summary"]["copper"].as_array().unwrap();
            let own = serde_json::to_value(layer).unwrap();
            let row = rows.iter().find(|row| row["layer"] == own).unwrap();
            &row["surface"]["covered_mm2"]
        }
    };
    for row in &resolved.layers {
        let expected = area(row.layer).as_f64().unwrap();
        let got = row.area_mm2.unwrap();
        assert!(
            (got - expected).abs() < 1e-4,
            "{form}: {row:?} is not {expected}"
        );
        assert!(!row.is_partial, "{form}: {row:?}");
    }
}

/// Measures the three forms, and compares all of them with the native one and with the reports on their files.
#[track_caller]
fn compare(plain: &Plain, of_gerber: &[&str], of_job: &[&str]) -> [Value; 3] {
    let own = of(&native(plain), HERE);
    let set = gerber(plain, GERBER_AT);
    let job = job(plain, JOB_AT);
    let options = StatisticsOptions::default();
    let prepared = set.prepare(&options).unwrap();
    let from_set = of(&set.design, GERBER_AT);
    differ_in("Gerber", &own, &from_set, of_gerber);
    let set_layers = set
        .layer_coverage_with(&prepared, &prepared.measurements())
        .unwrap();
    layers_agree("Gerber", &set_layers, &from_set);
    holes_agree("Gerber", &set.hole_statistics(), &from_set);
    let prepared = job.prepare(&options).unwrap();
    let from_job = of(&job.design, JOB_AT);
    differ_in("ODB++", &own, &from_job, of_job);
    let job_layers = job
        .layer_coverage_with(&prepared, &prepared.measurements())
        .unwrap();
    layers_agree("ODB++", &job_layers, &from_job);
    let job_holes = holes::of(&job.design).unwrap();
    holes_agree("ODB++", &job_holes, &from_job);

    let layers = |c: &LayerCoverage| {
        let resolved = c.resolved.as_ref().unwrap();
        let counts = [
            resolved.copper,
            resolved.mask,
            resolved.legend,
            resolved.paste,
        ];
        let copper = &c.copper;
        let places = (
            copper.declared,
            copper.supplied,
            copper.drawing_files,
            copper.nonempty,
            copper.missing.clone(),
        );
        (counts, places, [c.mask, c.legend, c.paste], c.size.measured)
    };
    assert_eq!(layers(&set_layers), layers(&job_layers));
    let drilled = |h: &HoleStatistics| {
        let counts = [h.all, h.unique, h.duplicates, h.conflicting];
        (counts, h.conflicts, h.plating, h.span)
    };
    assert_eq!(drilled(&set.hole_statistics()), drilled(&job_holes));
    [own, from_set, from_job]
}

/// GT-STAT-1.8, 1.10: a plain board of four layers has equal numbers in all 15 parts of the details, wherever it lies.
#[test]
fn a_plain_board_is_equal_in_every_number() {
    compare(&four_layers(), &NO_TENTS, &NO_WORDS);
}

/// GT-STAT-1.10, 2.8: planes, clears, blind, buried, filled and capped vias, slots, and a mask that is missing. Nothing in
/// a Gerber set says which net a plane has.
#[test]
fn a_dense_board_is_equal_but_for_the_net_of_its_plane() {
    let no_net = [
        "conductors.layers[].net_clearance: ",
        "conductors.limit_completeness.net_clearance.unknown: 1 / 2",
        "networks.anonymous_copper_mm2",
        "networks.nets[].copper_mm2",
        "networks.nets[].layer_copper_mm3",
        "networks.nets[].layers",
    ];
    // Filled and capped vias are stated in all.
    let of_gerber = [&NO_TENTS[..], &no_net].concat();
    let [own, set, _] = compare(&dense(), &of_gerber, &NO_WORDS);
    let closed = &own["protection"]["protection"];
    let counts = ["filled", "capped", "filled_and_capped"].map(|n| closed[n].as_u64());
    assert_eq!(counts, [Some(2), Some(1), Some(1)]);
    let reach = &own["drilling"]["via_reach"];
    let counts = ["through", "blind", "buried"].map(|n| reach[n].as_u64());
    assert_eq!(counts, [Some(1), Some(2), Some(1)]);
    assert!(own["summary"]["solder_mask"][1].is_null());
    let conductors = &set["conductors"];
    assert!(conductors["layers"][1]["net_clearance"].is_null());
    assert_eq!(
        conductors["limit_completeness"]["net_clearance"]["unknown"],
        2
    );
}

/// GT-STAT-1.10, 4.12: each hole twice, a slot the second time from its other end or as an oval that is mirrored.
#[test]
fn repeated_records_are_one_hole() {
    let mut plain = four_layers();
    let slot = Bore {
        ends: [(16.0, 8.5), (18.0, 9.0)],
        ..bore(Kind::Mechanical, (0.0, 0.0), 0.8, (1, 4))
    };
    plain.bores.push(slot);
    let once = compare(&plain, &NO_TENTS, &NO_WORDS);
    for bore in &mut plain.bores {
        bore.records = 2;
    }
    let twice = compare(&plain, &NO_TENTS, &NO_WORDS);
    for (once, twice) in once.iter().zip(&twice) {
        let shared = twice["drilling"]["shared_holes"].as_array().unwrap();
        assert_eq!(shared.len(), 4);
        // Only that there are several records is new.
        differ_in("twice", once, twice, &["drilling.shared_holes"]);
    }
    let found = gerber(&plain, HERE).hole_statistics();
    assert_eq!((found.all.total(), found.duplicates.total()), (8, 4));
}

/// GT-STAT-1.10: a hole of which nothing is said has an unknown plating, span, use and finished size.
#[test]
fn a_silent_hole_is_unknown_in_every_form() {
    let mut plain = four_layers();
    plain.bores.push(Bore {
        plated: None,
        span: None,
        ..bore(Kind::Silent, (18.0, 5.0), 0.8, (1, 4))
    });
    for found in compare(&plain, &NO_TENTS, &NO_WORDS) {
        let drilling = &found["drilling"];
        let unknown = ["unknown_plating", "unknown_function"].map(|n| drilling[n].as_u64());
        assert_eq!(unknown, [Some(1), Some(1)]);
        assert_eq!(drilling["reach"]["unknown"], 1);
        let rows = drilling["rows"].as_array().unwrap();
        let row = rows.iter().find(|r| r["diameter"] == 800_000).unwrap();
        for field in [
            "plated",
            "span",
            "function",
            "finished_diameter_mm",
            "depth_mm",
        ] {
            assert!(row[field].is_null(), "{field}: {row}");
        }
    }
}

/// GT-STAT-1.10: only a job, and the model itself, can say that a diameter is the finished one.
#[test]
fn a_finished_diameter_is_kept_where_the_form_has_it() {
    let mut plain = four_layers();
    plain.is_finished = true;
    let own = of(&native(&plain), HERE);
    let from_job = of(&job(&plain, JOB_AT).design, JOB_AT);
    differ_in("ODB++", &own, &from_job, &NO_WORDS);
    let set = of(&gerber(&plain, HERE).design, HERE);
    let unknown = |found: &Value| found["drilling"]["unknown_finished"].as_u64();
    assert_eq!(
        [&own, &from_job, &set].map(unknown),
        [Some(0), Some(0), Some(2)]
    );
}

/// GT-STAT-1.5: the usual 1.6 mm is an estimate, and a declared one of the same number is stated. A stack-up does not
/// declare the thickness.
#[test]
fn the_usual_thickness_is_told_from_a_declared_one() {
    let thickness = |stack: bool, declared: Option<f64>| {
        let mut plain = four_layers();
        plain.thickness = declared;
        if !stack {
            plain.stack.clear();
        }
        let found = compare(&plain, &NO_TENTS, &NO_WORDS);
        let found = found.map(|f| {
            let t = &f["summary"]["thickness"];
            let word = t["provenance"].as_str().unwrap().to_owned();
            (
                t["value"].as_i64(),
                word,
                t["declared"].as_i64(),
                t["estimate"].as_i64(),
            )
        });
        let [own, _, _] = found.clone();
        assert!(found.iter().all(|f| *f == own), "{found:?}");
        own
    };
    let usual = Some(1_600_000);
    let known = |value, declared| (Some(value), "stated".to_owned(), declared, None);
    assert_eq!(
        thickness(false, None),
        (usual, "assumed".to_owned(), None, usual)
    );
    assert_eq!(thickness(false, Some(1.6)), known(1_600_000, usual));
    assert_eq!(thickness(false, Some(0.8)), known(800_000, Some(800_000)));
    assert_eq!(thickness(true, None), known(1_560_000, None));
    assert_eq!(thickness(true, Some(1.6)), known(1_560_000, usual));
}

/// GT-ODB-10.3: a stack-up without the thickness of a dielectric. A job loses all of it, and gives nothing in its place.
#[test]
fn a_stack_with_a_gap_has_no_sum() {
    let mut plain = four_layers();
    plain.thickness = None;
    plain.stack[3] = Slab::Dielectric(0.0);
    let own = of(&native(&plain), HERE);
    let set = of(&gerber(&plain, HERE).design, HERE);
    differ_in("Gerber", &own, &set, &NO_TENTS);
    let from_job = of(&job(&plain, HERE).design, HERE);
    for found in [&own, &set, &from_job] {
        let t = &found["summary"]["thickness"];
        assert_eq!(
            (&t["value"], &t["provenance"]),
            (&1_600_000.into(), &"assumed".into())
        );
        assert!(t["stackup"].is_null() && t["declared"].is_null(), "{t}");
        assert!(found["drilling"]["depth_mm"].is_null());
    }
    let partial = |found: &Value| found["summary"]["thickness"]["partial"].as_i64();
    assert_eq!(
        [&own, &set, &from_job].map(partial),
        [Some(560_000), Some(560_000), None]
    );
    assert_eq!(from_job["summary"]["build"]["assumed"], true);
    assert!(from_job["construction"]["stack"].is_null());
    assert!(from_job["mass"]["copper"]["layers_mm3"].is_null());
}

/// A via that is drilled back from the bottom to the second layer.
fn back_drilled() -> Plain {
    let mut plain = four_layers();
    for art in &mut plain.copper[2..] {
        art.retain(|a| a.role != Use::Via);
    }
    plain.bores.push(bore(Kind::Back, (10.0, 8.0), 0.9, (3, 4)));
    plain
}

/// GT-STAT-1.10, 4.12, GT-ODB-8.4: a Gerber set has back drills, also where its files round apart. The reader of a job
/// leaves them out and says so.
#[test]
fn back_drills_count_or_are_noted() {
    let plain = back_drilled();
    let own = of(&native(&plain), HERE);
    let hole = &own["drilling"]["back_drilled"]["holes"][0];
    assert!(
        (hole["barrel_mm"].as_f64().unwrap() - 0.27).abs() < 1e-9,
        "{hole}"
    );
    let set = gerber(&plain, HERE);
    let found = of(&set.design, HERE);
    let of_gerber = [&NO_TENTS[..], &["drilling.back_drilled.holes[].drills"]].concat();
    differ_in("Gerber", &own, &found, &of_gerber);
    holes_agree("Gerber", &set.hole_statistics(), &found);

    let mut apart = plain.clone();
    let back = apart.bores.last_mut().unwrap();
    back.ends = [(10.002, 7.998); 2];
    let set = gerber(&apart, HERE);
    let near = of(&set.design, HERE);
    let sizes = |found: &Value| {
        let hole = &found["drilling"]["back_drilled"]["holes"][0];
        (hole["barrel"].clone(), hole["barrel_mm"].clone())
    };
    assert_eq!(sizes(&near), sizes(&found));
    holes_agree("Gerber", &set.hole_statistics(), &near);

    let job = job(&plain, HERE);
    let notes = &holes::of(&job.design).unwrap().notes;
    assert_eq!(notes[0].code, "odb.drill.backdrill");
    assert_eq!(notes[0].layer.as_deref(), Some("DRILL1"));
    let found = of(&job.design, HERE);
    assert_eq!(found["drilling"]["back_drills"], 0);
}

/// GT-STAT-1.10: no file has a flexible part. What does not depend on it is equal, and no region is made up.
#[test]
fn a_flexible_tail_is_in_the_native_board_only() {
    let plain = four_layers();
    let mut design = native(&plain);
    let whole = of(&design, HERE);
    let board = design.board.as_mut().unwrap();
    // The two upper foils with what is between them.
    let layers: Vec<_> = board.stackup[2..5].to_vec();
    board.stack_regions.push(StackRegion {
        name: "tail".to_owned(),
        stack_name: "flex".to_owned(),
        is_flex: true,
        polygon: Polygon::simple(Contour::rect(at((16.0, 0.0)), at((20.0, 10.0)))),
        layers,
        materials: Vec::new(),
        top: mm(0.77),
        bottom: mm(0.5),
    });
    let flexible = of(&design, HERE);
    assert_eq!(flexible["construction"]["regions"][0]["is_flex"], true);
    for (form, found) in [
        ("Gerber", of(&gerber(&plain, HERE).design, HERE)),
        ("ODB++", of(&job(&plain, HERE).design, HERE)),
    ] {
        assert_eq!(
            found["construction"]["regions"],
            Value::Array(Vec::new()),
            "{form}"
        );
        // The outline, the artwork and the nets do not know the stack.
        for part in ["profile", "legend", "pads", "networks"] {
            let mut out = Vec::new();
            differences(part, &whole[part], &flexible[part], &mut out);
            assert_eq!(out, Vec::<String>::new(), "{form}");
        }
        let depth = |v: &Value| v["drilling"]["depth_mm"]["min"].as_f64();
        assert_eq!(depth(&found), depth(&whole));
        assert!(depth(&flexible) < depth(&whole));
    }
}

/// GT-STAT-3.3, 3.7: the same points fit both forms, and as much copper has a net. Only that of a set is followed.
#[test]
fn reference_netlists_agree() {
    let plain = four_layers();
    let point = |kind: &str, net: &str, name: &str, hole: &str, access: &str, (x, y): At| {
        let [x, y] = [x + GERBER_AT.0, y + GERBER_AT.1].map(|v| (v * 1e3).round() as i64);
        format!("{kind}{net:<17} {name:<11}{hole:<6}{access}X{x:+07}Y{y:+07}\n")
    };
    let points = [
        point("327", "A", "U1    -1", "", "A01", (3.0, 5.0)),
        point("327", "B", "U1    -2", "", "A01", (7.0, 5.0)),
        point("317", "A", "J1    -1", "D0900P", "A00", (15.0, 3.0)),
        point("317", "A", "VIA", "D0400P", "A00", (10.0, 8.0)),
    ];
    let mut files = gerber_files(&plain, GERBER_AT);
    let text = format!("P  UNITS CUST 1\n{}999\n", points.concat());
    files.push(("b.ipc".to_owned(), text));
    let (_, list) = files.iter_mut().find(|f| f.0 == "b.gbrjob").unwrap();
    *list = list.replace(
        r#""FilesAttributes":["#,
        r#""FilesAttributes":[{"Path":"b.ipc"},"#,
    );
    let set = open_set(files).netlist_coverage().unwrap();

    let mut files = job_files(&plain, JOB_AT);
    let place = |(x, y): At| format!("{} {}", x + JOB_AT.0, y + JOB_AT.1);
    let text = format!(
        "UNITS=MM\nH optimize n staggered n\n$0 A\n$1 B\n#\n#Netlist points\n#\n\
         0 0 {} T 2 1 e e staggered 0 0 0\n1 0 {} T 2 1 e e staggered 0 0 0\n\
         0 0.45 {} B e e staggered 0 0 0\n0 0.2 {} B e e staggered 0 0 0 v\n",
        place((3.0, 5.0)),
        place((7.0, 5.0)),
        place((15.0, 3.0)),
        place((10.0, 8.0))
    );
    files.push(("steps/pcb/netlists/cadnet/netlist".to_owned(), text));
    let job = open_job(&files).netlist_coverage().unwrap();
    for (form, found) in [("Gerber", &set), ("ODB++", &job)] {
        let points = found.points.unwrap();
        let counts = [points.points, points.matched.count, points.unmatched.count];
        assert_eq!(counts, [4, 4, 0], "{form}: {found:?}");
        assert_eq!(found.sources[0].nets, 2, "{form}");
        assert_eq!(found.sources[0].shift_x_mm, Some(0.0), "{form}");
        let unknown = found.copper.iter().map(|c| c.unknown_mm2.unwrap());
        assert!(unknown.sum::<f64>() < 1e-6, "{form}: {:?}", found.copper);
    }
    for (a, b) in set.copper.iter().zip(&job.copper) {
        assert!(
            (a.known_mm2.unwrap() - b.known_mm2.unwrap()).abs() < 1e-3,
            "{a:?} {b:?}"
        );
    }
    assert_eq!(set.copper.len(), job.copper.len());
    assert_eq!(set.open_check.unwrap().checked.count, 2);
    assert_eq!(job.open_check.unwrap().checked.count, 0);
    let is_told = |n: &ecad_model::Diagnostic| n.code == "gerber.statistics.copper-not-followed";
    assert!(job.notes.iter().any(is_told) && !set.notes.iter().any(is_told));
}
