//! RS-274X Gerber (with X2 attributes): parsing and plotting into shapes.

use std::collections::HashMap;
use std::rc::Rc;

use ecad_model::geometry::{Contour, Coord, PathSegment, Point, Polygon, Shape};

use crate::aperture::{Aperture, Exposed, Macro, Piece};

/// A plotted object, in nanometres, Y-up.
#[derive(Debug, Clone, PartialEq)]
pub struct Item {
    /// Geometry.
    pub shape: Shape,
    /// Stroke width for draws; zero for filled shapes.
    pub width: Coord,
    /// Whether the shape is filled (flashes and regions).
    pub filled: bool,
    /// Clear polarity.
    pub clear: bool,
    /// Net name from an `.N` object attribute.
    pub net: Option<String>,
}

/// The result of reading one Gerber file.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Image {
    /// Plotted objects in order.
    pub items: Vec<Item>,
    /// File attributes (`%TF.<name>,<values>*%`), by name without the dot.
    pub file_attributes: HashMap<String, Vec<String>>,
    /// Problems found while reading.
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Interp {
    Linear,
    Cw,
    Ccw,
}

struct Plotter {
    to_nm: f64,
    int_digits: usize,
    dec_digits: usize,
    omit_trailing: bool,
    incremental: bool,
    pos: Point,
    interp: Interp,
    multi_quadrant: bool,
    aperture: Option<i32>,
    apertures: HashMap<i32, Aperture>,
    /// The flashed pieces of each aperture, worked out at its first flash. Redefining an
    /// aperture drops its entry.
    flashes: HashMap<i32, Rc<[Exposed]>>,
    macros: HashMap<String, Macro>,
    clear: bool,
    mirror_x: bool,
    mirror_y: bool,
    rotation: f64,
    scale: f64,
    region: Option<Vec<Contour>>,
    contour: Option<Contour>,
    net: Option<String>,
    /// Output buffers: the image, then one per open aperture block.
    stack: Vec<(Option<i32>, Vec<Item>)>,
    blocks: Vec<Vec<Item>>,
    step_repeat: Option<(u32, u32, Coord, Coord, usize)>,
    image_negative: bool,
    out: Image,
}

/// Parses and plots a Gerber file.
pub fn read(text: &str) -> Image {
    let mut p = Plotter {
        to_nm: 25_400_000.0,
        int_digits: 2,
        dec_digits: 4,
        omit_trailing: false,
        incremental: false,
        pos: Point::ZERO,
        interp: Interp::Linear,
        multi_quadrant: true,
        aperture: None,
        apertures: HashMap::new(),
        flashes: HashMap::new(),
        macros: HashMap::new(),
        clear: false,
        mirror_x: false,
        mirror_y: false,
        rotation: 0.0,
        scale: 1.0,
        region: None,
        contour: None,
        net: None,
        stack: vec![(None, Vec::new())],
        blocks: Vec::new(),
        step_repeat: None,
        image_negative: false,
        out: Image::default(),
    };
    p.run(text);
    p.finish_step_repeat();
    let (_, items) = p.stack.swap_remove(0);
    p.out.items = items;
    if p.image_negative {
        p.out
            .warnings
            .push("negative image polarity (IPNEG) is drawn as positive".to_owned());
    }
    p.out
}

impl Plotter {
    fn run(&mut self, text: &str) {
        let bytes = text.as_bytes();
        let mut i = 0;
        while i < bytes.len() {
            match bytes[i] {
                b'%' => {
                    let end = text[i + 1..].find('%').map_or(bytes.len(), |e| i + 1 + e);
                    let body = &text[i + 1..end];
                    self.extended(body);
                    i = end + 1;
                }
                b'\r' | b'\n' | b' ' | b'\t' => i += 1,
                _ => {
                    let end = text[i..].find('*').map_or(bytes.len(), |e| i + e);
                    let word = text[i..end].trim();
                    if !word.is_empty() {
                        self.word(word);
                    }
                    i = end + 1;
                }
            }
        }
    }

    /// One `%…%` block, which may hold several `*`-terminated commands. A macro definition
    /// keeps all of them.
    fn extended(&mut self, body: &str) {
        let body = body.trim();
        if let Some(rest) = body.strip_prefix("AM") {
            let mut parts = rest.split('*').map(|s| s.trim().replace(['\r', '\n'], ""));
            let name = parts.next().unwrap_or_default();
            let statements: Vec<String> = parts.filter(|s| !s.is_empty()).collect();
            self.macros.insert(name, Macro { statements });
            return;
        }
        for cmd in body.split('*').map(str::trim).filter(|c| !c.is_empty()) {
            let cmd = cmd.replace(['\r', '\n'], "");
            self.command(&cmd);
        }
    }

    fn command(&mut self, cmd: &str) {
        let (code, rest) = cmd.split_at(cmd.len().min(2));
        match code {
            "FS" => {
                // FS[L|T][A|I]X<i><d>Y<i><d>
                self.omit_trailing = rest.starts_with('T');
                self.incremental = rest.contains('I') && !rest.contains('A');
                if let Some(x) = rest.find('X') {
                    let d: Vec<u32> = rest[x + 1..]
                        .chars()
                        .take(2)
                        .filter_map(|c| c.to_digit(10))
                        .collect();
                    if d.len() == 2 {
                        self.int_digits = d[0] as usize;
                        self.dec_digits = d[1] as usize;
                    }
                }
            }
            "MO" => {
                self.to_nm = if rest.starts_with("MM") {
                    1_000_000.0
                } else {
                    25_400_000.0
                }
            }
            "AD" => self.define_aperture(rest),
            "LP" => self.clear = rest.starts_with('C'),
            "LM" => {
                self.mirror_x = rest.contains('X');
                self.mirror_y = rest.contains('Y');
            }
            "LR" => self.rotation = rest.parse().unwrap_or(0.0),
            "LS" => self.scale = rest.parse().unwrap_or(1.0),
            "SR" => self.step_repeat(rest),
            "AB" => {
                if rest.is_empty() {
                    if self.stack.len() > 1
                        && let Some((Some(d), items)) = self.stack.pop()
                    {
                        self.blocks.push(items);
                        self.define(d, Aperture::Block(self.blocks.len() - 1));
                    }
                } else if let Some(d) = rest.strip_prefix('D').and_then(|d| d.parse().ok()) {
                    self.stack.push((Some(d), Vec::new()));
                }
            }
            "TF" => {
                let mut parts = rest.trim_start_matches('.').split(',');
                if let Some(name) = parts.next() {
                    self.out
                        .file_attributes
                        .insert(name.to_owned(), parts.map(str::to_owned).collect());
                }
            }
            "TO" => {
                let mut parts = rest.split(',');
                if parts.next() == Some(".N") {
                    self.net = parts
                        .next()
                        .map(str::to_owned)
                        .filter(|n| !n.is_empty() && n != "N/C");
                }
            }
            "TD" => {
                if rest.is_empty() || rest == ".N" {
                    self.net = None;
                }
            }
            "IP" => self.image_negative = rest.starts_with("NEG"),
            "TA" | "IN" | "LN" | "OF" | "SF" | "AS" | "IR" | "MI" => {}
            _ => self
                .out
                .warnings
                .push(format!("unsupported command %{cmd}%")),
        }
    }

    fn define_aperture(&mut self, rest: &str) {
        // D<nn><template>[,<params>]
        let rest = rest.strip_prefix('D').unwrap_or(rest);
        let digits = rest.chars().take_while(char::is_ascii_digit).count();
        let Ok(d) = rest[..digits].parse::<i32>() else {
            return;
        };
        let def = &rest[digits..];
        let (name, params) = def.split_once(',').unwrap_or((def, ""));
        let vals: Vec<f64> = params
            .split(['X', 'x'])
            .filter_map(|v| v.trim().parse().ok())
            .collect();
        let nm = |i: usize| vals.get(i).map(|v| (v * self.to_nm).round() as Coord);
        let ap = match name {
            "C" => Aperture::Circle {
                diameter: nm(0).unwrap_or(0),
                hole: nm(1),
            },
            "R" => Aperture::Rect {
                w: nm(0).unwrap_or(0),
                h: nm(1).unwrap_or(0),
                hole: nm(2),
            },
            "O" => Aperture::Obround {
                w: nm(0).unwrap_or(0),
                h: nm(1).unwrap_or(0),
                hole: nm(2),
            },
            "P" => Aperture::Polygon {
                diameter: nm(0).unwrap_or(0),
                vertices: vals.get(1).copied().unwrap_or(3.0) as u32,
                rotation: vals.get(2).copied().unwrap_or(0.0),
                hole: nm(3),
            },
            _ => {
                let Some(m) = self.macros.get(name) else {
                    self.out
                        .warnings
                        .push(format!("aperture D{d} uses unknown macro {name}"));
                    return;
                };
                Aperture::Macro(m.instantiate(&vals, self.to_nm))
            }
        };
        self.define(d, ap);
    }

    fn define(&mut self, d: i32, ap: Aperture) {
        self.flashes.remove(&d);
        self.apertures.insert(d, ap);
    }

    fn step_repeat(&mut self, rest: &str) {
        self.finish_step_repeat();
        if rest.is_empty() {
            return;
        }
        let num = |key: char| -> Option<f64> {
            let i = rest.find(key)?;
            let s: String = rest[i + 1..]
                .chars()
                .take_while(|c| c.is_ascii_digit() || *c == '.' || *c == '-')
                .collect();
            s.parse().ok()
        };
        let x = num('X').unwrap_or(1.0) as u32;
        let y = num('Y').unwrap_or(1.0) as u32;
        let i = (num('I').unwrap_or(0.0) * self.to_nm).round() as Coord;
        let j = (num('J').unwrap_or(0.0) * self.to_nm).round() as Coord;
        let start = self.current().len();
        self.step_repeat = Some((x.max(1), y.max(1), i, j, start));
    }

    fn finish_step_repeat(&mut self) {
        let Some((nx, ny, di, dj, start)) = self.step_repeat.take() else {
            return;
        };
        let base: Vec<Item> = self.current()[start..].to_vec();
        for ix in 0..nx {
            for iy in 0..ny {
                if ix == 0 && iy == 0 {
                    continue;
                }
                let d = Point::new(di * i64::from(ix), dj * i64::from(iy));
                for it in &base {
                    let mut c = it.clone();
                    c.shape = translate_shape(&c.shape, d);
                    self.current().push(c);
                }
            }
        }
    }

    fn current(&mut self) -> &mut Vec<Item> {
        &mut self.stack.last_mut().expect("image buffer").1
    }

    fn push(&mut self, shape: Shape, width: Coord, filled: bool) {
        let item = Item {
            shape,
            width,
            filled,
            clear: self.clear,
            net: self.net.clone(),
        };
        self.current().push(item);
    }

    /// One word block such as `G01X100Y200D01`.
    fn word(&mut self, w: &str) {
        let mut w = w;
        // Deprecated prefixes and modes.
        for prefix in ["G54", "G55"] {
            if let Some(r) = w.strip_prefix(prefix) {
                w = r;
            }
        }
        if w.starts_with("G04") || w.starts_with("G4 ") || w == "G4" {
            return;
        }
        if w == "M02" || w == "M00" || w == "M01" {
            return;
        }
        let mut x = None;
        let mut y = None;
        let mut i = None;
        let mut j = None;
        let mut d = None;
        let b = w.as_bytes();
        let mut k = 0;
        while k < b.len() {
            let c = b[k] as char;
            k += 1;
            let start = k;
            while k < b.len()
                && (b[k].is_ascii_digit() || b[k] == b'-' || b[k] == b'+' || b[k] == b'.')
            {
                k += 1;
            }
            let num = &w[start..k];
            match c {
                'G' => match num.parse::<u32>().unwrap_or(999) {
                    1 => self.interp = Interp::Linear,
                    2 => self.interp = Interp::Cw,
                    3 => self.interp = Interp::Ccw,
                    36 => {
                        self.region = Some(Vec::new());
                        self.contour = None;
                    }
                    37 => self.end_region(),
                    74 => self.multi_quadrant = false,
                    75 => self.multi_quadrant = true,
                    70 => self.to_nm = 25_400_000.0,
                    71 => self.to_nm = 1_000_000.0,
                    90 => self.incremental = false,
                    91 => self.incremental = true,
                    _ => {}
                },
                'X' => x = Some(self.coord(num)),
                'Y' => y = Some(self.coord(num)),
                'I' => i = Some(self.coord(num)),
                'J' => j = Some(self.coord(num)),
                'D' => d = num.parse::<i32>().ok(),
                _ => {}
            }
        }
        let target = if self.incremental {
            Point::new(self.pos.x + x.unwrap_or(0), self.pos.y + y.unwrap_or(0))
        } else {
            Point::new(x.unwrap_or(self.pos.x), y.unwrap_or(self.pos.y))
        };
        let offset = Point::new(i.unwrap_or(0), j.unwrap_or(0));
        match d {
            Some(1) => self.interpolate(target, offset),
            Some(2) => {
                if let Some(region) = &mut self.region
                    && let Some(c) = self.contour.take()
                    && !c.segments.is_empty()
                {
                    region.push(c);
                }
                self.pos = target;
            }
            Some(3) => {
                self.pos = target;
                self.flash(target);
            }
            Some(n) if n >= 10 => self.aperture = Some(n),
            None if x.is_some() || y.is_some() => {
                // Deprecated: coordinates without an operation repeat D01.
                self.interpolate(target, offset);
            }
            _ => {}
        }
    }

    fn coord(&self, s: &str) -> Coord {
        let v = if s.contains('.') {
            s.parse::<f64>().unwrap_or(0.0)
        } else {
            let neg = s.starts_with('-');
            // Read the digits as one integer, without building a string. Trailing-zero
            // omission pads the digits on the right to the full width.
            let mut count = 0usize;
            let mut int = 0u128;
            for d in s.bytes().filter(u8::is_ascii_digit) {
                int = int.saturating_mul(10).saturating_add(u128::from(d - b'0'));
                count += 1;
            }
            let total = self.int_digits + self.dec_digits;
            if self.omit_trailing && count < total {
                int = int.saturating_mul(10u128.saturating_pow((total - count) as u32));
            }
            let n = int as f64;
            let v = n / 10f64.powi(self.dec_digits as i32);
            if neg { -v } else { v }
        };
        (v * self.to_nm).round() as Coord
    }

    fn interpolate(&mut self, to: Point, offset: Point) {
        let from = self.pos;
        self.pos = to;
        let arc = match self.interp {
            Interp::Linear => None,
            Interp::Cw | Interp::Ccw => Some(self.arc_center(from, to, offset)),
        };
        if self.region.is_some() {
            let contour = self.contour.get_or_insert_with(|| Contour {
                start: from,
                segments: Vec::new(),
            });
            match arc {
                None => contour.segments.push(PathSegment::Line { to }),
                Some(center) => {
                    let sweep = sweep(from, to, center, self.interp == Interp::Ccw);
                    contour
                        .segments
                        .push(PathSegment::Arc { center, to, sweep });
                }
            }
            return;
        }
        let Some(ap) = self.aperture.and_then(|a| self.apertures.get(&a)).cloned() else {
            self.out
                .warnings
                .push("draw without a selected aperture".to_owned());
            return;
        };
        let width = (ap.draw_width() as f64 * self.scale).round() as Coord;
        match arc {
            None if from == to => self.push(
                Shape::Circle {
                    center: to,
                    radius: width / 2,
                },
                0,
                true,
            ),
            None => match ap {
                Aperture::Rect { w, h, .. } if w != h => {
                    // A rectangle swept along a line: the hull of the rectangle at both ends.
                    let (hw, hh) = (w / 2, h / 2);
                    let corners = |p: Point| {
                        [
                            Point::new(p.x - hw, p.y - hh),
                            Point::new(p.x + hw, p.y - hh),
                            Point::new(p.x + hw, p.y + hh),
                            Point::new(p.x - hw, p.y + hh),
                        ]
                    };
                    let mut pts: Vec<Point> =
                        corners(from).into_iter().chain(corners(to)).collect();
                    let hull = convex_hull(&mut pts);
                    self.push(
                        Shape::Polygon(Polygon::simple(Contour::from_points(&hull))),
                        0,
                        true,
                    );
                }
                _ => self.push(
                    Shape::Line {
                        start: from,
                        end: to,
                    },
                    width,
                    false,
                ),
            },
            Some(center) => {
                let shape = Shape::arc_from_points(center, from, to, self.interp == Interp::Ccw);
                self.push(shape, width, false);
            }
        }
    }

    /// The arc center for a draw from `from` to `to` with offset `(I, J)`.
    fn arc_center(&self, from: Point, to: Point, offset: Point) -> Point {
        if self.multi_quadrant {
            return from + offset;
        }
        // Single quadrant: offsets are unsigned; pick the center that gives an arc of at most
        // 90 degrees in the right direction with matching radii.
        let ccw = self.interp == Interp::Ccw;
        let mut best = (f64::MAX, from + offset);
        for (sx, sy) in [(1, 1), (1, -1), (-1, 1), (-1, -1)] {
            let c = Point::new(from.x + sx * offset.x.abs(), from.y + sy * offset.y.abs());
            let s = sweep(from, to, c, ccw).abs();
            if s > 90.0 + 1e-6 {
                continue;
            }
            let err = (from.distance(c) - to.distance(c)).abs();
            if err < best.0 {
                best = (err, c);
            }
        }
        best.1
    }

    fn end_region(&mut self) {
        let Some(mut contours) = self.region.take() else {
            return;
        };
        if let Some(c) = self.contour.take()
            && !c.segments.is_empty()
        {
            contours.push(c);
        }
        for c in contours {
            self.push(Shape::Polygon(Polygon::simple(c)), 0, true);
        }
    }

    fn flash(&mut self, at: Point) {
        let Some((d, ap)) = self
            .aperture
            .and_then(|d| self.apertures.get(&d).map(|ap| (d, ap)))
        else {
            self.out
                .warnings
                .push("flash without a selected aperture".to_owned());
            return;
        };
        if let Aperture::Block(b) = *ap {
            let items: Vec<Item> = self.blocks[b].clone();
            for mut it in items {
                it.shape = self.place_shape(&it.shape, at);
                it.clear ^= self.clear;
                if it.net.is_none() {
                    it.net.clone_from(&self.net);
                }
                self.current().push(it);
            }
            return;
        }
        // Same aperture, same pieces: work them out once, then only place them.
        let pieces = Rc::clone(
            self.flashes
                .entry(d)
                .or_insert_with(|| merge_holes(ap.pieces()).into()),
        );
        for (piece, dark) in pieces.iter() {
            let shape = match piece {
                Piece::Circle { center, radius } => Shape::Circle {
                    center: self.place_point(*center, at),
                    radius: (*radius as f64 * self.scale).round() as Coord,
                },
                Piece::Outline { outline, holes } => Shape::Polygon(Polygon {
                    outline: self.place_contour(outline, at),
                    holes: holes.iter().map(|h| self.place_contour(h, at)).collect(),
                }),
            };
            let item = Item {
                shape,
                width: 0,
                filled: true,
                clear: self.clear ^ !dark,
                net: self.net.clone(),
            };
            self.current().push(item);
        }
    }

    /// Applies the aperture transformations (mirror, rotate, scale) and moves to `at`.
    fn place_point(&self, p: Point, at: Point) -> Point {
        let mut q = p;
        if self.mirror_x {
            q.x = -q.x;
        }
        if self.mirror_y {
            q.y = -q.y;
        }
        let q = if self.rotation == 0.0 {
            q
        } else {
            q.rotated(Point::ZERO, self.rotation)
        };
        Point::from_f64(q.x as f64 * self.scale, q.y as f64 * self.scale) + at
    }

    fn place_contour(&self, c: &Contour, at: Point) -> Contour {
        let flip = self.mirror_x ^ self.mirror_y;
        Contour {
            start: self.place_point(c.start, at),
            segments: c
                .segments
                .iter()
                .map(|s| match *s {
                    PathSegment::Line { to } => PathSegment::Line {
                        to: self.place_point(to, at),
                    },
                    PathSegment::Arc { center, to, sweep } => PathSegment::Arc {
                        center: self.place_point(center, at),
                        to: self.place_point(to, at),
                        sweep: if flip { -sweep } else { sweep },
                    },
                })
                .collect(),
        }
    }

    fn place_shape(&self, s: &Shape, at: Point) -> Shape {
        match s {
            Shape::Line { start, end } => Shape::Line {
                start: self.place_point(*start, at),
                end: self.place_point(*end, at),
            },
            Shape::Circle { center, radius } => Shape::Circle {
                center: self.place_point(*center, at),
                radius: (*radius as f64 * self.scale).round() as Coord,
            },
            Shape::Arc {
                center,
                radius,
                start_angle,
                sweep,
            } => {
                let flip = self.mirror_x ^ self.mirror_y;
                let mut a = *start_angle;
                if self.mirror_x {
                    a = 180.0 - a;
                }
                if self.mirror_y {
                    a = -a;
                }
                Shape::Arc {
                    center: self.place_point(*center, at),
                    radius: (*radius as f64 * self.scale).round() as Coord,
                    start_angle: a + self.rotation,
                    sweep: if flip { -sweep } else { *sweep },
                }
            }
            Shape::Polygon(p) => Shape::Polygon(Polygon {
                outline: self.place_contour(&p.outline, at),
                holes: p.holes.iter().map(|h| self.place_contour(h, at)).collect(),
            }),
            other => translate_shape(other, at),
        }
    }
}

/// Turns clear pieces that lie inside an earlier dark outline into holes of that outline, so a
/// flash does not erase what lies under it.
fn merge_holes(pieces: Vec<Exposed>) -> Vec<Exposed> {
    let mut out: Vec<Exposed> = Vec::new();
    for (piece, dark) in pieces {
        if !dark {
            let contour = match &piece {
                Piece::Circle { center, radius } => Contour::circle(*center, *radius),
                Piece::Outline { outline, .. } => outline.clone(),
            };
            let bb = contour.bbox();
            let host = out.iter_mut().rev().find(|(p, d)| {
                *d && match p {
                    Piece::Outline { outline, .. } => {
                        let hb = outline.bbox();
                        hb.min.x <= bb.min.x
                            && hb.min.y <= bb.min.y
                            && hb.max.x >= bb.max.x
                            && hb.max.y >= bb.max.y
                    }
                    Piece::Circle { center, radius } => {
                        let corners = [
                            bb.min,
                            bb.max,
                            Point::new(bb.min.x, bb.max.y),
                            Point::new(bb.max.x, bb.min.y),
                        ];
                        corners
                            .iter()
                            .all(|c| c.distance(*center) <= *radius as f64)
                    }
                }
            });
            if let Some((host, _)) = host {
                if let Piece::Circle { center, radius } = host {
                    *host = Piece::Outline {
                        outline: Contour::circle(*center, *radius),
                        holes: Vec::new(),
                    };
                }
                if let Piece::Outline { holes, .. } = host {
                    holes.push(contour);
                }
                continue;
            }
        }
        out.push((piece, dark));
    }
    out
}

fn sweep(from: Point, to: Point, center: Point, ccw: bool) -> f64 {
    match Shape::arc_from_points(center, from, to, ccw) {
        Shape::Arc { sweep, .. } => sweep,
        _ => 0.0,
    }
}

fn translate_shape(s: &Shape, d: Point) -> Shape {
    let mut s = s.clone();
    match &mut s {
        Shape::Line { start, end } => {
            *start = *start + d;
            *end = *end + d;
        }
        Shape::Arc { center, .. }
        | Shape::Circle { center, .. }
        | Shape::Ellipse { center, .. } => *center = *center + d,
        Shape::Rect { min, max, .. } => {
            *min = *min + d;
            *max = *max + d;
        }
        Shape::Polyline { points } => points.iter_mut().for_each(|p| *p = *p + d),
        Shape::Polygon(p) => {
            p.outline.translate(d);
            p.holes.iter_mut().for_each(|h| h.translate(d));
        }
        Shape::Bezier { points } => points.iter_mut().for_each(|p| *p = *p + d),
    }
    s
}

/// Andrew's monotone chain.
fn convex_hull(pts: &mut [Point]) -> Vec<Point> {
    pts.sort_by_key(|p| (p.x, p.y));
    let cross = |o: Point, a: Point, b: Point| {
        i128::from(a.x - o.x) * i128::from(b.y - o.y)
            - i128::from(a.y - o.y) * i128::from(b.x - o.x)
    };
    let mut lower: Vec<Point> = Vec::new();
    for &p in pts.iter() {
        while lower.len() >= 2 && cross(lower[lower.len() - 2], lower[lower.len() - 1], p) <= 0 {
            lower.pop();
        }
        lower.push(p);
    }
    let mut upper: Vec<Point> = Vec::new();
    for &p in pts.iter().rev() {
        while upper.len() >= 2 && cross(upper[upper.len() - 2], upper[upper.len() - 1], p) <= 0 {
            upper.pop();
        }
        upper.push(p);
    }
    lower.pop();
    upper.pop();
    lower.extend(upper);
    lower
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = "G04 test*\n%FSLAX26Y26*%\n%MOMM*%\n%TF.FileFunction,Copper,L1,Top*%\n\
        %ADD10C,0.1*%\n%ADD11R,1X2*%\n%AMDONUT*1,1,$1,0,0*1,0,$2,0,0*%\n%ADD12DONUT,2X1*%\n\
        D10*\nX0Y0D02*\nX5000000Y0D01*\nG75*\nG03X0Y5000000I-5000000J0D01*\n\
        D11*\nX10000000Y10000000D03*\nD12*\nX20000000Y0D03*\n\
        %TO.N,GND*%\nG36*\nX0Y0D02*\nX1000000Y0D01*\nX1000000Y1000000D01*\nX0Y0D01*\nG37*\n%TD*%\n\
        %LPC*%\nD10*\nX0Y0D03*\nM02*\n";

    #[test]
    fn plots_draws_flashes_and_regions() {
        let img = read(SAMPLE);
        assert!(img.warnings.is_empty(), "{:?}", img.warnings);
        assert_eq!(img.file_attributes["FileFunction"], ["Copper", "L1", "Top"]);
        let items = &img.items;
        assert_eq!(items.len(), 6);
        assert!(matches!(
            items[0].shape,
            Shape::Line {
                end: Point { x: 5_000_000, y: 0 },
                ..
            }
        ));
        assert_eq!(items[0].width, 100_000);
        let Shape::Arc { sweep, radius, .. } = items[1].shape else {
            panic!()
        };
        assert_eq!(radius, 5_000_000);
        assert!((sweep - 90.0).abs() < 1e-6);
        // The donut's clear centre became a hole.
        let Shape::Polygon(p) = &items[3].shape else {
            panic!()
        };
        assert_eq!(p.holes.len(), 1);
        assert_eq!(items[4].net.as_deref(), Some("GND"));
        assert!(items[5].clear);
    }

    #[test]
    fn trailing_zero_format() {
        let img = read("%FSTAX23Y23*%%MOIN*%%ADD10C,0.01*%D10*X01Y01D02*X1Y01D01*M02*");
        let Shape::Line { start, end } = img.items[0].shape else {
            panic!()
        };
        // X01 with 2.3 trailing format is 01000 = 1.000 inch.
        assert_eq!(start.x, 25_400_000);
        assert_eq!(end.x, 25_400_000 * 10);
    }

    #[test]
    fn step_and_repeat_copies() {
        let img = read("%FSLAX24Y24*%%MOMM*%%ADD10C,1*%%SRX2Y3I5.0J5.0*%D10*X0Y0D03*%SR*%M02*");
        assert_eq!(img.items.len(), 6);
    }
}

#[cfg(test)]
mod guard_tests {
    use super::*;

    fn fnv(text: &str) -> u64 {
        text.bytes().fold(0xcbf2_9ce4_8422_2325, |h, b| {
            (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3)
        })
    }

    /// Flashes the same apertures under changing transforms, polarity and a redefinition, in
    /// every coordinate spelling.
    #[test]
    fn flashes_and_coordinates_are_unchanged() {
        let leading = "%FSLAX36Y36*%%MOMM*%\
            %ADD10C,1X0.4*%%ADD11R,2X1*%%ADD12O,2X1X0.5*%%ADD13P,2X6X15*%\
            %AMTHERM*7,0,0,3,2,0.5,45*%%ADD14THERM*%\
            D10*X0Y0D03*X1500000Y-250000D03*D11*X+2000000Y2000000D03*\
            %LMX*%D11*X3000000Y0D03*%LMXY*%%LR30*%D12*X4000000Y0D03*%LS0.5*%D13*X5000000Y0D03*\
            %LMN*%%LR0*%%LS1*%%LPC*%D14*X6000000Y0D03*%LPD*%\
            %ADD10R,0.3X0.3*%D10*X7000000Y0D03*X7.5Y1.25D03*\
            D10*X0Y0D02*X1000000Y1000000D01*M02*";
        let trailing = "%FSTAX24Y24*%%MOIN*%%ADD10C,0.01*%D10*X01Y-01D03*X12345Y1D03*X-0Y0D03*M02*";
        let incremental = "%FSLIX33Y33*%%MOMM*%%ADD10C,0.1*%D10*X1000Y1000D03*X1000Y-500D03*M02*";
        let got: Vec<u64> = [leading, trailing, incremental]
            .iter()
            .map(|t| fnv(&format!("{:?}", read(t))))
            .collect();
        assert_eq!(
            got,
            vec![
                0x7039_13e0_a394_e7e1,
                0x1e83_f68a_6d7d_b20b,
                0xdc3f_0727_5644_caa2
            ],
            "{got:#x?}"
        );
    }
}
