//! The commands of one RS-274X image: apertures, polarity, attributes and coordinates.

use std::collections::HashMap;
use std::fmt::Write as _;

use ecad_model::Board;
use ecad_model::board::{ComponentId, NetId};
use ecad_model::geometry::{Contour, Coord, PathSegment, Point, Polygon};

use super::aperture::{self, Aperture};
use super::outline::{edges, with_cut_ins, with_holes_apart};
use super::{Format, TOLERANCE, Unit, WriteError, escape};

/// What an object is, for its attributes.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub(super) struct Tag<'a> {
    /// The aperture function (`.AperFunction`).
    pub(super) function: Option<&'static str>,
    pub(super) net: Option<NetId>,
    pub(super) component: Option<ComponentId>,
    /// The number of a pad of the component.
    pub(super) pad: Option<&'a str>,
}

/// An image that grows object by object.
pub(super) struct Plot<'a> {
    board: &'a Board,
    format: Format,
    body: String,
    /// Apertures with their function, in the order of their numbers.
    apertures: Vec<(Aperture, Option<&'static str>)>,
    numbers: HashMap<(Aperture, Option<&'static str>), usize>,
    current: Option<usize>,
    clear: bool,
    /// The interpolation in force: `G01`, `G02` or `G03`.
    mode: u8,
    tag: Tag<'a>,
    pub(super) objects: usize,
    /// Areas with too many corners to find out whether their holes overlap.
    pub(super) unchecked: u32,
}

/// The number of the first aperture.
const FIRST_NUMBER: usize = 10;

impl<'a> Plot<'a> {
    pub(super) fn new(board: &'a Board, format: Format) -> Self {
        Self {
            board,
            format,
            body: String::new(),
            apertures: Vec::new(),
            numbers: HashMap::new(),
            current: None,
            clear: false,
            mode: 1,
            tag: Tag::default(),
            objects: 0,
            unchecked: 0,
        }
    }

    /// Selects the polarity of the objects after this.
    pub(super) fn polarity(&mut self, clear: bool) {
        if self.clear != clear {
            self.clear = clear;
            self.body
                .push_str(if clear { "%LPC*%\n" } else { "%LPD*%\n" });
        }
    }

    /// Flashes areas as one object: with an aperture, or as regions when no aperture holds them.
    pub(super) fn flash(
        &mut self,
        polygons: &[Polygon],
        origin: Point,
        tag: Tag<'a>,
    ) -> Result<(), WriteError> {
        self.in_range(polygons)?;
        if let Some((aperture, at)) = aperture::flash(polygons, origin, self.format) {
            return self.flash_aperture(aperture, at, tag);
        }
        polygons
            .iter()
            .try_for_each(|polygon| self.region(polygon, tag))
    }

    /// Fills an area: a flash when it is that of a standard aperture, else a region.
    pub(super) fn fill(&mut self, polygon: &Polygon, tag: Tag<'a>) -> Result<(), WriteError> {
        self.in_range(std::slice::from_ref(polygon))?;
        if polygon.holes.is_empty()
            && let Some((aperture, at)) = aperture::standard(&polygon.outline)
        {
            return self.flash_aperture(aperture, at, tag);
        }
        self.region(polygon, tag)
    }

    pub(super) fn disc(
        &mut self,
        center: Point,
        diameter: Coord,
        tag: Tag<'a>,
    ) -> Result<(), WriteError> {
        if diameter > 0 {
            self.flash_aperture(Aperture::Circle(diameter), center, tag)?;
        }
        Ok(())
    }

    fn flash_aperture(
        &mut self,
        aperture: Aperture,
        at: Point,
        tag: Tag<'a>,
    ) -> Result<(), WriteError> {
        let at = self.position(at)?;
        self.attributes(tag);
        self.select(aperture, tag.function);
        self.command(&at, "D03*");
        self.objects += 1;
        Ok(())
    }

    /// Draws a path with a round pen.
    pub(super) fn stroke(
        &mut self,
        path: &Contour,
        width: Coord,
        tag: Tag<'a>,
    ) -> Result<(), WriteError> {
        if path.segments.is_empty() || width <= 0 {
            return Ok(());
        }
        self.attributes(tag);
        self.select(Aperture::Circle(width), tag.function);
        self.path(path)
    }

    fn region(&mut self, polygon: &Polygon, tag: Tag<'a>) -> Result<(), WriteError> {
        let areas = with_holes_apart(polygon).unwrap_or_else(|| {
            self.unchecked += 1;
            std::slice::from_ref(polygon).into()
        });
        for outline in areas.iter().map(with_cut_ins) {
            if outline.segments.is_empty() {
                continue;
            }
            self.attributes(tag);
            self.body.push_str("G36*\n");
            self.path(&outline)?;
            self.body.push_str("G37*\n");
        }
        Ok(())
    }

    /// Moves to the start of a path and draws along it.
    fn path(&mut self, path: &Contour) -> Result<(), WriteError> {
        let mut from = path.start;
        let start = self.position(from)?;
        self.command(&start, "D02*");
        for segment in &path.segments {
            self.segment(from, segment)?;
            from = segment.end();
        }
        self.objects += 1;
        Ok(())
    }

    fn segment(&mut self, from: Point, segment: &PathSegment) -> Result<(), WriteError> {
        let end = self.position(segment.end())?;
        let &PathSegment::Arc { center, to, sweep } = segment else {
            self.interpolate(1);
            self.command(&end, "D01*");
            return Ok(());
        };
        let steps = |p: Point| [p.x, p.y].map(|v| self.format.steps(v));
        let ([ax, ay], [bx, by], [cx, cy]) = (steps(from), steps(to), steps(center));
        // Equal ends mean a full circle, and a centre on the start none at all.
        let too_short = (ax, ay) == (bx, by) && sweep.abs() < 180.0;
        if too_short || (ax, ay) == (cx, cy) || !sweep.is_finite() {
            self.interpolate(1);
            self.command(&end, "D01*");
            return Ok(());
        }
        let (i, j) = (cx - ax, cy - ay);
        if !(self.format.holds(i) && self.format.holds(j)) {
            // The centre is too far away for the format.
            let arc = Contour {
                start: from,
                segments: vec![*segment],
            };
            for p in arc.flatten(TOLERANCE).into_iter().skip(1) {
                self.segment(from, &PathSegment::Line { to: p })?;
            }
            return self.segment(from, &PathSegment::Line { to });
        }
        self.interpolate(if sweep > 0.0 { 3 } else { 2 });
        self.command(&end, &format!("I{i:.0}J{j:.0}D01*"));
        Ok(())
    }

    fn interpolate(&mut self, mode: u8) {
        if self.mode != mode {
            self.mode = mode;
            self.command("", &format!("G0{mode}*"));
        }
    }

    fn select(&mut self, aperture: Aperture, function: Option<&'static str>) {
        let next = self.apertures.len();
        let key = (aperture, function);
        let number = if let Some(&number) = self.numbers.get(&key) {
            number
        } else {
            self.apertures.push(key.clone());
            self.numbers.insert(key, next);
            next
        };
        if self.current != Some(number) {
            self.current = Some(number);
            self.command("", &format!("D{}*", FIRST_NUMBER + number));
        }
    }

    /// Sets the object attributes that differ from those in force.
    fn attributes(&mut self, tag: Tag<'a>) {
        let old = std::mem::replace(&mut self.tag, tag);
        let refdes = |tag: Tag<'a>| {
            let part = self.board.components.get(tag.component?)?;
            Some(part.designator.as_str()).filter(|d| !d.is_empty())
        };
        let net = |tag: Tag<'a>| {
            let net = self.board.nets.get(tag.net?)?;
            Some(net.name.as_str()).filter(|n| !n.is_empty())
        };
        let pad = |tag: Tag<'a>| Some((refdes(tag)?, tag.pad?));
        let mut changes = Vec::new();
        if net(old) != net(tag) {
            changes.push(('N', net(tag).map(escape)));
        }
        if pad(old) != pad(tag) {
            let value = pad(tag).map(|(part, pin)| format!("{},{}", escape(part), escape(pin)));
            changes.push(('P', value));
        }
        let part = |tag: Tag<'a>| refdes(tag).filter(|_| tag.pad.is_none());
        if part(old) != part(tag) {
            changes.push(('C', part(tag).map(escape)));
        }
        for (name, value) in changes {
            let line = match value {
                Some(value) => format!("%TO.{name},{value}*%"),
                None => format!("%TD.{name}*%"),
            };
            self.command("", &line);
        }
    }

    /// The point as X and Y words.
    fn position(&self, p: Point) -> Result<String, WriteError> {
        let [x, y] = [p.x, p.y].map(|v| self.format.steps(v));
        if self.format.holds(x) && self.format.holds(y) {
            Ok(format!("X{x:.0}Y{y:.0}"))
        } else {
            Err(WriteError::OutOfRange { at: p })
        }
    }

    fn in_range(&self, polygons: &[Polygon]) -> Result<(), WriteError> {
        let rings = polygons
            .iter()
            .flat_map(|p| std::iter::once(&p.outline).chain(&p.holes));
        for edge in rings.flat_map(edges) {
            self.position(edge.from)?;
        }
        Ok(())
    }

    fn command(&mut self, words: &str, code: &str) {
        self.body.push_str(words);
        self.body.push_str(code);
        self.body.push('\n');
    }

    /// The whole file: `attributes` are the file attributes, one per line.
    pub(super) fn finish(self, attributes: &str) -> String {
        let mut out = attributes.to_owned();
        let digits = format!("{}{}", self.format.integers, self.format.decimals);
        let unit = match self.format.unit {
            Unit::Millimetres => "MM",
            Unit::Inches => "IN",
        };
        // Writing to a `String` cannot fail.
        let _ = writeln!(out, "%FSLAX{digits}Y{digits}*%\n%MO{unit}*%\nG75*\n%LPD*%");
        let mut macros: HashMap<&str, usize> = HashMap::new();
        for (aperture, _) in &self.apertures {
            if let Aperture::Macro(text) = aperture {
                let next = macros.len() + 1;
                macros.entry(text).or_insert_with(|| {
                    let _ = writeln!(out, "%AMM{next}*\n{text}%");
                    next
                });
            }
        }
        let size = |v: Coord| self.format.size(v);
        for (k, (aperture, function)) in self.apertures.iter().enumerate() {
            let shape = match aperture {
                Aperture::Circle(d) => format!("C,{}", size(*d)),
                Aperture::Rect(w, h) => format!("R,{}X{}", size(*w), size(*h)),
                Aperture::Obround(w, h) => format!("O,{}X{}", size(*w), size(*h)),
                Aperture::Macro(text) => format!("M{}", macros[text.as_str()]),
            };
            let number = FIRST_NUMBER + k;
            let _ = match function {
                Some(function) => writeln!(
                    out,
                    "%TA.AperFunction,{function}*%\n%ADD{number}{shape}*%\n%TD.AperFunction*%"
                ),
                None => writeln!(out, "%ADD{number}{shape}*%"),
            };
        }
        out.push_str("G01*\n");
        out.push_str(&self.body);
        out.push_str("M02*\n");
        out
    }
}
