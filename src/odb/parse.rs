//! Parsers for the text files of an ODB++ job: structured text (`matrix`, `stephdr`, `tools`,
//! `attrlist`, `misc/info`), feature files, `eda/data` and component files.
//!
//! Coordinates come out in nanometres. Feature files give coordinates in inches or millimetres
//! and symbol sizes in mils or micrometres; [`Units`] converts both.

use std::collections::BTreeMap;

use ecad_model::geometry::{Contour, Coord, PathSegment, Point, Polygon};

use crate::warning::{Warnings, point};

/// The unit system of one file.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum Units {
    /// Inches for coordinates, mils for symbol sizes.
    #[default]
    Inch,
    /// Millimetres for coordinates, micrometres for symbol sizes.
    Mm,
}

impl Units {
    /// Reads `INCH` or `MM` (any case).
    pub fn parse(text: &str) -> Option<Units> {
        match text.trim().to_ascii_uppercase().as_str() {
            "INCH" | "IN" | "I" => Some(Units::Inch),
            "MM" | "M" => Some(Units::Mm),
            _ => None,
        }
    }

    /// Nanometres per coordinate unit.
    pub fn coord_scale(self) -> f64 {
        match self {
            Units::Inch => 25_400_000.0,
            Units::Mm => 1_000_000.0,
        }
    }

    /// Nanometres per symbol size unit (mil or micrometre).
    pub fn symbol_scale(self) -> f64 {
        match self {
            Units::Inch => 25_400.0,
            Units::Mm => 1_000.0,
        }
    }

    /// A coordinate in nanometres.
    pub fn coord(self, v: f64) -> Coord {
        crate::warning::to_coord(v * self.coord_scale())
    }

    /// A point from two coordinates.
    pub fn point(self, x: f64, y: f64) -> Point {
        let s = self.coord_scale();
        point(x * s, y * s)
    }

    /// A symbol size in nanometres.
    pub fn size(self, v: f64) -> Coord {
        crate::warning::to_coord(v * self.symbol_scale())
    }
}

/// A named block of `KEY=VALUE` lines, such as `LAYER { ... }`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Block {
    /// Block keyword (`LAYER`, `STEP`, `TOOLS`, `STEP-REPEAT`).
    pub name: String,
    /// Fields in order, keys upper-cased.
    pub fields: Vec<(String, String)>,
}

impl Block {
    /// The value of a field (keys are compared upper-cased).
    pub fn get(&self, key: &str) -> Option<&str> {
        get(&self.fields, key)
    }
}

/// The value of `key` among `KEY=VALUE` fields.
pub fn get<'a>(fields: &'a [(String, String)], key: &str) -> Option<&'a str> {
    fields
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(key))
        .map(|(_, v)| v.as_str())
}

/// Reads structured text: top-level `KEY=VALUE` (or `key = value`) lines and `NAME { ... }`
/// blocks. Comments (`#`) and blank lines are skipped.
pub fn structured(text: &str) -> (Vec<(String, String)>, Vec<Block>) {
    let mut top = Vec::new();
    let mut blocks: Vec<Block> = Vec::new();
    let mut open = false;
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some(name) = line.strip_suffix('{') {
            blocks.push(Block {
                name: name.trim().to_ascii_uppercase(),
                fields: Vec::new(),
            });
            open = true;
            continue;
        }
        if line == "}" {
            open = false;
            continue;
        }
        let Some((k, v)) = line.split_once('=') else {
            continue;
        };
        let field = (k.trim().to_ascii_uppercase(), v.trim().to_owned());
        match blocks.last_mut() {
            Some(b) if open => b.fields.push(field),
            _ => top.push(field),
        }
    }
    (top, blocks)
}

/// Splits a record into whitespace-separated words, keeping single-quoted text (which may
/// hold spaces) as one word without its quotes.
pub fn words(line: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut rest = line.trim_start();
    while !rest.is_empty() {
        if let Some(body) = rest.strip_prefix('\'') {
            let end = body.find('\'').unwrap_or(body.len());
            out.push(&body[..end]);
            rest = body.get(end + 1..).unwrap_or("").trim_start();
        } else {
            let end = rest.find(char::is_whitespace).unwrap_or(rest.len());
            out.push(&rest[..end]);
            rest = rest[end..].trim_start();
        }
    }
    out
}

fn num(word: Option<&&str>) -> Option<f64> {
    word.and_then(|w| w.parse::<f64>().ok())
        .filter(|v| v.is_finite())
}

/// Attributes of a record: `(attribute index, value)`, plus its `ID`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Attrs {
    /// `@n` index and the raw value (an `&n` string index for text attributes, an option
    /// index, or a number); `None` for a set boolean.
    pub list: Vec<(usize, Option<String>)>,
    /// The record's `ID=` value.
    pub id: Option<String>,
}

impl Attrs {
    /// The value of attribute `index`, when set to a value.
    pub fn value(&self, index: usize) -> Option<&str> {
        self.list
            .iter()
            .find(|(i, _)| *i == index)
            .and_then(|(_, v)| v.as_deref())
    }
}

/// Splits a record at its first `;` outside single quotes into the words before it and its
/// attributes: a quoted value (a `PRP` value, the text of a `T` record) may hold `;`. A line
/// whose quotes do not close is split at its first `;`, as if it had none.
pub fn split_attrs(line: &str) -> (&str, Attrs) {
    let mut quoted = false;
    let mut split = None;
    for (i, b) in line.bytes().enumerate() {
        match b {
            b'\'' => quoted = !quoted,
            b';' if !quoted => {
                split = Some(i);
                break;
            }
            _ => {}
        }
    }
    let split = match split {
        Some(i) => Some(i),
        None if quoted => line.find(';'),
        None => None,
    };
    let Some((head, tail)) = split.map(|i| (&line[..i], &line[i + 1..])) else {
        return (line, Attrs::default());
    };
    let mut attrs = Attrs::default();
    for part in tail.split(';') {
        for item in part.split(',') {
            let item = item.trim();
            if item.is_empty() {
                continue;
            }
            if let Some(id) = item.strip_prefix("ID=") {
                attrs.id = Some(id.to_owned());
                continue;
            }
            let (k, v) = match item.split_once('=') {
                Some((k, v)) => (k, Some(v.trim().to_owned())),
                None => (item, None),
            };
            if let Ok(k) = k.trim().parse::<usize>() {
                attrs.list.push((k, v));
            }
        }
    }
    (head, attrs)
}

/// The orientation of a pad or text: degrees clockwise and a mirror about the Y axis applied
/// before turning.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Orient {
    /// Rotation, degrees clockwise.
    pub cw: f64,
    /// Mirrored in X (x becomes -x) before the rotation.
    pub mirror: bool,
}

impl Orient {
    /// Reads an orientation definition from `words`: a legacy code `0`..`7` (multiples of 90
    /// degrees, `4`..`7` mirrored), or `8 <angle>` / `9 <angle>` (any angle, `9` mirrored).
    /// Returns it and how many words it used.
    fn read(words: &[&str]) -> Option<(Orient, usize)> {
        let code: i64 = words.first()?.parse().ok()?;
        match code {
            0..=7 => Some((
                Orient {
                    cw: (code % 4) as f64 * 90.0,
                    mirror: code >= 4,
                },
                1,
            )),
            8 | 9 => {
                let angle: f64 = words.get(1)?.parse().ok().filter(|a: &f64| a.is_finite())?;
                Some((
                    Orient {
                        cw: angle,
                        mirror: code == 9,
                    },
                    2,
                ))
            }
            _ => None,
        }
    }

    /// Maps a point of a symbol's own frame to the board, around `at`.
    pub fn apply(self, at: Point, p: Point) -> Point {
        let p = if self.mirror {
            Point::new(-p.x, p.y)
        } else {
            p
        };
        at + p.rotated(Point::ZERO, -self.cw)
    }
}

/// A symbol named in a feature file's `$n` table.
#[derive(Debug, Clone, PartialEq)]
pub struct SymbolRef {
    /// Symbol name, lower-cased.
    pub name: String,
    /// Units of the sizes in its name: the file's units unless the entry says `I` or `M`.
    pub units: Units,
}

/// What one feature record draws.
#[derive(Debug, Clone, PartialEq)]
pub enum Kind {
    /// A line drawn with a round or square symbol.
    Line {
        /// Start.
        start: Point,
        /// End.
        end: Point,
        /// `$n` index.
        symbol: usize,
    },
    /// A flash of a symbol.
    Pad {
        /// Flash point.
        at: Point,
        /// `$n` index.
        symbol: usize,
        /// Resize factor of a resized standard symbol (`-1 <sym> <factor>`).
        resize: Option<f64>,
        /// Orientation.
        orient: Orient,
    },
    /// A circular arc drawn with a round or square symbol.
    Arc {
        /// Start.
        start: Point,
        /// End.
        end: Point,
        /// Center.
        center: Point,
        /// `$n` index.
        symbol: usize,
        /// Clockwise from start to end.
        cw: bool,
    },
    /// A text string.
    Text {
        /// Bottom-left of the text.
        at: Point,
        /// Orientation.
        orient: Orient,
        /// Character width.
        xsize: Coord,
        /// Character height.
        ysize: Coord,
        /// Line width factor (1 = the font's own line width).
        width_factor: f64,
        /// The text.
        text: String,
    },
    /// A barcode (not drawn).
    Barcode,
    /// A filled surface: islands with their holes.
    Surface(Vec<Polygon>),
    /// A record that could not be read; it still takes its index.
    Bad,
}

/// One feature record.
#[derive(Debug, Clone, PartialEq)]
pub struct Feature {
    /// What it draws.
    pub kind: Kind,
    /// Negative polarity: it erases.
    pub negative: bool,
    /// D-code; on drill layers, the tool number.
    pub dcode: i64,
    /// Attributes.
    pub attrs: Attrs,
}

/// A parsed feature file.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Features {
    /// The file's units.
    pub units: Units,
    /// `$n` symbols.
    pub symbols: BTreeMap<usize, SymbolRef>,
    /// `@n` attribute names, lower-cased.
    pub attr_names: BTreeMap<usize, String>,
    /// Features in file order; the index is what `eda/data` refers to.
    pub items: Vec<Feature>,
}

impl Features {
    /// The index of attribute `name` (lower-case, with its leading dot).
    pub fn attr_index(&self, name: &str) -> Option<usize> {
        self.attr_names
            .iter()
            .find(|(_, n)| *n == name)
            .map(|(&i, _)| i)
    }

    /// The option index of an option attribute.
    pub fn attr_option(&self, f: &Feature, name: &str) -> Option<usize> {
        f.attrs.value(self.attr_index(name)?)?.parse().ok()
    }
}

/// The units a file declares on a `UNITS=` or `U` line, if any.
pub fn declared_units(text: &str) -> Option<Units> {
    for line in text.lines().take(50) {
        let line = line.trim();
        if let Some(u) = line
            .strip_prefix("UNITS=")
            .or_else(|| line.strip_prefix("UNITS ="))
        {
            return Units::parse(u);
        }
        if let Some(u) = line.strip_prefix("U ") {
            return Units::parse(u);
        }
    }
    None
}

/// Builds a closed contour from `OB`/`OS`/`OC` records.
#[derive(Default)]
struct ContourBuilder {
    current: Option<(Contour, bool)>,
    polygons: Vec<Polygon>,
}

impl ContourBuilder {
    fn begin(&mut self, start: Point, hole: bool) {
        self.end();
        self.current = Some((
            Contour {
                start,
                segments: Vec::new(),
            },
            hole,
        ));
    }

    fn last(&self) -> Option<Point> {
        self.current
            .as_ref()
            .map(|(c, _)| c.segments.last().map_or(c.start, PathSegment::end))
    }

    fn line(&mut self, to: Point) {
        if let Some((c, _)) = &mut self.current {
            c.segments.push(PathSegment::Line { to });
        }
    }

    fn arc(&mut self, to: Point, center: Point, cw: bool) {
        let Some(from) = self.last() else {
            return;
        };
        let sweep = sweep(from, to, center, cw);
        if let Some((c, _)) = &mut self.current {
            c.segments.push(PathSegment::Arc { center, to, sweep });
        }
    }

    fn end(&mut self) {
        let Some((c, hole)) = self.current.take() else {
            return;
        };
        if c.segments.is_empty() {
            return;
        }
        match self.polygons.last_mut() {
            Some(p) if hole => p.holes.push(c),
            _ => self.polygons.push(Polygon::simple(c)),
        }
    }

    fn finish(mut self) -> Vec<Polygon> {
        self.end();
        self.polygons
    }
}

/// Signed sweep in degrees (positive counter-clockwise) of an arc from `from` to `to` around
/// `center`; equal end points make a full circle.
pub fn sweep(from: Point, to: Point, center: Point, cw: bool) -> f64 {
    let a0 = from.angle_from(center);
    let a1 = to.angle_from(center);
    let close = (from.x - to.x).abs() <= 1 && (from.y - to.y).abs() <= 1;
    if close {
        return if cw { -360.0 } else { 360.0 };
    }
    let ccw = (a1 - a0).rem_euclid(360.0);
    if cw { ccw - 360.0 } else { ccw }
}

/// Reads one `OB`/`OS`/`OC`/`OE` record into `b`; returns false for any other record.
fn contour_record(b: &mut ContourBuilder, w: &[&str], units: Units) -> bool {
    let p = |i: usize, j: usize| Some(units.point(num(w.get(i))?, num(w.get(j))?));
    match w.first().copied() {
        Some("OB") => {
            if let Some(start) = p(1, 2) {
                let hole = w.get(3).is_some_and(|h| h.eq_ignore_ascii_case("H"));
                b.begin(start, hole);
            }
        }
        Some("OS") => {
            if let Some(to) = p(1, 2) {
                b.line(to);
            }
        }
        Some("OC") => {
            if let (Some(to), Some(center)) = (p(1, 2), p(3, 4)) {
                let cw = w.get(5).is_some_and(|c| c.eq_ignore_ascii_case("Y"));
                b.arc(to, center, cw);
            }
        }
        Some("OE") => b.end(),
        _ => return false,
    }
    true
}

/// Reads a feature file. `default_units` applies when the file declares none.
pub fn features(text: &str, default_units: Units, warnings: &mut Warnings) -> Features {
    let mut out = Features {
        units: declared_units(text).unwrap_or(default_units),
        ..Features::default()
    };
    let units = out.units;
    let mut surface: Option<(Feature, ContourBuilder)> = None;
    for raw in text.lines() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some((_, b)) = &mut surface {
            let w = words(line);
            if w.first() == Some(&"SE") {
                let (mut f, b) = surface.take().expect("open surface");
                f.kind = Kind::Surface(b.finish());
                out.items.push(f);
                continue;
            }
            if contour_record(b, &w, units) {
                continue;
            }
            // A record without `SE`: close the surface and read the record normally.
            let (mut f, b) = surface.take().expect("open surface");
            f.kind = Kind::Surface(b.finish());
            out.items.push(f);
            warnings.warn("odb.features.unclosed-surface", "surface without SE");
        }
        let first = line.as_bytes()[0];
        match first {
            b'$' => {
                let w = words(&line[1..]);
                if w.len() >= 2 {
                    let units = match w.get(2) {
                        Some(&"I") => Units::Inch,
                        Some(&"M") => Units::Mm,
                        _ => units,
                    };
                    set_at(
                        &mut out.symbols,
                        w[0],
                        SymbolRef {
                            name: w[1].to_ascii_lowercase(),
                            units,
                        },
                    );
                }
                continue;
            }
            b'@' => {
                let w = words(&line[1..]);
                if w.len() >= 2 {
                    set_at(&mut out.attr_names, w[0], w[1].to_ascii_lowercase());
                }
                continue;
            }
            b'&' => {
                // The text of attributes, which no feature needs.
                continue;
            }
            _ => {}
        }
        let (head, attrs) = split_attrs(line);
        let w = words(head);
        let Some(&tag) = w.first() else {
            continue;
        };
        let mut feature = Feature {
            kind: Kind::Bad,
            negative: false,
            dcode: 0,
            attrs,
        };
        let polarity = |s: Option<&&str>| s.is_some_and(|p| p.eq_ignore_ascii_case("N"));
        let dcode = |s: Option<&&str>| s.and_then(|d| d.parse::<i64>().ok()).unwrap_or(0);
        let p = |i: usize, j: usize| Some(units.point(num(w.get(i))?, num(w.get(j))?));
        let sym = |i: usize| w.get(i).and_then(|s| s.parse::<usize>().ok());
        match tag {
            "L" => {
                if let (Some(start), Some(end), Some(symbol)) = (p(1, 2), p(3, 4), sym(5)) {
                    feature.kind = Kind::Line { start, end, symbol };
                }
                feature.negative = polarity(w.get(6));
                feature.dcode = dcode(w.get(7));
            }
            "P" => {
                let (symbol, resize, next) = if w.get(3) == Some(&"-1") {
                    (sym(4), num(w.get(5)), 6)
                } else {
                    (sym(3), None, 4)
                };
                feature.negative = polarity(w.get(next));
                feature.dcode = dcode(w.get(next + 1));
                let orient = Orient::read(w.get(next + 2..).unwrap_or(&[]))
                    .map_or(Orient::default(), |(o, _)| o);
                if let (Some(at), Some(symbol)) = (p(1, 2), symbol) {
                    feature.kind = Kind::Pad {
                        at,
                        symbol,
                        resize,
                        orient,
                    };
                }
            }
            "A" => {
                if let (Some(start), Some(end), Some(center), Some(symbol)) =
                    (p(1, 2), p(3, 4), p(5, 6), sym(7))
                {
                    feature.kind = Kind::Arc {
                        start,
                        end,
                        center,
                        symbol,
                        cw: w.get(10).is_some_and(|c| c.eq_ignore_ascii_case("Y")),
                    };
                }
                feature.negative = polarity(w.get(8));
                feature.dcode = dcode(w.get(9));
            }
            "T" => {
                feature.negative = polarity(w.get(4));
                if let (Some(at), Some((orient, used))) =
                    (p(1, 2), Orient::read(w.get(5..).unwrap_or(&[])))
                {
                    let k = 5 + used;
                    if let (Some(xs), Some(ys), Some(wf), Some(text)) = (
                        num(w.get(k)),
                        num(w.get(k + 1)),
                        num(w.get(k + 2)),
                        w.get(k + 3),
                    ) {
                        feature.kind = Kind::Text {
                            at,
                            orient,
                            xsize: units.coord(xs),
                            ysize: units.coord(ys),
                            width_factor: wf,
                            text: (*text).to_owned(),
                        };
                    }
                }
            }
            "B" => {
                feature.kind = Kind::Barcode;
            }
            "S" => {
                feature.negative = polarity(w.get(1));
                feature.dcode = dcode(w.get(2));
                surface = Some((feature, ContourBuilder::default()));
                continue;
            }
            "F" | "UNITS" | "U" | "ID" => continue,
            _ if line.starts_with("UNITS") || line.starts_with("ID=") => continue,
            _ => {
                let tag: String = tag.chars().take(40).collect();
                warnings.warn(
                    "odb.features.unknown-record",
                    format!("record `{tag}` is not a feature and is skipped"),
                );
                continue;
            }
        }
        if feature.kind == Kind::Bad {
            warnings.warn(
                "odb.features.bad-record",
                format!("a `{tag}` record could not be read"),
            );
        }
        out.items.push(feature);
    }
    if let Some((mut f, b)) = surface.take() {
        f.kind = Kind::Surface(b.finish());
        out.items.push(f);
        warnings.warn("odb.features.unclosed-surface", "surface without SE");
    }
    out
}

/// Stores `value` at the index written as `index`. Any index may be used in any order, so the
/// tables are maps: a gap in the numbering costs nothing.
fn set_at<T>(table: &mut BTreeMap<usize, T>, index: &str, value: T) {
    if let Ok(i) = index.parse() {
        table.insert(i, value);
    }
}

/// One `FID` reference of `eda/data`: a feature of a layer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Fid {
    /// `C` copper, `L` laminate, `H` hole.
    pub kind: u8,
    /// Index into [`Eda::layers`].
    pub layer: usize,
    /// Feature index in that layer's feature file.
    pub feature: usize,
}

/// What a subnet is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SubnetKind {
    /// The copper of one component pin.
    Toeprint {
        /// On the bottom side.
        bottom: bool,
        /// Component index in that side's component file.
        component: usize,
        /// Pin index in the component's package.
        pin: usize,
    },
    /// A via.
    Via,
    /// Traces.
    Trace,
    /// A plane (pour).
    Plane,
    /// Anything else.
    Other,
}

/// One subnet of an EDA net.
#[derive(Debug, Clone, PartialEq)]
pub struct Subnet {
    /// Kind.
    pub kind: SubnetKind,
    /// Features it is made of.
    pub fids: Vec<Fid>,
}

/// One net of `eda/data`.
#[derive(Debug, Clone, PartialEq)]
pub struct EdaNet {
    /// Net name; `$NONE$` is the no-net bucket.
    pub name: String,
    /// Subnets.
    pub subnets: Vec<Subnet>,
}

/// A pin of a package.
#[derive(Debug, Clone, PartialEq)]
pub struct PackagePin {
    /// Pin name (number).
    pub name: String,
    /// Centre in the package frame.
    pub center: Point,
}

/// A package (footprint) definition.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Package {
    /// Package name.
    pub name: String,
    /// Body outlines, in the package frame.
    pub outline: Vec<Contour>,
    /// Pins in order; component files refer to them by index.
    pub pins: Vec<PackagePin>,
}

/// The parsed `eda/data` file.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Eda {
    /// Layer names `FID` records refer to, lower-cased.
    pub layers: Vec<String>,
    /// Nets in order (component files refer to them by index).
    pub nets: Vec<EdaNet>,
    /// Packages in order.
    pub packages: Vec<Package>,
}

/// Reads an outline record of a package or pin (`RC`, `CR`, `SQ`, `CT` ... `CE`). Returns
/// true when the record was one.
fn outline_record(
    w: &[&str],
    units: Units,
    contour: &mut Option<ContourBuilder>,
    out: &mut Vec<Contour>,
) -> bool {
    let n = |i: usize| num(w.get(i));
    match w.first().copied() {
        Some("RC") => {
            if let (Some(x), Some(y), Some(wd), Some(h)) = (n(1), n(2), n(3), n(4)) {
                out.push(Contour::rect(units.point(x, y), units.point(x + wd, y + h)));
            }
        }
        Some("CR") => {
            if let (Some(x), Some(y), Some(r)) = (n(1), n(2), n(3)) {
                out.push(Contour::circle(units.point(x, y), units.coord(r)));
            }
        }
        Some("SQ") => {
            if let (Some(x), Some(y), Some(h)) = (n(1), n(2), n(3)) {
                out.push(Contour::rect(
                    units.point(x - h, y - h),
                    units.point(x + h, y + h),
                ));
            }
        }
        Some("CT") => *contour = Some(ContourBuilder::default()),
        Some("CE") => {
            if let Some(b) = contour.take() {
                out.extend(b.finish().into_iter().map(|p| p.outline));
            }
        }
        Some("OB" | "OS" | "OC" | "OE") => {
            if let Some(b) = contour {
                contour_record(b, w, units);
            }
        }
        _ => return false,
    }
    true
}

/// Reads `eda/data`.
pub fn eda(text: &str, default_units: Units) -> Eda {
    let units = declared_units(text).unwrap_or(default_units);
    let mut out = Eda::default();
    let mut in_pin = false;
    let mut contour: Option<ContourBuilder> = None;
    // Whether the last `SNT` record still owns the `FID` lines that follow. A record that
    // starts another section (`NET`, `PKG`, a feature group `FGR`, ...) ends it, so that the
    // features of a group that belongs to no net do not join the last net.
    let mut in_subnet = false;
    for raw in text.lines() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let (head, _attrs) = split_attrs(line);
        let w = words(head);
        let Some(&tag) = w.first() else {
            continue;
        };
        if !matches!(tag, "SNT" | "FID") {
            in_subnet = false;
        }
        match tag {
            "LYR" => out
                .layers
                .extend(w[1..].iter().map(|l| l.to_ascii_lowercase())),
            "NET" => {
                out.nets.push(EdaNet {
                    name: w.get(1).copied().unwrap_or("").to_owned(),
                    subnets: Vec::new(),
                });
                in_pin = false;
            }
            "SNT" => {
                let kind = match w.get(1).copied() {
                    Some("TOP") => {
                        let idx = |i: usize| w.get(i).and_then(|s| s.parse::<usize>().ok());
                        match (idx(3), idx(4)) {
                            (Some(component), Some(pin)) => SubnetKind::Toeprint {
                                bottom: w.get(2).is_some_and(|s| s.eq_ignore_ascii_case("B")),
                                component,
                                pin,
                            },
                            _ => SubnetKind::Other,
                        }
                    }
                    Some("VIA") => SubnetKind::Via,
                    Some("TRC") => SubnetKind::Trace,
                    Some("PLN") => SubnetKind::Plane,
                    _ => SubnetKind::Other,
                };
                if let Some(net) = out.nets.last_mut() {
                    net.subnets.push(Subnet {
                        kind,
                        fids: Vec::new(),
                    });
                    in_subnet = true;
                }
            }
            "FID" => {
                let idx = |i: usize| w.get(i).and_then(|s| s.parse::<usize>().ok());
                if in_subnet
                    && let (Some(k), Some(layer), Some(feature)) = (w.get(1), idx(2), idx(3))
                    && let Some(s) = out.nets.last_mut().and_then(|n| n.subnets.last_mut())
                {
                    s.fids.push(Fid {
                        kind: k.as_bytes().first().copied().unwrap_or(b'C'),
                        layer,
                        feature,
                    });
                }
            }
            "PKG" => {
                out.packages.push(Package {
                    name: w.get(1).copied().unwrap_or("").to_owned(),
                    ..Package::default()
                });
                in_pin = false;
                contour = None;
            }
            "PIN" => {
                in_pin = true;
                contour = None;
                if let (Some(pkg), Some(name), Some(x), Some(y)) = (
                    out.packages.last_mut(),
                    w.get(1),
                    num(w.get(3)),
                    num(w.get(4)),
                ) {
                    pkg.pins.push(PackagePin {
                        name: (*name).to_owned(),
                        center: units.point(x, y),
                    });
                }
            }
            _ => {
                if !in_pin && let Some(pkg) = out.packages.last_mut() {
                    outline_record(&w, units, &mut contour, &mut pkg.outline);
                }
            }
        }
    }
    out
}

/// A pin of a placed component (`TOP` record).
#[derive(Debug, Clone, PartialEq)]
pub struct Toeprint {
    /// Pin index in the package.
    pub pin: usize,
    /// Position on the board.
    pub at: Point,
    /// Net index in `eda/data`.
    pub net: Option<usize>,
    /// Pin name.
    pub name: String,
}

/// A placed component (`CMP` record).
#[derive(Debug, Clone, PartialEq)]
pub struct Comp {
    /// Package index in `eda/data`.
    pub package: Option<usize>,
    /// Placement point.
    pub at: Point,
    /// Rotation, degrees clockwise.
    pub rotation: f64,
    /// Mirror flag.
    pub mirror: bool,
    /// Reference designator.
    pub name: String,
    /// Part name (part number).
    pub part: String,
    /// `PRP` properties in order.
    pub properties: Vec<(String, String)>,
    /// Attributes, resolved to `(name, value)`.
    pub attributes: Vec<(String, Option<String>)>,
    /// `ID=` of the record.
    pub id: Option<String>,
    /// Pins.
    pub pins: Vec<Toeprint>,
    /// A `CMP` record that could not be read (no placement). It only holds its index, so
    /// that later components keep the numbers `eda/data` refers to them by; it is not placed.
    pub unreadable: bool,
}

/// Component attributes the reader uses that hold numbers, never `&n` string indices.
const NOT_TEXT_ATTRIBUTES: &[&str] = &[".comp_height"];

/// Reads a component file (`layers/comp_+_top/components`). Returns the components and the
/// file's units.
pub fn components(text: &str, default_units: Units) -> (Vec<Comp>, Units) {
    let units = declared_units(text).unwrap_or(default_units);
    let mut names: BTreeMap<usize, String> = BTreeMap::new();
    let mut strings: BTreeMap<usize, String> = BTreeMap::new();
    let mut out: Vec<Comp> = Vec::new();
    for raw in text.lines() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some(rest) = line.strip_prefix('@') {
            let w = words(rest);
            if w.len() >= 2 {
                set_at(&mut names, w[0], w[1].to_ascii_lowercase());
            }
            continue;
        }
        if let Some(rest) = line.strip_prefix('&') {
            if let Some((i, s)) = rest.split_once(char::is_whitespace) {
                set_at(&mut strings, i, s.trim().to_owned());
            }
            continue;
        }
        let (head, attrs) = split_attrs(line);
        let w = words(head);
        match w.first().copied() {
            Some("CMP") => {
                let n = |i: usize| num(w.get(i));
                let (Some(x), Some(y)) = (n(2), n(3)) else {
                    out.push(Comp {
                        package: None,
                        at: Point::ZERO,
                        rotation: 0.0,
                        mirror: false,
                        name: w.get(6).copied().unwrap_or("").to_owned(),
                        part: String::new(),
                        properties: Vec::new(),
                        attributes: Vec::new(),
                        id: attrs.id.clone(),
                        pins: Vec::new(),
                        unreadable: true,
                    });
                    continue;
                };
                out.push(Comp {
                    package: w.get(1).and_then(|s| s.parse().ok()),
                    at: units.point(x, y),
                    rotation: n(4).unwrap_or(0.0),
                    mirror: w.get(5).is_some_and(|m| m.eq_ignore_ascii_case("M")),
                    name: w.get(6).copied().unwrap_or("").to_owned(),
                    part: w.get(7).copied().unwrap_or("").to_owned(),
                    properties: Vec::new(),
                    attributes: attrs
                        .list
                        .iter()
                        .filter_map(|(i, v)| Some((names.get(i)?.clone(), v.clone())))
                        .collect(),
                    id: attrs.id.clone(),
                    pins: Vec::new(),
                    unreadable: false,
                });
            }
            Some("PRP") => {
                if let (Some(c), Some(k)) = (out.last_mut(), w.get(1)) {
                    c.properties
                        .push(((*k).to_owned(), w.get(2).copied().unwrap_or("").to_owned()));
                }
            }
            Some("TOP") => {
                let n = |i: usize| num(w.get(i));
                if let (Some(c), Some(pin), Some(x), Some(y)) = (
                    out.last_mut(),
                    w.get(1).and_then(|s| s.parse::<usize>().ok()),
                    n(2),
                    n(3),
                ) {
                    c.pins.push(Toeprint {
                        pin,
                        at: units.point(x, y),
                        net: w.get(6).and_then(|s| s.parse().ok()),
                        name: w.get(8).copied().unwrap_or("").to_owned(),
                    });
                }
            }
            _ => {}
        }
    }
    // Text attribute values are `&n` indices; numeric and option attributes are written as
    // numbers, which must not be taken for string indices.
    for c in &mut out {
        for (name, v) in &mut c.attributes {
            if NOT_TEXT_ATTRIBUTES.contains(&name.as_str()) {
                continue;
            }
            if let Some(s) = v.as_deref().and_then(|s| s.parse::<usize>().ok())
                && let Some(text) = strings.get(&s)
            {
                *v = Some(text.clone());
            }
        }
    }
    (out, units)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn structured_text_has_blocks_and_fields() {
        let (top, blocks) = structured(
            "UNITS=INCH\nSTEP {\n  COL=1\n  NAME=PCB\n}\n\nLAYER {\n ROW=1\n NAME=TOP\n}\n",
        );
        assert_eq!(get(&top, "units"), Some("INCH"));
        assert_eq!(blocks.len(), 2);
        assert_eq!(blocks[1].get("NAME"), Some("TOP"));
    }

    #[test]
    fn feature_records() {
        let text = "UNITS=MM\n$0 r100\n$1 rect200x100 I\n@0 .smd\n&0 hello\nF 4\n\
            L 0 0 1 0 0 P 0;0;ID=5\n\
            P 1 2 1 N 3 8 30.5;0=0\n\
            A 1 0 -1 0 0 0 0 P 0 N\n\
            S P 0\nOB 0 0 I\nOS 1 0\nOS 1 1\nOE\nOB 0.2 0.2 H\nOS 0.4 0.2\nOS 0.4 0.4\nOE\nSE\n";
        let mut w = Warnings::default();
        let f = features(text, Units::Inch, &mut w);
        let w = w.into_vec();
        assert!(w.is_empty(), "{w:?}");
        assert_eq!(f.units, Units::Mm);
        assert_eq!(f.symbols[&1].units, Units::Inch);
        assert_eq!(f.items.len(), 4);
        assert_eq!(f.items[0].attrs.id.as_deref(), Some("5"));
        assert_eq!(
            f.items[1].kind,
            Kind::Pad {
                at: Point::new(1_000_000, 2_000_000),
                symbol: 1,
                resize: None,
                orient: Orient {
                    cw: 30.5,
                    mirror: false
                }
            }
        );
        assert!(f.items[1].negative);
        assert_eq!(f.items[1].dcode, 3);
        let Kind::Arc { cw, .. } = f.items[2].kind else {
            panic!()
        };
        assert!(!cw);
        let Kind::Surface(polys) = &f.items[3].kind else {
            panic!()
        };
        assert_eq!(polys.len(), 1);
        assert_eq!(polys[0].holes.len(), 1);
    }

    /// G7-2: a high table number holds one entry, not the gap before it.
    #[test]
    fn a_far_table_index_does_not_allocate_the_gap() {
        let mut w = Warnings::default();
        let f = features(
            "$0 r10\n$5 r50\n$2 r20\n$1000000 r10\n@1000000 .drill\nP 0 0 5 P 0 0;1000000=2\n",
            Units::Mm,
            &mut w,
        );
        assert_eq!((f.symbols.len(), f.attr_names.len()), (4, 1));
        assert_eq!(f.symbols[&2].name, "r20");
        assert_eq!(f.symbols[&5].name, "r50");
        assert_eq!(f.symbols[&1_000_000].name, "r10");
        assert_eq!(f.attr_option(&f.items[0], ".drill"), Some(2));
        let (comps, _) = components(
            "@900000 .part\n&800000 text\nCMP 0 1 1 0 N U1 P1 ;900000=800000\n",
            Units::Mm,
        );
        assert_eq!(
            comps[0].attributes,
            [(".part".to_owned(), Some("text".to_owned()))]
        );
    }

    #[test]
    fn sweeps_follow_direction() {
        let c = Point::ZERO;
        let a = Point::new(10, 0);
        let b = Point::new(0, 10);
        assert!((sweep(a, b, c, false) - 90.0).abs() < 1e-9);
        assert!((sweep(a, b, c, true) + 270.0).abs() < 1e-9);
        assert!((sweep(a, a, c, true) + 360.0).abs() < 1e-9);
    }

    /// O6-2: a `;` inside quotes belongs to the text; the attributes start at the first one
    /// outside.
    #[test]
    fn prp_values_and_text_keep_semicolons() {
        let mut w = Warnings::default();
        let f = features(
            "UNITS=MM\n@0 .a\n@1 .b\nT 1 2 standard P 0 2 2 1 'A;B' 1;0=1,1\n",
            Units::Mm,
            &mut w,
        );
        let w = w.into_vec();
        assert!(w.is_empty(), "{w:?}");
        let Kind::Text { text, .. } = &f.items[0].kind else {
            panic!("{:?}", f.items)
        };
        assert_eq!(text, "A;B");
        assert_eq!(
            f.items[0].attrs.list,
            vec![(0, Some("1".to_owned())), (1, None)]
        );
        let (comps, _) = components(
            "UNITS=MM\nCMP 0 1 1 0 N U1 P1 ;;ID=4\nPRP VALUE 'RES; 10K; 1%'\n",
            Units::Mm,
        );
        assert_eq!(comps[0].id.as_deref(), Some("4"));
        assert_eq!(
            comps[0].properties[0],
            ("VALUE".to_owned(), "RES; 10K; 1%".to_owned())
        );
        // An unclosed quote: split at the first `;` as before.
        assert_eq!(split_attrs("PRP X 'a;0=1").0, "PRP X 'a");
    }

    #[test]
    fn quoted_words_keep_spaces() {
        assert_eq!(
            words("PRP Value '10 k' 1"),
            vec!["PRP", "Value", "10 k", "1"]
        );
    }
}
