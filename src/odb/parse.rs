//! Parsers for the text files of an ODB++ job: structured text (`matrix`, `stephdr`, `tools`,
//! `attrlist`, `misc/info`), feature files, `eda/data` and component files.
//!
//! Coordinates come out in nanometres. Feature files give coordinates in inches or millimetres
//! and symbol sizes in mils or micrometres; [`Units`] converts both.

use std::collections::BTreeMap;

use ecad_model::geometry::{
    BBox, Contour, Coord, NM_PER_MIL, NM_PER_MM, PathSegment, Point, Polygon, signed_area,
};

use super::{COMPONENT_RECORDS, FEATURE_RECORDS, Quota};
use crate::warning::{NM_PER_INCH, Warnings, finite, point};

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
            Units::Inch => NM_PER_INCH,
            Units::Mm => NM_PER_MM,
        }
    }

    /// Nanometres per symbol size unit (mil or micrometre).
    pub fn symbol_scale(self) -> f64 {
        match self {
            Units::Inch => NM_PER_MIL,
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
pub fn structured(text: &str, quota: &Quota) -> (Vec<(String, String)>, Vec<Block>) {
    let mut top = Vec::new();
    let mut blocks: Vec<Block> = Vec::new();
    let mut open = false;
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if !quota.records(1) {
            break;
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

/// Most words of one record that are kept: no record but `LYR` uses more than a dozen.
const MAX_WORDS: usize = 32;

/// Where a quoted text ends in `body`, the line after its opening quote. A quote closes the
/// text when white space, a `;` or the end of the line follows it, so `'DON'T'` is one text.
/// Without such a quote the first one closes it.
fn closing_quote(body: &str) -> Option<usize> {
    let b = body.as_bytes();
    let closes = |i: usize| {
        b.get(i + 1)
            .is_none_or(|c| c.is_ascii_whitespace() || *c == b';')
    };
    (0..b.len())
        .find(|&i| b[i] == b'\'' && closes(i))
        .or_else(|| body.find('\''))
}

/// The whitespace-separated words of a record. Single-quoted text (which may hold spaces) is
/// one word, without its quotes.
fn word_iter(line: &str) -> impl Iterator<Item = &str> {
    let mut rest = line.trim_start();
    std::iter::from_fn(move || {
        if rest.is_empty() {
            return None;
        }
        let word;
        if let Some(body) = rest.strip_prefix('\'') {
            let end = closing_quote(body).unwrap_or(body.len());
            word = &body[..end];
            rest = body.get(end + 1..).unwrap_or("").trim_start();
        } else {
            let end = rest.find(char::is_whitespace).unwrap_or(rest.len());
            word = &rest[..end];
            rest = rest[end..].trim_start();
        }
        Some(word)
    })
}

/// The first [`MAX_WORDS`] words of a record (see [`word_iter`]).
pub fn words(line: &str) -> Vec<&str> {
    word_iter(line).take(MAX_WORDS).collect()
}

fn num(word: Option<&&str>) -> Option<f64> {
    finite(word?)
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

    /// Whether the yes-or-no attribute `index` is set. It is written without a value.
    pub fn is_set(&self, index: usize) -> bool {
        let no = |v: &str| matches!(v.to_ascii_lowercase().as_str(), "0" | "no" | "false");
        let mut found = self.list.iter().filter(|(i, _)| *i == index);
        found.any(|(_, v)| !v.as_deref().is_some_and(no))
    }
}

/// Splits a record at its first `;` outside single quotes: a quoted value (a `PRP` value, the
/// text of a `T` record) may hold `;`. A line whose quotes do not close is split at its first
/// `;`, as if it had none.
fn split_tail(line: &str) -> Option<(&str, &str)> {
    let b = line.as_bytes();
    let mut i = 0;
    let mut word_start = true;
    while let Some(&c) = b.get(i) {
        match c {
            b';' => return Some((&line[..i], &line[i + 1..])),
            b'\'' if word_start => match closing_quote(&line[i + 1..]) {
                Some(end) => i += end + 1,
                None => return line.split_once(';'),
            },
            _ => {}
        }
        word_start = c.is_ascii_whitespace();
        i += 1;
    }
    None
}

/// Splits a record into the words before its attributes and the attributes (see
/// [`split_tail`]).
pub fn split_attrs<'a>(line: &'a str, quota: &Quota) -> (&'a str, Attrs) {
    let Some((head, tail)) = split_tail(line) else {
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
                if !quota.records(1) {
                    return (head, attrs);
                }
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
    /// A turn clockwise with a mirror after it, as files write it. A turn before the mirror is the opposite one after it.
    fn turned(cw: f64, mirror: bool) -> Self {
        Self {
            cw: if mirror { -cw } else { cw },
            mirror,
        }
    }

    /// Reads an orientation definition from `words`: a legacy code `0`..`7` (multiples of 90
    /// degrees, `4`..`7` mirrored), or `8 <angle>` / `9 <angle>` (any angle, `9` mirrored).
    /// Returns it and how many words it used.
    fn read(words: &[&str]) -> Option<(Orient, usize)> {
        let code: i64 = words.first()?.parse().ok()?;
        match code {
            0..=7 => Some((Self::turned((code % 4) as f64 * 90.0, code >= 4), 1)),
            8 | 9 => {
                let angle: f64 = words.get(1)?.parse().ok().filter(|a: &f64| a.is_finite())?;
                Some((Self::turned(angle, code == 9), 2))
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
}

/// The value of a `UNITS=MM`, `UNITS MM` or `U MM` line, in any case of letters.
fn units_line(line: &str) -> Option<&str> {
    let separator = |c: char| c == '=' || c.is_whitespace();
    let end = line.find(separator)?;
    let (key, value) = line.split_at(end);
    (key.eq_ignore_ascii_case("UNITS") || key.eq_ignore_ascii_case("U"))
        .then(|| value.trim_matches(separator))
}

/// The units a file declares before its first record with a coordinate, if any.
pub fn declared_units(text: &str) -> Option<Units> {
    for line in text.lines() {
        let line = line.trim();
        if let Some(u) = units_line(line) {
            return Units::parse(u);
        }
        let tag = line.split(char::is_whitespace).next();
        if matches!(
            tag,
            Some("L" | "P" | "A" | "T" | "B" | "S" | "CMP" | "TOP" | "NET" | "SNT" | "PKG" | "PIN")
        ) {
            return None;
        }
    }
    None
}

/// How far from an outline a point is still taken to lie on it (nm). Arcs are flattened to
/// half of this.
const ON_OUTLINE: f64 = 2_000.0;
/// Work units (see [`Quota::work`]) of each vertex kept for point tests: it also takes memory.
const VERTEX_WORK: usize = 16;

/// An island outline prepared for point tests: its edges by horizontal strip, so that a test
/// looks at a few edges however many the outline has.
struct Island {
    bbox: BBox,
    area: f64,
    points: Vec<Point>,
    /// Height of a strip.
    height: Coord,
    /// The edges (by their first vertex) that reach into each strip.
    strips: Vec<Vec<u32>>,
}

impl Island {
    /// `None` when the work is spent.
    fn new(outline: &Contour, quota: &Quota) -> Option<Self> {
        let mut points = outline.flatten(ON_OUTLINE / 2.0);
        if !quota.work(points.len().saturating_mul(VERTEX_WORK)) {
            return None;
        }
        points.shrink_to_fit();
        let mut bbox = BBox::EMPTY;
        for &p in &points {
            bbox.include(p);
        }
        let n = points.len();
        let mut island = Self {
            area: signed_area(&points).abs(),
            points,
            height: 1,
            strips: Vec::new(),
            bbox,
        };
        // An edge can cross every strip, so take fewer strips when edges repeat too often.
        let mut count = (n / 4).max(1);
        loop {
            island.height = bbox.height() / count as Coord + 1;
            island.strips = vec![Vec::new(); count];
            let total: usize = (0..n).map(|i| island.reach(i).count()).sum();
            if count == 1 || total <= n.saturating_mul(8) {
                break;
            }
            count /= 2;
        }
        for i in 0..n {
            for k in island.reach(i) {
                island.strips[k].push(u32::try_from(i).ok()?);
            }
        }
        Some(island)
    }

    fn edge(&self, i: usize) -> (Point, Point) {
        let next = if i + 1 == self.points.len() { 0 } else { i + 1 };
        (self.points[i], self.points[next])
    }

    fn strip(&self, y: Coord) -> usize {
        let k = (y - self.bbox.min.y).max(0) / self.height;
        usize::try_from(k)
            .unwrap_or(0)
            .min(self.strips.len().saturating_sub(1))
    }

    /// The strips edge `i` reaches into.
    fn reach(&self, i: usize) -> std::ops::RangeInclusive<usize> {
        let (a, b) = self.edge(i);
        let margin = ON_OUTLINE as Coord;
        self.strip(a.y.min(b.y) - margin)..=self.strip(a.y.max(b.y) + margin)
    }

    /// Whether `p` is inside; `None` when it lies on the outline.
    fn inside(&self, p: Point, quota: &Quota) -> Option<bool> {
        let b = &self.bbox;
        if p.x < b.min.x || p.x > b.max.x || p.y < b.min.y || p.y > b.max.y {
            return Some(false);
        }
        let edges = self.strips.get(self.strip(p.y))?;
        quota.work(edges.len());
        let mut inside = false;
        for &i in edges {
            let (a, b) = self.edge(i as usize);
            let (dx, dy) = ((b.x - a.x) as f64, (b.y - a.y) as f64);
            let (px, py) = ((p.x - a.x) as f64, (p.y - a.y) as f64);
            let length = dx * dx + dy * dy;
            let t = if length > 0.0 {
                ((px * dx + py * dy) / length).clamp(0.0, 1.0)
            } else {
                0.0
            };
            if (px - t * dx).hypot(py - t * dy) <= ON_OUTLINE {
                return None;
            }
            if (a.y > p.y) != (b.y > p.y) && px < dx * py / dy {
                inside = !inside;
            }
        }
        Some(inside)
    }

    /// Whether the island contains `hole`: the first point of the hole (corners and middles
    /// of its segments) that is not on the outline tells. A hole that follows the outline
    /// all the way is in it.
    fn contains(&self, hole: &Contour, quota: &Quota) -> bool {
        let mut from = hole.start;
        for s in &hole.segments {
            let middle = match s {
                PathSegment::Arc { center, sweep, .. } => from.rotated(*center, sweep / 2.0),
                PathSegment::Line { to } => {
                    Point::new(i64::midpoint(from.x, to.x), i64::midpoint(from.y, to.y))
                }
            };
            for p in [from, middle] {
                if let Some(inside) = self.inside(p, quota) {
                    return inside;
                }
            }
            from = s.end();
            if quota.tired() {
                return false;
            }
        }
        true
    }
}

/// Builds closed contours from `OB`/`OS`/`OC` records.
#[derive(Default)]
struct ContourBuilder {
    current: Option<(Contour, bool)>,
    polygons: Vec<Polygon>,
    /// The first islands of `polygons`, prepared for point tests once a hole asks for them.
    islands: Vec<Option<Island>>,
    /// Records that could not be read, and holes without an island.
    bad: usize,
}

impl ContourBuilder {
    fn begin(&mut self, start: Point, hole: bool, quota: &Quota) {
        self.end(quota);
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

    fn end(&mut self, quota: &Quota) {
        let Some((c, hole)) = self.current.take() else {
            return;
        };
        if c.segments.is_empty() {
            return;
        }
        if !hole {
            self.polygons.push(Polygon::simple(c));
            return;
        }
        let at = self.island_of(&c, quota);
        match self.polygons.get_mut(at) {
            Some(p) => p.holes.push(c),
            None => self.bad += 1,
        }
    }

    /// The island a hole belongs to. Islands only come before their own holes, so all islands
    /// can come first: it is the innermost earlier one that contains the hole, or the last
    /// one when none does.
    fn island_of(&mut self, hole: &Contour, quota: &Quota) -> usize {
        let last = self.polygons.len().saturating_sub(1);
        if last == 0 || quota.tired() {
            return last;
        }
        let bbox = hole.bbox();
        if self.contains(last, &bbox, hole, quota) {
            return last;
        }
        let mut best: Option<(f64, usize)> = None;
        for i in 0..last {
            if self.contains(i, &bbox, hole, quota)
                && let Some(Some(island)) = self.islands.get(i)
                && best.is_none_or(|(area, _)| island.area <= area)
            {
                best = Some((island.area, i));
            }
            if quota.tired() {
                return last;
            }
        }
        best.map_or(last, |(_, i)| i)
    }

    fn contains(&mut self, i: usize, bbox: &BBox, hole: &Contour, quota: &Quota) -> bool {
        while self.islands.len() <= i {
            let outline = &self.polygons[self.islands.len()].outline;
            self.islands.push(Island::new(outline, quota));
        }
        quota.work(1);
        self.islands[i].as_ref().is_some_and(|island| {
            let b = &island.bbox;
            let meets = bbox.min.x <= b.max.x
                && bbox.max.x >= b.min.x
                && bbox.min.y <= b.max.y
                && bbox.max.y >= b.min.y;
            meets && island.contains(hole, quota)
        })
    }

    /// The islands with their holes. Records that were left out give one warning.
    fn finish(mut self, quota: &Quota, warnings: &mut Warnings) -> Vec<Polygon> {
        self.end(quota);
        warnings.warn_repeated(
            "odb.features.bad-record",
            "a contour record could not be read, or a hole has no island before it",
            self.bad,
        );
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

/// Reads one `OB`/`OS`/`OC`/`OE` record into `b`; returns false for any other record. A record
/// that cannot be read is counted; what the contour has without it is kept.
fn contour_record(b: &mut ContourBuilder, w: &[&str], units: Units, quota: &Quota) -> bool {
    let p = |i: usize, j: usize| Some(units.point(num(w.get(i))?, num(w.get(j))?));
    match w.first().copied() {
        Some("OB") => {
            if let Some(start) = p(1, 2) {
                let hole = w.get(3).is_some_and(|h| h.eq_ignore_ascii_case("H"));
                b.begin(start, hole, quota);
            } else {
                // Its segments have no start and must not join the contour before it.
                b.end(quota);
                b.bad += 1;
            }
        }
        Some("OS") => {
            if let Some(to) = p(1, 2) {
                b.line(to);
            } else {
                b.bad += 1;
            }
        }
        Some("OC") => {
            if let (Some(to), Some(center)) = (p(1, 2), p(3, 4)) {
                let cw = w.get(5).is_some_and(|c| c.eq_ignore_ascii_case("Y"));
                b.arc(to, center, cw);
            } else {
                b.bad += 1;
            }
        }
        Some("OE") => b.end(quota),
        _ => return false,
    }
    true
}

/// Reads a feature file. `default_units` applies when the file declares none.
/// Reading stops when the records of the job are spent.
pub fn features(
    text: &str,
    default_units: Units,
    quota: &Quota,
    warnings: &mut Warnings,
) -> Features {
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
        if !quota.records(1) {
            break;
        }
        if let Some((_, b)) = &mut surface {
            let w = words(line);
            if w.first() == Some(&"SE") {
                let (mut f, b) = surface.take().expect("open surface");
                f.kind = Kind::Surface(b.finish(quota, warnings));
                out.items.push(f);
                continue;
            }
            if contour_record(b, &w, units, quota) {
                continue;
            }
            // A record without `SE`: close the surface and read the record normally.
            let (mut f, b) = surface.take().expect("open surface");
            f.kind = Kind::Surface(b.finish(quota, warnings));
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
        if matches!(word_iter(line).next(), Some("L" | "P" | "A" | "T" | "B"))
            && !quota.records(FEATURE_RECORDS - 1)
        {
            break;
        }
        let (head, attrs) = split_attrs(line, quota);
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
                let orientation = w.get(next + 2..).unwrap_or(&[]);
                let orient = Orient::read(orientation).map(|(o, _)| o);
                if orient.is_none() && !orientation.is_empty() {
                    warnings.warn(
                        "odb.features.bad-record",
                        "the orientation of a pad could not be read; the pad is not turned",
                    );
                }
                let orient = orient.unwrap_or_default();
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
                        num(w.get(k + 2)).filter(|f| *f >= 0.0),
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
            _ if units_line(line).is_some()
                || line.starts_with("UNITS")
                || line.starts_with("ID=") =>
            {
                continue;
            }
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
        f.kind = Kind::Surface(b.finish(quota, warnings));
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
    /// How it is mounted.
    pub mount: Option<Mount>,
}

/// The mount type of a package pin.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mount {
    /// `S` and `D`: on the surface.
    Surface,
    /// `T` and `R`: a lead in a hole.
    Through,
    /// `P`: pressed into a hole.
    PressFit,
    /// `H`: a hole without a lead.
    Hole,
}

impl Mount {
    fn read(word: &str) -> Option<Self> {
        Some(match word {
            "S" | "D" => Self::Surface,
            "T" | "R" => Self::Through,
            "P" => Self::PressFit,
            "H" => Self::Hole,
            _ => return None,
        })
    }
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
    quota: &Quota,
    warnings: &mut Warnings,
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
                out.extend(b.finish(quota, warnings).into_iter().map(|p| p.outline));
            }
        }
        Some("OB" | "OS" | "OC" | "OE") => {
            if let Some(b) = contour {
                contour_record(b, w, units, quota);
            }
        }
        _ => return false,
    }
    true
}

/// Reads `eda/data`.
pub fn eda(text: &str, default_units: Units, quota: &Quota, warnings: &mut Warnings) -> Eda {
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
        if !quota.records(1) {
            break;
        }
        let head = split_tail(line).map_or(line, |(head, _)| head);
        let w = words(head);
        let Some(&tag) = w.first() else {
            continue;
        };
        if !matches!(tag, "SNT" | "FID") {
            in_subnet = false;
        }
        match tag {
            "LYR" => out.layers.extend(
                word_iter(head)
                    .skip(1)
                    .take_while(|_| quota.records(1))
                    .map(str::to_ascii_lowercase),
            ),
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
                        mount: w.get(7).and_then(|m| Mount::read(m)),
                    });
                }
            }
            _ => {
                if !in_pin && let Some(pkg) = out.packages.last_mut() {
                    outline_record(&w, units, &mut contour, &mut pkg.outline, quota, warnings);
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

/// Component attributes the reader uses that hold numbers or yes and no, never `&n` string
/// indices.
const NOT_TEXT_ATTRIBUTES: &[&str] = &[".comp_height", ".no_pop"];

/// Reads a component file (`layers/comp_+_top/components`). Returns the components and the
/// file's units.
pub fn components(text: &str, default_units: Units, quota: &Quota) -> (Vec<Comp>, Units) {
    let units = declared_units(text).unwrap_or(default_units);
    let mut names: BTreeMap<usize, String> = BTreeMap::new();
    let mut strings: BTreeMap<usize, String> = BTreeMap::new();
    let mut out: Vec<Comp> = Vec::new();
    for raw in text.lines() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if !quota.records(1) {
            break;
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
        let (head, attrs) = split_attrs(line, quota);
        let w = words(head);
        match w.first().copied() {
            Some("CMP") => {
                if !quota.records(COMPONENT_RECORDS - 1) {
                    break;
                }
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
                        id: attrs.id,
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
                        .filter_map(|(i, v)| Some((quota.copy(names.get(i)?)?, v.clone())))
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
                *v = quota.copy(text);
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
            &Quota::default(),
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
        let f = features(text, Units::Inch, &Quota::default(), &mut w);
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
            &Quota::default(),
            &mut w,
        );
        assert_eq!((f.symbols.len(), f.attr_names.len()), (4, 1));
        assert_eq!(f.symbols[&2].name, "r20");
        assert_eq!(f.symbols[&5].name, "r50");
        assert_eq!(f.symbols[&1_000_000].name, "r10");
        let drill = f.attr_index(".drill").unwrap();
        assert_eq!(f.items[0].attrs.value(drill), Some("2"));
        let (comps, _) = components(
            "@900000 .part\n&800000 text\nCMP 0 1 1 0 N U1 P1 ;900000=800000\n",
            Units::Mm,
            &Quota::default(),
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
            &Quota::default(),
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
            &Quota::default(),
        );
        assert_eq!(comps[0].id.as_deref(), Some("4"));
        assert_eq!(
            comps[0].properties[0],
            ("VALUE".to_owned(), "RES; 10K; 1%".to_owned())
        );
        // An unclosed quote: split at the first `;` as before.
        assert_eq!(split_attrs("PRP X 'a;0=1", &Quota::default()).0, "PRP X 'a");
    }

    /// GO8-16
    #[test]
    fn a_quote_inside_a_text_does_not_close_it() {
        assert_eq!(words("T 'DON'T TOUCH' 1"), ["T", "DON'T TOUCH", "1"]);
        assert_eq!(words("T ''' 1"), ["T", "'", "1"]);
        assert_eq!(words("T '' 1"), ["T", "", "1"]);
        assert_eq!(words("T 'a'1"), ["T", "a", "1"]);
        let head = |line| split_attrs(line, &Quota::default()).0;
        assert_eq!(head("T 'DON'T; STOP' 1;0=1"), "T 'DON'T; STOP' 1");
        assert_eq!(head("PRP X 'A;B';0=1"), "PRP X 'A;B'");
        assert_eq!(head("CMP O'NEIL X;0='a'"), "CMP O'NEIL X");
    }

    /// GO8-4
    #[test]
    fn units_are_found_in_any_spelling_before_the_first_record() {
        for line in ["UNITS=MM", "Units = mm", "UNITS  =MM", "U\tMM", "u mm"] {
            let text = format!("{}{line}\n$0 r1\nP 0 0 0 P 0 0\n", "# text\n\n".repeat(60));
            assert_eq!(declared_units(&text), Some(Units::Mm), "{line}");
            let mut w = Warnings::default();
            features(&text, Units::Inch, &Quota::default(), &mut w);
            let w = w.into_vec();
            assert!(w.is_empty(), "{line}: {w:?}");
        }
        assert_eq!(declared_units("P 0 0 0 P 0 0\nUNITS=MM\n"), None);
    }

    /// GO8-2: the point tests stay cheap on an outline of many edges, and end with the quota.
    #[test]
    fn finding_the_island_of_a_hole_is_bounded() {
        use std::fmt::Write as _;
        let mut text = "UNITS=MM\nS P 0\n".to_owned();
        // A comb of 4 000 edges, a second island, then 2 000 holes of the comb.
        text += "OB 0 0 I\nOS 0 10\n";
        for k in 0..2_000 {
            let x = f64::from(k) * 0.1;
            write!(text, "OS {x} 10\nOS {} 11\n", x + 0.05).unwrap();
        }
        text += "OS 200 0\nOS 0 0\nOE\nOB 300 0 I\nOS 300 9\nOS 309 9\nOS 300 0\nOE\n";
        for k in 0..2_000 {
            let x = f64::from(k) * 0.09 + 1.0;
            let y = x + 0.05;
            write!(text, "OB {x} 1 H\nOS {y} 1\nOS {y} 2\nOS {x} 1\nOE\n").unwrap();
        }
        text += "SE\n";
        let holes = |quota: &Quota| {
            let mut w = Warnings::default();
            let f = features(&text, Units::Inch, quota, &mut w);
            let Kind::Surface(p) = &f.items[0].kind else {
                panic!()
            };
            p.iter().map(|p| p.holes.len()).collect::<Vec<_>>()
        };
        let quota = Quota::new(100_000, 1_000_000);
        assert_eq!(holes(&quota), [2_000, 0]);
        assert!(!quota.tired());
        let quota = Quota::new(100_000, 1_000);
        assert_eq!(holes(&quota), [0, 2_000]);
        assert!(quota.tired());
    }

    #[test]
    fn quoted_words_keep_spaces() {
        assert_eq!(
            words("PRP Value '10 k' 1"),
            vec!["PRP", "Value", "10 k", "1"]
        );
    }
}
