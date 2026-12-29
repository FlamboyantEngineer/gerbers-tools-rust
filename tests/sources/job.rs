//! The board as an ODB++ job.

use std::fmt::Write as _;

use gerber_tools::odb::{self, JobRead, OdbFile, Options};

use super::gerber::Files;
use super::{Art, At, Bore, Form, Kind, MASK, Plain, Slab, Use, moved};

/// The features of a layer, with a symbol for each.
fn features(art: &[Art], origin: At) -> String {
    let mut symbols = String::new();
    let mut body = String::new();
    let mut count = 0;
    for art in art {
        let polarity = if art.clear { 'N' } else { 'P' };
        let form = art.form.moved(origin);
        let symbol = match form {
            Form::Rect(_, w, h) => Some(format!("rect{}x{}", w * 1e3, h * 1e3)),
            Form::Disc(_, d) | Form::Line(d, ..) => Some(format!("r{}", d * 1e3)),
            Form::Area(..) => None,
        };
        if let Some(symbol) = &symbol {
            writeln!(symbols, "${count} {symbol}").unwrap();
        }
        match form {
            Form::Rect((x, y), ..) | Form::Disc((x, y), _) => {
                writeln!(body, "P {x} {y} {count} {polarity} 0 0")
            }
            Form::Line(_, a, b) => {
                writeln!(
                    body,
                    "L {} {} {} {} {count} {polarity} 0",
                    a.0, a.1, b.0, b.1
                )
            }
            Form::Area(a, b) => writeln!(
                body,
                "S {polarity} 0\nOB {} {} I\nOS {} {}\nOS {} {}\nOS {} {}\nOS {} {}\nOE\nSE",
                a.0, a.1, b.0, a.1, b.0, b.1, a.0, b.1, a.0, a.1
            ),
        }
        .unwrap();
        count += usize::from(symbol.is_some());
    }
    format!("UNITS=MM\n{symbols}{body}")
}

/// The holes of a drill layer and its tools, one for each hole. The repeat of a slot is a mirrored oval and not a line.
fn holes(bores: &[(&Bore, bool)], is_finished: bool, origin: At) -> [String; 2] {
    let mut symbols = String::new();
    let mut body = String::new();
    let mut tools = "UNITS=MM\n".to_owned();
    for (i, &(bore, is_repeat)) in bores.iter().enumerate() {
        let size = bore.diameter * 1e3;
        let [a, b] = bore.ends.map(|e| moved(e, origin));
        let usage = match bore.kind {
            Kind::Mechanical => ";0=4",
            _ => "",
        };
        let is_oval = is_repeat && a != b;
        if is_oval {
            let (dx, dy) = (b.0 - a.0, b.1 - a.1);
            let length = (dx.hypot(dy) + bore.diameter) * 1e3;
            writeln!(symbols, "${i} oval{length}x{size}").unwrap();
            let (x, y) = Form::Line(0.0, a, b).place();
            // GT-ODB-5.4: clockwise, with the mirror after it.
            let turn = dy.atan2(dx).to_degrees();
            writeln!(body, "P {x} {y} {i} P {} 9 {}{usage}", i + 1, turn + 360.0).unwrap();
        } else {
            writeln!(symbols, "${i} r{size}").unwrap();
        }
        if a == b {
            writeln!(body, "P {} {} {i} P {} 0{usage}", a.0, a.1, i + 1).unwrap();
        } else if !is_oval {
            let ends = format!("{} {} {} {}", a.0, a.1, b.0, b.1);
            writeln!(body, "L {ends} {i} P {}{usage}", i + 1).unwrap();
        }
        let kind = match (bore.kind, bore.plated) {
            (Kind::Via(_), _) => "TYPE=VIA\n",
            (_, Some(true)) => "TYPE=PLATED\n",
            (_, Some(false)) => "TYPE=NON_PLATED\n",
            (_, None) => "",
        };
        let number = i + 1;
        let sizes = if is_finished {
            format!("FINISH_SIZE={size}\n")
        } else {
            String::new()
        };
        writeln!(tools, "TOOLS {{\nNUM={number}\n{kind}{sizes}}}").unwrap();
    }
    let names = "@0 .pad_usage\n";
    [format!("UNITS=MM\n{symbols}{names}{body}"), tools]
}

/// A row of the matrix.
fn row(matrix: &mut String, name: &str, kind: &str, more: &str) {
    let number = matrix.matches("LAYER {").count() + 1;
    writeln!(
        matrix,
        "LAYER {{\nROW={number}\nCONTEXT=BOARD\nTYPE={kind}\nNAME={name}\n{more}}}"
    )
    .unwrap();
}

/// A drill layer: its span, whether it drills back, and its holes with whether each is a repeat.
type DrillLayer<'a> = (Option<(usize, usize)>, bool, Vec<(&'a Bore, bool)>);

/// The files of the job with the lower left corner of the board at `origin`.
pub fn job_files(plain: &Plain, origin: At) -> Files {
    let count = plain.copper.len();
    let mut files = Files::new();
    let mut matrix = "STEP {\nCOL=1\nNAME=PCB\n}\n".to_owned();
    let mut add = |path: String, text: String| files.push((format!("steps/pcb/{path}"), text));
    let outer = [
        ("SPT", "SOLDER_PASTE", &plain.paste, 0),
        ("SST", "SILK_SCREEN", &plain.legend, 0),
        ("SMT", "SOLDER_MASK", &plain.mask, 0),
        ("SMB", "SOLDER_MASK", &plain.mask, 1),
        ("SSB", "SILK_SCREEN", &plain.legend, 1),
        ("SPB", "SOLDER_PASTE", &plain.paste, 1),
    ];
    row(&mut matrix, "COMP_+_TOP", "COMPONENT", "");
    for (i, (name, kind, sides, side)) in outer.into_iter().enumerate() {
        if i == 3 {
            copper_rows(plain, &mut matrix);
        }
        if let Some(art) = &sides[side] {
            row(&mut matrix, name, kind, "");
            let path = format!("layers/{}/features", name.to_lowercase());
            add(path, features(art, origin));
            if kind == "SOLDER_MASK" {
                let thickness = format!("UNITS=MM\n.layer_dielectric={MASK}\n");
                add(
                    format!("layers/{}/attrlist", name.to_lowercase()),
                    thickness,
                );
            }
        }
    }
    for (n, art) in plain.copper.iter().enumerate() {
        add(format!("layers/l{}/features", n + 1), features(art, origin));
    }
    let mut number = 0;
    for (i, slab) in plain.stack.iter().enumerate() {
        match slab {
            Slab::Copper(t) => {
                number += 1;
                let weight = format!("UNITS=MM\n.copper_weight={}\n", t * 1e3);
                add(format!("layers/l{number}/attrlist"), weight);
            }
            Slab::Dielectric(t) => {
                let thickness = format!("UNITS=MM\n.layer_dielectric={t}\n");
                add(format!("layers/d{i}/attrlist"), thickness);
            }
        }
    }
    let mut drills: Vec<DrillLayer<'_>> = Vec::new();
    for bore in &plain.bores {
        let key = (bore.span, bore.kind == Kind::Back);
        for repeat in 0..bore.records {
            let entry = (bore, repeat > 0);
            match drills.iter_mut().find(|d| (d.0, d.1) == key) {
                Some(layer) => layer.2.push(entry),
                None => drills.push((key.0, key.1, vec![entry])),
            }
        }
    }
    for (i, (span, is_back, bores)) in drills.iter().enumerate() {
        let mut more = match span {
            Some((from, to)) => format!("START_NAME=L{from}\nEND_NAME=L{to}\n"),
            None => String::new(),
        };
        if *is_back {
            more.push_str("ADD_TYPE=BACKDRILL\n");
        }
        row(&mut matrix, &format!("DRILL{i}"), "DRILL", &more);
        let [body, tools] = holes(bores, plain.is_finished, origin);
        add(format!("layers/drill{i}/features"), body);
        add(format!("layers/drill{i}/tools"), tools);
    }
    for (work, is_meant) in [
        ("FILLING", (|b| b.filled) as fn(&Bore) -> bool),
        ("CAPPING", |b| b.capped),
    ] {
        let mut spans: Vec<(usize, usize)> = Vec::new();
        for bore in plain.bores.iter().filter(|b| is_meant(b)) {
            let span = bore.span.unwrap();
            if !spans.contains(&span) {
                spans.push(span);
            }
        }
        for (from, to) in spans {
            let name = format!("{work}_L{from}-L{to}");
            let ends = format!("START_NAME=L{from}\nEND_NAME=L{to}\n");
            row(&mut matrix, &name, "DOCUMENT", &ends);
            let own = plain.bores.iter().filter(|b| is_meant(b));
            let marks = own.filter(|b| b.span == Some((from, to)));
            let marks: Vec<Art> = marks
                .map(|b| super::drawn(Form::Disc(b.ends[0], b.diameter)))
                .collect();
            let path = format!("layers/{}/features", name.to_lowercase());
            add(path, features(&marks, origin));
        }
    }
    let ([x, y], (w, h)) = ([origin.0, origin.1], plain.size);
    let (right, top) = (x + w, y + h);
    add(
        "profile".to_owned(),
        format!(
            "UNITS=MM\nS P 0\nOB {x} {y} I\nOS {right} {y}\nOS {right} {top}\nOS {x} {top}\nOS {x} {y}\nOE\nSE\n"
        ),
    );
    if let Some(thickness) = plain.thickness {
        let text = format!("UNITS=MM\n.board_thickness={}\n", thickness * 1e3);
        add("attrlist".to_owned(), text);
    }
    let [eda, parts] = nets(plain, &drills, count, origin);
    add("eda/data".to_owned(), eda);
    add("layers/comp_+_top/components".to_owned(), parts);
    files.push(("matrix/matrix".to_owned(), matrix));
    files
}

/// The copper with what is between it.
fn copper_rows(plain: &Plain, matrix: &mut String) {
    let mut number = 0;
    let mut copper = |matrix: &mut String| {
        number += 1;
        let polarity = match plain.plane(number) {
            Some(_) => "POLARITY=NEGATIVE\n",
            None => "",
        };
        row(matrix, &format!("L{number}"), "SIGNAL", polarity);
    };
    if plain.stack.is_empty() {
        plain.copper.iter().for_each(|_| copper(matrix));
    }
    for (i, slab) in plain.stack.iter().enumerate() {
        match slab {
            Slab::Copper(_) => copper(matrix),
            Slab::Dielectric(_) => row(matrix, &format!("D{i}"), "DIELECTRIC", ""),
        }
    }
}

/// `eda/data`, and the components on the top.
fn nets(plain: &Plain, drills: &[DrillLayer<'_>], count: usize, origin: At) -> [String; 2] {
    let mut eda = "HDR test\nUNITS=MM\nLYR".to_owned();
    for n in 1..=count {
        write!(eda, " l{n}").unwrap();
    }
    for i in 0..drills.len() {
        write!(eda, " drill{i}").unwrap();
    }
    eda.push('\n');
    let parts = plain.parts();
    let pins = plain.pins();
    let of_part = |part: &str| -> Vec<_> { pins.iter().filter(|p| p.0 == part).collect() };
    let art = |is_meant: &dyn Fn(&Art) -> bool| {
        let mut ids = String::new();
        for (layer, art) in plain.copper.iter().enumerate() {
            for (i, _) in art.iter().enumerate().filter(|(_, a)| is_meant(a)) {
                writeln!(ids, "FID C {layer} {i}").unwrap();
            }
        }
        ids
    };
    let bores = |is_meant: &dyn Fn(&Bore) -> bool| {
        let mut ids = String::new();
        for (layer, (.., bores)) in drills.iter().enumerate() {
            for (i, _) in bores.iter().enumerate().filter(|(_, b)| is_meant(b.0)) {
                writeln!(ids, "FID H {} {i}", count + layer).unwrap();
            }
        }
        ids
    };
    for net in plain.nets() {
        writeln!(eda, "NET {net}").unwrap();
        for (c, part) in parts.iter().enumerate() {
            for (p, (_, land)) in of_part(part).iter().enumerate() {
                if land.art.net != Some(net) {
                    continue;
                }
                let role = Use::Pin(part, land.number);
                writeln!(eda, "SNT TOP T {c} {p}").unwrap();
                eda.push_str(&art(&|a| a.role == role));
                eda.push_str(&bores(
                    &|b| matches!(b.kind, Kind::Pin(q, n, _) if Use::Pin(q, n) == role),
                ));
            }
        }
        let mut places: Vec<At> = Vec::new();
        for bore in plain.bores.iter().filter(|b| b.kind == Kind::Via(net)) {
            // Vias at one place are one subnet.
            if places.contains(&bore.ends[0]) {
                continue;
            }
            places.push(bore.ends[0]);
            eda.push_str("SNT VIA\n");
            eda.push_str(&art(&|a| {
                a.role == Use::Via && a.form.place() == bore.ends[0]
            }));
            eda.push_str(&bores(&|b| b.kind == bore.kind && b.ends == bore.ends));
        }
        let traces = art(&|a| a.role == Use::Drawn && a.net == Some(net));
        if !traces.is_empty() {
            eda.push_str("SNT TRC\n");
            eda.push_str(&traces);
        }
        for (layer, _) in plain.planes.iter().filter(|p| p.1 == net) {
            // The reader takes the net of a plane from any feature of it.
            writeln!(eda, "SNT PLN S E 0\nFID C {} 0", layer - 1).unwrap();
        }
    }
    let mut components = "UNITS=MM\n".to_owned();
    for (c, part) in parts.iter().enumerate() {
        let own = of_part(part);
        let first = own[0].1.art.form.place();
        writeln!(eda, "PKG P{c} 1 -9 -9 9 9").unwrap();
        let (x, y) = moved(first, origin);
        writeln!(components, "CMP {c} {x} {y} 0 N {part} PART").unwrap();
        for (p, (_, land)) in own.iter().enumerate() {
            let at = land.art.form.place();
            let is_drilled =
                |b: &Bore| matches!(b.kind, Kind::Pin(q, n, _) if (q, n) == (*part, land.number));
            let mount = if plain.bores.iter().any(is_drilled) {
                'T'
            } else {
                'S'
            };
            let (dx, dy) = (at.0 - first.0, at.1 - first.1);
            let number = land.number;
            writeln!(
                eda,
                "PIN {number} T {dx} {dy} 0 E {mount}\nCR {dx} {dy} 0.1"
            )
            .unwrap();
            let (x, y) = moved(at, origin);
            writeln!(components, "TOP {p} {x} {y} 0 N 0 0 {number}").unwrap();
        }
    }
    [eda, components]
}

/// Reads the files of a job.
pub fn open_job(files: &Files) -> JobRead {
    let list: Vec<_> = files
        .iter()
        .map(|(path, text)| OdbFile {
            path,
            data: text.as_bytes(),
        })
        .collect();
    odb::read_files_with("b", &list, &Options::default()).unwrap()
}

/// The ODB++ form.
pub fn job(plain: &Plain, origin: At) -> JobRead {
    open_job(&job_files(plain, origin))
}
