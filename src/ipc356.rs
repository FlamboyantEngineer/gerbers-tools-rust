//! IPC-D-356 and IPC-D-356A netlists: the bare-board test netlist that CAD tools export beside
//! Gerbers. It names the net of every pad and via position, so a Gerber-only board can carry
//! nets (see [`crate::read_set`], which assigns them to the copper artwork).
//!
//! Read from the fixed-column record layout of the standard:
//!
//! - `P` parameter records: `UNITS` (`CUST 0`/`CUST`: inches, `CUST 1` or `SI`: millimetres,
//!   `CUST 2`: inches and radians; no record means inches) and `NNAME<n>` aliases for net names
//!   longer than the 14-character field.
//! - Test records `317` (through hole), `307` (blind or buried via), `327` (surface mount),
//!   `367` (tooling hole) and their `0xx` forms: net (columns 4–17), reference designator (21–26), pin (28–31), mid-point flag
//!   (32), then letter-tagged fields: `D` hole diameter with `P`/`U` plating, `A` access side,
//!   `X`/`Y` position, a second `X`/`Y` pair for the feature size, `R` rotation and `S` solder
//!   mask code. The tagged fields are read in order rather than by column, so slightly shifted
//!   columns still read.
//! - Conductor records `378` (with `078` continuations): net, `L<nn>` layer, aperture size,
//!   then coordinates separated by a space (same path) or `*` (new path), modal in X and Y.
//! - Outline records `389` (with `089` continuations): `BOARD_EDGE`, `PANEL_EDGE`, … in the
//!   name field, then an aperture and coordinates like a conductor.
//!
//! `099` test location records and anything else are skipped; unknown record kinds are counted
//! in one warning. Coordinates are 0.0001 inch or 0.001 mm by the units, Y up as in Gerber.
//!
//! [`read`] gives a [`Netlist`] of [`TestPoint`]s, [`Conductor`]s and [`Outline`]s.
//!
//! ```
//! use gerber_tools::ipc356;
//!
//! let netlist = ipc356::read(
//!     "P  UNITS CUST 1\n\
//!      317GND              J1    -1    D0800PA00X+005000Y+025000X1600Y1600R000 S0\n\
//!      999\n",
//! );
//! let pin = &netlist.points[0];
//! assert_eq!((pin.refdes.as_str(), pin.pin.as_str()), ("J1", "1"));
//! assert_eq!(pin.position, ecad_model::Point::from_mm(5.0, 25.0));
//! assert!(pin.is_through());
//! assert_eq!(netlist.nets(), ["GND"]);
//! ```

use std::collections::HashMap;

use ecad_model::Point;
use ecad_model::geometry::Coord;

use crate::warning::{Warning, Warnings, strip_bom_str, to_coord};
#[cfg(feature = "serde")]
use serde::{Deserialize, Serialize};

/// Net name that IPC-D-356 writers use for a pad on no net.
pub const NO_CONNECT: &str = "N/C";

/// Units of a netlist.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
#[cfg_attr(feature = "serde", serde(rename_all = "snake_case"))]
pub enum Units {
    /// 0.0001 inch, angles in degrees (`CUST 0`, `CUST`, or no `UNITS` record).
    #[default]
    Inch,
    /// 0.001 mm, angles in degrees (`CUST 1`, `SI`).
    Millimetre,
    /// 0.0001 inch, angles in radians (`CUST 2`).
    InchRadian,
}

impl Units {
    /// Nanometres per file unit.
    pub fn nm(self) -> f64 {
        match self {
            Self::Inch | Self::InchRadian => 2540.0,
            Self::Millimetre => 1000.0,
        }
    }
}

/// What a test record says about a hole.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
pub struct TestHole {
    /// Diameter.
    pub diameter: Coord,
    /// `P` plated, `U` unplated, `None` when the field is blank.
    pub plated: Option<bool>,
}

/// One test record (`317`, `307`, `327`, `367`): a pad or via location on a net.
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
pub struct TestPoint {
    /// Record kind: 317 (through hole), 307 (blind or buried via), 327 (surface mount), 367
    /// (tooling hole), or the `0xx` forms of these.
    pub kind: u16,
    /// Net name with `NNAME` aliases resolved; `None` for a blank name or [`NO_CONNECT`].
    pub net: Option<String>,
    /// Reference designator (`VIA` for vias in most exports); empty when blank.
    pub refdes: String,
    /// Pin number; empty when blank.
    pub pin: String,
    /// `M` in column 32: a mid-net point (via or pad not at a net end).
    pub midpoint: bool,
    /// The drilled hole, when the record has a `D` field.
    pub hole: Option<TestHole>,
    /// Access side: 0 both sides (a through hole), 1 the primary (top) side, `n` layer `n`
    /// counted from the top (writers also use 2 for the bottom of any board).
    pub access: Option<u8>,
    /// Position.
    pub position: Point,
    /// Feature (land) size, X then Y; zero when absent. A round land repeats X, or has Y 0
    /// (KiCad).
    pub size: (Coord, Coord),
    /// Rotation in degrees.
    pub rotation: f64,
    /// Solder mask code: 0 none, 1 primary side covered, 2 secondary, 3 both.
    pub mask: Option<u8>,
    /// Copper layers a blind or buried via (`307`) spans, from the top, 1-based: the
    /// `L<nn>L<nn>` after the mask code (columns 75-80). `None` when the record has none.
    pub span: Option<(u8, u8)>,
}

impl TestPoint {
    /// Whether the record is a plated through hole or via (reaches every copper layer it is
    /// drilled through).
    pub fn is_through(&self) -> bool {
        self.hole.is_some_and(|h| h.plated != Some(false)) && self.access.is_none_or(|a| a == 0)
    }
}

/// A conductor (`378`): copper of a net drawn on one layer.
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
pub struct Conductor {
    /// Net name with aliases resolved; `None` for a blank name or [`NO_CONNECT`].
    pub net: Option<String>,
    /// Layer number from the top, 1-based; 0 when the record has none.
    pub layer: u8,
    /// Aperture width (the X size).
    pub width: Coord,
    /// Paths of points: each a polyline drawn with the aperture.
    pub paths: Vec<Vec<Point>>,
}

/// An outline (`389`): board or panel edge, score line or other fabrication drawing.
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
pub struct Outline {
    /// The type in the name field: `BOARD_EDGE`, `PANEL_EDGE`, `SCORE_LINE`, `OTHER_FAB`.
    pub kind: String,
    /// Paths of points; the centre line is the edge.
    pub paths: Vec<Vec<Point>>,
}

/// A read netlist.
#[derive(Debug, Clone, Default, PartialEq)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
#[cfg_attr(feature = "serde", serde(default))]
pub struct Netlist {
    /// Units the file declared.
    pub units: Units,
    /// Test records in file order.
    pub points: Vec<TestPoint>,
    /// Conductor records.
    pub conductors: Vec<Conductor>,
    /// Outline records.
    pub outlines: Vec<Outline>,
    /// Problems found, one per kind.
    pub warnings: Vec<Warning>,
}

impl Netlist {
    /// The distinct net names, in order of first use.
    pub fn nets(&self) -> Vec<&str> {
        let mut seen = std::collections::HashSet::new();
        self.points
            .iter()
            .filter_map(|p| p.net.as_deref())
            .chain(self.conductors.iter().filter_map(|c| c.net.as_deref()))
            .filter(|n| seen.insert(*n))
            .collect()
    }
}

fn is_test_record(code: &str) -> bool {
    matches!(
        code,
        "317" | "307" | "327" | "367" | "017" | "007" | "027" | "067"
    )
}

/// The lines of a file, whatever its line ends: LF, CR LF or CR alone. Empty ones are left out.
fn lines(text: &str) -> impl Iterator<Item = &str> + Clone {
    text.split(['\n', '\r'])
        .map(|l| l.trim_end_matches([' ', '\t']))
        .filter(|l| !l.is_empty())
}

/// Whether `text` looks like an IPC-D-356 netlist: its records up to the first test or conductor
/// record are `C` comments, `P` parameters or three-digit record codes. The first line that is
/// none of these ends the search, and any number of parameters (`NNAME` aliases) may come first.
pub fn is_netlist(text: &str) -> bool {
    let text = strip_bom_str(text);
    for line in lines(text) {
        let b = line.as_bytes();
        if b.starts_with(b"999") {
            break;
        }
        match b[0] {
            b'C' | b'P' if b.len() == 1 || b[1] == b' ' => {}
            b'0' | b'3' | b'9' if b.len() >= 3 && b[..3].iter().all(u8::is_ascii_digit) => {
                if is_test_record(&line[..3]) || &line[..3] == "378" {
                    return true;
                }
            }
            _ => return false,
        }
    }
    false
}

/// One raw record before aliases are resolved.
enum Raw {
    Point(TestPoint),
    Conductor(Conductor),
    Outline(Outline),
}

/// [`read`] for the bytes of a file: UTF-8, or Latin-1 when they are not valid UTF-8.
pub fn read_bytes(bytes: &[u8]) -> Netlist {
    read(&crate::warning::decode(bytes))
}

/// Reads a netlist. Never fails: unreadable records are skipped with a warning.
pub fn read(text: &str) -> Netlist {
    let text = strip_bom_str(text);
    let mut warnings = Warnings::default();
    let mut units = None;
    let mut unknown_units: Vec<&str> = Vec::new();
    let mut aliases: HashMap<String, String> = HashMap::new();
    let mut raw: Vec<Raw> = Vec::new();
    // Lines are read first, then numbers scaled: `UNITS` may come after a record in a
    // hand-edited file, and the standard allows only one.
    let records = lines(text).take_while(|l| !l.starts_with("999"));
    let place = |line: &str| Some(line.as_ptr().addr() - text.as_ptr().addr());
    for line in records.clone() {
        warnings.at = place(line);
        if let Some(rest) = line.strip_prefix('P').filter(|r| r.starts_with(' ')) {
            let rest = rest.trim();
            let (key, value) = rest.split_once(char::is_whitespace).unwrap_or((rest, ""));
            let value = value.trim();
            let key = key.to_ascii_uppercase();
            if key == "UNITS" {
                let v = value.to_ascii_uppercase();
                let v: Vec<&str> = v.split_whitespace().collect();
                let u = match v.as_slice() {
                    ["CUST"] | ["CUST", "0"] => Some(Units::Inch),
                    ["CUST", "1"] | ["SI", ..] => Some(Units::Millimetre),
                    ["CUST", "2"] => Some(Units::InchRadian),
                    _ => None,
                };
                match u {
                    Some(u) if units.is_some_and(|old| old != u) => warnings.warn(
                        "gerber.netlist.units",
                        "more than one UNITS record; the first is used",
                    ),
                    Some(u) => {
                        units.get_or_insert(u);
                    }
                    None => unknown_units.push(value),
                }
            } else if key.starts_with("NNAME") && !value.is_empty() {
                // KiCad 11 writes e.g. "P  NNAMEM0000 <name>" but uses M0000
                // in the net field. Other writers use the entire parameter key.
                if let Some(id) = key.strip_prefix("NNAME")
                    && id.len() == 5
                    && id.starts_with('M')
                    && id.bytes().all(|b| b.is_ascii_alphanumeric())
                {
                    aliases.insert(id.to_owned(), value.to_owned());
                }
                aliases.insert(key, value.to_owned());
            }
        }
    }
    warnings.at = None;
    // A later record may have named the units.
    let used = match units {
        None => "inches are assumed",
        Some(Units::Millimetre) => "the millimetres of another record are used",
        Some(Units::Inch | Units::InchRadian) => "the inches of another record are used",
    };
    for value in unknown_units {
        warnings.warn(
            "gerber.netlist.units",
            format!("unknown UNITS value `{value}`; {used}"),
        );
    }
    let units = units.unwrap_or_else(|| {
        warnings.info(
            "gerber.netlist.units",
            "no UNITS record; the standard's default, inches, is used",
        );
        Units::Inch
    });
    let scale = units.nm();
    // Coordinates are modal through continuation records.
    let mut modal = (0i64, 0i64);
    // Whether the last conductor or outline line ended with the `*` that starts a new path.
    let mut star = false;
    // Scan again instead of keeping a second vector of every record. A
    // parameter after the program terminator must not affect this netlist.
    for line in records {
        warnings.at = place(line);
        if line.starts_with("P ") {
            continue;
        }
        let b = line.as_bytes();
        if b[0] == b'C' && (b.len() == 1 || b[1] == b' ') {
            continue;
        }
        if b.len() < 3 || !b[..3].iter().all(u8::is_ascii_digit) {
            warnings.warn(
                "gerber.netlist.bad-record",
                "unreadable netlist line skipped",
            );
            continue;
        }
        let code = &line[..3];
        let columns = Columns::of(line, is_test_record(code));
        match code {
            code if is_test_record(code) => match test_point(&columns, code, scale, units) {
                Some(p) => raw.push(Raw::Point(p)),
                None => warnings.warn(
                    "gerber.netlist.bad-record",
                    "test record without a position skipped",
                ),
            },
            "378" | "389" => {
                let data = columns.from(17);
                star = data.ends_with('*');
                let mut paths = Vec::new();
                modal = (0, 0);
                let (layer, width) =
                    path_data(data, true, code == "389", scale, &mut modal, &mut paths);
                if code == "378" {
                    raw.push(Raw::Conductor(Conductor {
                        net: Some(columns.field(3, 17).to_owned()),
                        layer,
                        width,
                        paths,
                    }));
                } else {
                    raw.push(Raw::Outline(Outline {
                        kind: columns.field(3, 17).to_owned(),
                        paths,
                    }));
                }
            }
            "078" | "089" => {
                let paths = match (code, raw.last_mut()) {
                    ("078", Some(Raw::Conductor(c))) => &mut c.paths,
                    ("089", Some(Raw::Outline(o))) => &mut o.paths,
                    _ => {
                        warnings.warn(
                            "gerber.netlist.bad-record",
                            "continuation record without the record it continues skipped",
                        );
                        continue;
                    }
                };
                let data = columns.from(17).trim();
                if data.is_empty() {
                    continue;
                }
                let mut more = Vec::new();
                path_data(data, false, code == "089", scale, &mut modal, &mut more);
                // A continuation goes on with the last path unless it starts a new one.
                let starts_new = star || data.starts_with('*');
                // `*` alone, or a field that is no coordinate, starts nothing yet.
                star = data.ends_with('*') || starts_new && more.is_empty();
                let mut more = more.into_iter();
                if !starts_new
                    && let Some(last) = paths.last_mut()
                    && let Some(first) = more.next()
                {
                    last.extend(first);
                }
                paths.extend(more);
            }
            "099" | "999" => {}
            _ => warnings.warn(
                "gerber.netlist.unknown-record",
                format!("record kind {code} is not read"),
            ),
        }
    }
    let resolve = |name: Option<String>| -> Option<String> {
        let name = name?;
        let name = aliases
            .get(&name.to_ascii_uppercase())
            .cloned()
            .unwrap_or(name);
        (!name.is_empty() && name != NO_CONNECT).then_some(name)
    };
    let mut out = Netlist {
        units,
        ..Netlist::default()
    };
    for r in raw {
        match r {
            Raw::Point(mut p) => {
                p.net = resolve(p.net);
                out.points.push(p);
            }
            Raw::Conductor(mut c) => {
                c.net = resolve(c.net);
                c.paths.retain(|p| !p.is_empty());
                out.conductors.push(c);
            }
            Raw::Outline(mut o) => {
                o.paths.retain(|p| !p.is_empty());
                out.outlines.push(o);
            }
        }
    }
    out.warnings = warnings.into_vec_of(text.as_bytes());
    out
}

/// A letter-tagged field: the letter, an optional sign, digits and a trailing letter (the
/// plating after a diameter).
#[derive(Debug)]
struct Tag {
    letter: u8,
    value: Option<i64>,
}

/// Splits `text` into tagged fields. Digits without a letter are skipped.
fn tags(text: &str) -> Vec<Tag> {
    let b = text.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < b.len() {
        let c = b[i].to_ascii_uppercase();
        i += 1;
        if !c.is_ascii_alphabetic() {
            continue;
        }
        // Some writers (Eagle) pad numbers with spaces after the letter: `X  14900`.
        let mut j = i;
        while j < b.len() && b[j] == b' ' {
            j += 1;
        }
        let negative = j < b.len() && b[j] == b'-';
        if j < b.len() && (b[j] == b'+' || b[j] == b'-') {
            j += 1;
        }
        let start = j;
        while j < b.len() && b[j].is_ascii_digit() {
            j += 1;
        }
        let value = text[start..j]
            .parse::<i64>()
            .ok()
            .map(|v| if negative { -v } else { v });
        out.push(Tag { letter: c, value });
        if value.is_some() {
            i = j;
        }
    }
    out
}

/// Byte offset of a column (from 0): one column is one character, or one byte. Past the end it
/// is the length.
fn column(text: &str, n: usize, bytes: bool) -> usize {
    if bytes || text.is_ascii() {
        text.floor_char_boundary(n)
    } else {
        text.char_indices().nth(n).map_or(text.len(), |(i, _)| i)
    }
}

/// A record by its columns. Characters outside ASCII (`µ`, `Ω`, accents) take one column each,
/// but some writers fill the fields up by the bytes of UTF-8. The blanks of the layout tell.
struct Columns<'a> {
    line: &'a str,
    bytes: bool,
}

impl<'a> Columns<'a> {
    fn of(line: &'a str, test_record: bool) -> Self {
        let fits = |bytes| {
            let at = |n| line[column(line, n, bytes)..].chars().next();
            let blank = |n| at(n).is_none_or(|c| c == ' ');
            if test_record {
                (17..20).all(blank) && (blank(26) || at(26) == Some('-'))
            } else {
                blank(17)
            }
        };
        Self {
            line,
            bytes: !line.is_ascii() && !fits(false) && fits(true),
        }
    }

    /// The text from a column on.
    fn from(&self, n: usize) -> &'a str {
        &self.line[column(self.line, n, self.bytes)..]
    }

    /// The text in the columns `from..to`, without blanks around it.
    fn field(&self, from: usize, to: usize) -> &'a str {
        let text = self.from(from);
        text[..column(text, to - from, self.bytes)].trim()
    }
}

/// Whether the text from column 32 of a test record on is the fixed layout: blanks or `M`, then
/// a hole or an access field, or nothing. Otherwise a pin longer than its four columns goes on.
fn is_layout(text: &str) -> bool {
    let after_m = text.strip_prefix('M').unwrap_or(text);
    let b = after_m.as_bytes();
    let hole = |b: &[u8]| {
        // `D` and four columns, padded with zeros or blanks.
        b.first() == Some(&b'D')
            && b.get(1..5).is_some_and(|n| {
                let digits = n.trim_ascii_start();
                !digits.is_empty() && digits.iter().all(u8::is_ascii_digit)
            })
    };
    let access =
        |b: &[u8]| matches!(b, [b'A', a, c, b'X', ..] if a.is_ascii_digit() && c.is_ascii_digit());
    let plated_access = matches!(b.first(), Some(b'P' | b'U')) && b.get(1..).is_some_and(access);
    b.first().is_none_or(|&c| c == b' ' || c == b'\t') || hole(b) || access(b) || plated_access
}

fn test_point(columns: &Columns<'_>, code: &str, scale: f64, units: Units) -> Option<TestPoint> {
    let to_nm = |v: i64| to_coord(v as f64 * scale);
    // A reference designator longer than its six columns pushes the rest along: find the
    // dash that ends it.
    let from_dash = columns.from(26);
    let dash = if from_dash.starts_with(['-', ' ']) {
        0
    } else {
        from_dash
            .split(' ')
            .next()
            .and_then(|t| t.find('-'))
            .unwrap_or(0)
    };
    let refdes = {
        let start = columns.from(20);
        start[..start.len() - from_dash.len() + dash].trim()
    };
    let mut from_pin = from_dash[dash..].chars();
    from_pin.next();
    let from_pin = from_pin.as_str();
    // Pins can be `+` or `-` (Eagle's polarised capacitors).
    let (pin, tail) = from_pin.split_at(column(from_pin, 4, columns.bytes));
    // A pin longer than its four columns goes on to the next blank, if the position is after it.
    let (pin, tail) = if !pin.is_empty() && !pin.ends_with([' ', '\t']) && !is_layout(tail) {
        let more = tail.find([' ', '\t']).unwrap_or(tail.len());
        let has = |letter| {
            tags(&tail[more..])
                .iter()
                .any(|t| t.letter == letter && t.value.is_some())
        };
        if has(b'X') && has(b'Y') {
            (&from_pin[..pin.len() + more], &tail[more..])
        } else {
            (pin, tail)
        }
    } else {
        (pin, tail)
    };
    let midpoint = tail.starts_with('M');
    let tail = if midpoint { &tail[1..] } else { tail };
    let mut hole = None;
    let mut access = None;
    let (mut x, mut y, mut sx, mut sy) = (None, None, None, None);
    let mut rotation = 0.0;
    let mut mask = None;
    let mut xs = 0;
    let mut ys = 0;
    let mut after_d = false;
    let mut after_s = false;
    let mut layers = Vec::new();
    for t in tags(tail) {
        let was_d = std::mem::take(&mut after_d);
        match t.letter {
            b'D' => {
                if let Some(v) = t.value {
                    hole = Some(TestHole {
                        diameter: to_nm(v),
                        plated: None,
                    });
                    after_d = true;
                }
            }
            b'P' | b'U' if was_d && t.value.is_none() => {
                if let Some(h) = &mut hole {
                    h.plated = Some(t.letter == b'P');
                }
            }
            b'A' => access = t.value.and_then(|v| u8::try_from(v).ok()),
            b'X' => {
                if xs == 0 {
                    x = t.value;
                } else if xs == 1 {
                    sx = t.value;
                }
                xs += 1;
            }
            b'Y' => {
                if ys == 0 {
                    y = t.value;
                } else if ys == 1 {
                    sy = t.value;
                }
                ys += 1;
            }
            b'R' => {
                if let Some(v) = t.value {
                    rotation = if units == Units::InchRadian {
                        (v as f64).to_degrees()
                    } else {
                        v as f64
                    };
                }
            }
            b'S' => {
                mask = t.value.and_then(|v| u8::try_from(v).ok());
                after_s = true;
            }
            b'L' if after_s => layers.extend(t.value.and_then(|v| u8::try_from(v).ok())),
            _ => {}
        }
    }
    let (x, y) = (x?, y?);
    let sx = sx.unwrap_or(0);
    Some(TestPoint {
        kind: code.parse().unwrap_or(0),
        net: Some(columns.field(3, 17).to_owned()),
        refdes: refdes.to_owned(),
        pin: pin.trim().to_owned(),
        midpoint,
        hole,
        access,
        position: Point::new(to_nm(x), to_nm(y)),
        size: (to_nm(sx), to_nm(sy.unwrap_or(sx))),
        rotation,
        mask,
        span: match layers[..] {
            [a, b] if a > 0 && b > 0 => Some((a.min(b), a.max(b))),
            _ => None,
        },
    })
}

/// Reads the layer, aperture and coordinates of a conductor or outline record (from column
/// 18 on) into `paths`. `first` is false for a continuation, which has no aperture. An
/// outline's aperture is display-only and some writers (Eagle) leave it out, so there the
/// first field is an aperture only when it is an unsigned, non-zero X alone. Returns the layer
/// (0 when absent) and the aperture width.
fn path_data(
    text: &str,
    first: bool,
    outline: bool,
    scale: f64,
    modal: &mut (i64, i64),
    paths: &mut Vec<Vec<Point>>,
) -> (u8, Coord) {
    let to_nm = |v: i64| to_coord(v as f64 * scale);
    let mut layer = 0;
    let mut width = 0;
    let mut need_aperture = first;
    let mut current: Vec<Point> = Vec::new();
    let (x, y) = (&mut modal.0, &mut modal.1);
    let mut chunk = String::new();
    let mut flush = |chunk: &mut String, new_path: bool, current: &mut Vec<Point>| {
        if !chunk.is_empty() {
            let t = tags(chunk);
            if let [
                Tag {
                    letter: b'L',
                    value: Some(v),
                },
            ] = t.as_slice()
            {
                layer = u8::try_from(*v).unwrap_or(u8::MAX);
            } else if need_aperture
                && t.iter().all(|t| matches!(t.letter, b'X' | b'Y'))
                && (!outline
                    || !chunk.contains(['+', '-'])
                        && matches!(t.as_slice(), [Tag { letter: b'X', value: Some(v) }] if *v > 0))
            {
                need_aperture = false;
                width = t
                    .iter()
                    .find(|t| t.letter == b'X')
                    .and_then(|t| t.value)
                    .map_or(0, to_nm);
            } else if t.iter().any(|t| matches!(t.letter, b'X' | b'Y')) {
                need_aperture = false;
                for t in &t {
                    match (t.letter, t.value) {
                        (b'X', Some(v)) => *x = v,
                        (b'Y', Some(v)) => *y = v,
                        _ => {}
                    }
                }
                current.push(Point::new(to_nm(*x), to_nm(*y)));
            }
            chunk.clear();
        }
        if new_path && !current.is_empty() {
            paths.push(std::mem::take(current));
        }
    };
    for c in text.chars() {
        match c {
            '*' => flush(&mut chunk, true, &mut current),
            c if c.is_whitespace() => flush(&mut chunk, false, &mut current),
            c => chunk.push(c),
        }
    }
    flush(&mut chunk, true, &mut current);
    (layer, width)
}
