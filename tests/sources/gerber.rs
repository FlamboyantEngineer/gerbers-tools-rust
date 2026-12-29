//! The board as X2 Gerber files, Excellon files and a job file.

use std::collections::BTreeMap;
use std::fmt::Write as _;

use gerber_tools::{SetOptions, SetRead, group_files, open_group_with};

use super::{Art, At, Bore, Form, Kind, MASK, Plain, Slab, Use, mm, moved};

/// Names and contents of files.
pub type Files = Vec<(String, String)>;

fn xy(at: At) -> String {
    format!("X{}Y{}", mm(at.0), mm(at.1))
}

/// A file with an aperture for every object.
fn artwork(function: &str, art: &[Art], origin: At, is_copper: bool) -> String {
    let mut out = format!("%TF.FileFunction,{function}*%\n%FSLAX46Y46*%\n%MOMM*%\n");
    let mut code = 10;
    for art in art {
        let form = art.form.moved(origin);
        let aperture = match form {
            Form::Rect(_, w, h) => format!("R,{w}X{h}"),
            Form::Disc(_, d) | Form::Line(d, ..) => format!("C,{d}"),
            Form::Area(..) => String::new(),
        };
        if is_copper {
            let function = match (art.role, form) {
                (Use::Pin(..), Form::Disc(..)) => "ComponentPad",
                (Use::Pin(..), _) => "SMDPad,CuDef",
                (Use::Via, _) => "ViaPad",
                (Use::Drawn, _) => "Conductor",
            };
            writeln!(out, "%TA.AperFunction,{function}*%").unwrap();
        }
        if !aperture.is_empty() {
            writeln!(out, "%ADD{code}{aperture}*%\nD{code}*").unwrap();
            code += 1;
        }
        out.push_str(if art.clear { "%LPC*%\n" } else { "%LPD*%\n" });
        if let Some(net) = art.net {
            writeln!(out, "%TO.N,{net}*%").unwrap();
        }
        if let Use::Pin(part, number) = art.role {
            writeln!(out, "%TO.P,{part},{number}*%").unwrap();
        }
        match form {
            Form::Rect(at, ..) | Form::Disc(at, _) => writeln!(out, "{}D03*", xy(at)),
            Form::Line(_, a, b) => writeln!(out, "{}D02*\n{}D01*", xy(a), xy(b)),
            Form::Area(a, b) => writeln!(
                out,
                "G36*\n{}D02*\n{}D01*\n{}D01*\n{}D01*\n{}D01*\nG37*",
                xy(a),
                xy((b.0, a.1)),
                xy(b),
                xy((a.0, b.1)),
                xy(a)
            ),
        }
        .unwrap();
        out.push_str("%TD*%\n");
    }
    out + "M02*\n"
}

fn program(bores: &[(&Bore, bool)], count: usize, origin: At) -> String {
    let mut out = "M48\n".to_owned();
    let first = bores[0].0;
    if let (Some(plated), Some((from, to))) = (first.plated, first.span) {
        let reach = match (from, to) {
            _ if !plated => "NPTH",
            (1, to) if to == count => "PTH",
            (1, _) => "Blind",
            (_, to) if to == count => "Blind",
            _ => "Buried",
        };
        let plated = if plated { "Plated" } else { "NonPlated" };
        writeln!(out, "; #@! TF.FileFunction,{plated},{from},{to},{reach}").unwrap();
    }
    out.push_str("METRIC\n");
    let mut body = String::new();
    for (i, &(bore, is_reversed)) in bores.iter().enumerate() {
        let function = match (bore.kind, bore.filled, bore.capped) {
            (Kind::Via(_), true, true) => "Plated,PTH,ViaDrill,VII",
            (Kind::Via(_), true, false) => "Plated,PTH,ViaDrill,V",
            (Kind::Via(_), ..) => "Plated,PTH,ViaDrill",
            (Kind::Pin(..), ..) => "Plated,PTH,ComponentDrill",
            (Kind::Mechanical, ..) => "NonPlated,NPTH,MechanicalDrill",
            (Kind::Back, ..) => "NonPlated,NPTH,BackDrill",
            (Kind::Silent, ..) => "",
        };
        if !function.is_empty() {
            writeln!(out, "; #@! TA.AperFunction,{function}").unwrap();
        }
        writeln!(out, "T{}C{}", i + 1, bore.diameter).unwrap();
        writeln!(body, "T{}", i + 1).unwrap();
        let mut ends = bore.ends.map(|e| moved(e, origin));
        if is_reversed {
            ends.reverse();
        }
        let [a, b] = ends;
        let place = |at: At| format!("X{:.4}Y{:.4}", at.0, at.1);
        if a == b {
            writeln!(body, "{}", place(a)).unwrap();
        } else {
            writeln!(body, "{}G85{}", place(a), place(b)).unwrap();
        }
    }
    format!("{out}%\n{body}M30\n")
}

/// The files of the Gerber form with the lower left corner of the board at `origin`.
pub fn gerber_files(plain: &Plain, origin: At) -> Files {
    let count = plain.copper.len();
    let mut files = Files::new();
    for (n, art) in plain.copper.iter().enumerate() {
        let side = match n {
            0 => "Top",
            n if n + 1 == count => "Bot",
            _ => "Inr",
        };
        let text = artwork(&format!("Copper,L{},{side}", n + 1), art, origin, true);
        let polarity = match plain.plane(n + 1) {
            Some(_) => "%TF.FilePolarity,Negative*%\n",
            None => "",
        };
        files.push((format!("b-L{}.gbr", n + 1), polarity.to_owned() + &text));
    }
    for (kind, sides) in [
        ("Soldermask", &plain.mask),
        ("Legend", &plain.legend),
        ("Paste", &plain.paste),
    ] {
        for (art, side) in sides.iter().zip(["Top", "Bot"]) {
            if let Some(art) = art {
                let text = artwork(&format!("{kind},{side}"), art, origin, false);
                files.push((format!("b-{kind}-{side}.gbr"), text));
            }
        }
    }
    let (w, h) = plain.size;
    let corners = [(0.0, 0.0), (w, 0.0), (w, h), (0.0, h), (0.0, 0.0)];
    let edge = corners.windows(2);
    let edge: Vec<Art> = edge
        .map(|e| super::drawn(Form::Line(0.1, e[0], e[1])))
        .collect();
    let profile = artwork("Profile,NP", &edge, origin, false);
    files.push(("b-edge.gbr".to_owned(), profile));

    // Holes of one plating and span are in one file. Repeats are in another one, from their other end.
    let mut programs: Vec<(usize, Vec<(&Bore, bool)>)> = Vec::new();
    for bore in &plain.bores {
        for repeat in 0..bore.records {
            let is_same = |(number, own): &&mut (usize, Vec<(&Bore, bool)>)| {
                let first = own[0].0;
                *number == repeat && (first.plated, first.span) == (bore.plated, bore.span)
            };
            let entry = (bore, repeat > 0);
            match programs.iter_mut().find(is_same) {
                Some((_, program)) => program.push(entry),
                None => programs.push((repeat, vec![entry])),
            }
        }
    }
    for (i, (_, bores)) in programs.iter().enumerate() {
        files.push((format!("b-holes{i}.drl"), program(bores, count, origin)));
    }

    let mut specs = vec![format!(r#""LayerNumber":{count}"#)];
    if let Some(thickness) = plain.thickness {
        specs.push(format!(r#""BoardThickness":{thickness}"#));
    }
    let coating = |side: usize| {
        let mut rows = Vec::new();
        if plain.legend[side].is_some() {
            rows.push(r#"{"Type":"Legend"}"#.to_owned());
        }
        if plain.mask[side].is_some() {
            rows.push(format!(r#"{{"Type":"SolderMask","Thickness":{MASK}}}"#));
        }
        rows
    };
    let slabs = plain.stack.iter().map(|slab| match slab {
        Slab::Copper(t) => format!(r#"{{"Type":"Copper","Thickness":{t}}}"#),
        Slab::Dielectric(t) => format!(r#"{{"Type":"Dielectric","Thickness":{t}}}"#),
    });
    let below = coating(1).into_iter().rev();
    let rows: Vec<String> = coating(0).into_iter().chain(slabs).chain(below).collect();
    let stack = match &rows[..] {
        _ if plain.stack.is_empty() => String::new(),
        rows => format!(r#""MaterialStackup":[{}],"#, rows.join(",")),
    };
    let names: Vec<String> = files
        .iter()
        .map(|(name, _)| format!(r#"{{"Path":"{name}"}}"#))
        .collect();
    let job = format!(
        r#"{{"GeneralSpecs":{{{}}},{stack}"FilesAttributes":[{}]}}"#,
        specs.join(","),
        names.join(",")
    );
    files.push(("b.gbrjob".to_owned(), job));
    files
}

/// Reads files with a job file.
pub fn open_set(files: Files) -> SetRead {
    let mut files: BTreeMap<String, Vec<u8>> = files
        .into_iter()
        .map(|(name, text)| (name, text.into_bytes()))
        .collect();
    let paths: Vec<String> = files.keys().cloned().collect();
    let groups = group_files(&paths, &mut files);
    open_group_with(&groups[0], &mut files, &SetOptions::default()).unwrap()
}

/// The Gerber form.
pub fn gerber(plain: &Plain, origin: At) -> SetRead {
    open_set(gerber_files(plain, origin))
}
