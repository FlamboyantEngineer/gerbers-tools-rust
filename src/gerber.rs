//! RS-274X Gerber (with X2 attributes): parsing and plotting into shapes.
//!
//! [`read`] draws one file into an [`Image`]: its objects ([`Item`]) in file order, its file
//! attributes and its polarity. Apertures, macros, blocks, regions, step and repeat and the
//! aperture transformations are resolved, so an item is a plain shape, stroked or filled. Clear
//! items stay items: draw them in order to erase what lies below.
//!
//! ```
//! use ecad_model::geometry::Shape;
//! use gerber_tools::gerber;
//!
//! let image = gerber::read(
//!     "%TF.FileFunction,Copper,L1,Top*%%FSLAX24Y24*%%MOMM*%%ADD10C,0.25*%D10*\
//!      %TO.N,GND*%X0Y0D02*X100000Y0D01*M02*",
//! );
//! let track = &image.items[0];
//! assert!(matches!(track.shape, Shape::Line { .. }));
//! assert_eq!((track.width, track.net.as_deref()), (250_000, Some("GND")));
//! assert_eq!(image.file_attributes["FileFunction"], ["Copper", "L1", "Top"]);
//! ```
//!
//! [`crate::read_set`] turns images into board layers.

use std::collections::{BTreeMap, HashMap};
use std::rc::Rc;
use std::sync::Arc;

use ecad_model::board::Ipc4761;
use ecad_model::geometry::{
    Contour, Coord, NM_PER_MM, PathSegment, Point, Polygon, Shape, normalize_degrees, signed_area,
};
use ecad_model::outline;

use crate::aperture::{
    self, Aperture, Area, Budget, Exposed, Hole, MAX_HELD_VERTICES, Macro, MacroBudget, Piece,
    contours_cost, convex_hull, flat_len_all, stadium,
};
use crate::flash::{Flashed, Look};
use crate::layers;
use crate::warning::{self, COORD_LIMIT, NM_PER_INCH, Warning, Warnings, finite, to_coord};

/// Most objects one image may hold, counting step-and-repeat copies and aperture block
/// flashes. More is reported once and dropped.
pub const MAX_ITEMS: usize = 2_000_000;
/// Most geometry one image may hold: each object counts one plus the segments of its
/// outline and holes. Memory follows vertices, not objects, so a step and repeat or a block
/// flash of a large region is bounded by this. More is reported once and dropped.
pub const MAX_SEGMENTS: usize = 20_000_000;
/// Most geometry (pieces plus their outline segments) the macro apertures of one image may
/// hold: a macro is worked out at every `%AD` that uses it, flashed or not. Past it, further
/// macro apertures are left undefined, with one warning.
const MAX_MACRO_SEGMENTS: usize = 2_000_000;
/// Most bytes of macro statements one image may evaluate, counting each `%AD` that uses them: a
/// macro of assignments has no pieces, but still takes time.
const MAX_MACRO_BYTES: usize = 50_000_000;
/// How many files at their limits the files of one set may cost together.
const SET_FILES: usize = 4;
/// Why a file of a set was cut before it reached its own limits.
pub(crate) const SET_IS_FULL: &str =
    "the files of the set have too many objects together; the rest is dropped";
/// Most points one image may sweep for convex aperture pieces (obround, polygon, rectangle
/// along an arc, octagon macros), counting both end copies of a piece per path segment. Past
/// it, a convex piece sweeps the hull of its copies at the two ends of the draw, with one
/// warning.
const MAX_CONVEX_SWEEP_POINTS: usize = 20_000_000;
/// Deepest nesting of aperture blocks (`%AB`).
const MAX_BLOCK_DEPTH: usize = 32;
/// Most aperture edges one image may sweep for non-convex aperture pieces (macro and block
/// apertures): the edges of each piece times the points of the flattened path. Past it, the rest of the image's such draws only show the aperture at
/// their two ends, with one warning.
const MAX_SWEEP_EDGES: usize = 200_000;
/// Largest aperture scale (`%LS`) accepted; larger factors are clamped, so that scaled
/// apertures stay far inside the coordinate range.
const MAX_APERTURE_SCALE: f64 = 1_000.0;
/// Chord error, in nanometres, of curves flattened for an aperture sweep.
const SWEEP_TOLERANCE: f64 = 1_000.0;

/// [`Item::width`] of a draw that carries no image: a draw with a zero-size aperture. It maps
/// to a not-stroked `Stroke` (negative width) in the model, never to a hairline.
pub const NOT_STROKED: Coord = -1;

/// A plotted object, in nanometres, Y-up.
#[derive(Debug, Clone, PartialEq)]
pub struct Item {
    /// Geometry.
    pub shape: Shape,
    /// Stroke width for draws; zero for filled shapes; [`NOT_STROKED`] for a draw with a
    /// zero-size aperture, which carries no image (the path is kept for its attributes and for
    /// the board profile).
    pub width: Coord,
    /// Whether the shape is filled (flashes and regions).
    pub filled: bool,
    /// Whether the item is a region (`G36`/`G37`), not a flash or a draw.
    pub region: bool,
    /// Clear polarity.
    pub clear: bool,
    /// Net name from an `.N` object attribute. Items of one net share the string.
    pub net: Option<Arc<str>>,
    /// The component pin it belongs to, from a `.P` object attribute.
    pub pin: Option<Arc<Pin>>,
    /// What it is for, from the `.AperFunction` attribute of its aperture or region, such as
    /// `ComponentPad`, `SMDPad,CuDef`, `ViaPad` or `Conductor`.
    pub function: Option<Arc<str>>,
    /// The via protection type of a via hole, from the `.AperFunction` attribute
    /// (`ViaDrill,VII`) of the aperture that made it.
    pub protection: Option<Ipc4761>,
    /// Whether the drill aperture specifies a plated or non-plated hole.
    pub plated: Option<bool>,
    /// The drawn centre line or arc of a filled body that an aperture other than a solid
    /// circle swept, set on the first such body of a draw: the path the board profile is
    /// built from.
    pub path: Option<Shape>,
}

/// A pin of a component, from a `.P` object attribute.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[non_exhaustive]
pub struct Pin {
    /// Designator of the component (`U1`).
    pub designator: String,
    /// Number of the pin.
    pub number: String,
    /// What the pin does (`VCC`), when the file says.
    pub name: Option<String>,
}

impl Item {
    /// Copy the attributes without cloning a shape we are about to replace; `map` gives the
    /// new shape and the new drawn path from the old ones.
    fn mapped(&self, map: impl Fn(&Shape) -> Shape) -> Self {
        Self {
            shape: map(&self.shape),
            width: self.width,
            filled: self.filled,
            region: self.region,
            clear: self.clear,
            net: self.net.clone(),
            pin: self.pin.clone(),
            function: self.function.clone(),
            protection: self.protection,
            plated: self.plated,
            path: self.path.as_ref().map(map),
        }
    }
}

/// The result of reading one Gerber file.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Image {
    /// Plotted objects in order.
    pub items: Vec<Item>,
    /// File attributes (`%TF.<name>,<values>*%`, also written as `G04 #@! TF…` comments), by
    /// name without the dot.
    pub file_attributes: BTreeMap<String, Vec<String>>,
    /// Whether the file sets a negative image polarity (`%IPNEG*%`).
    pub image_negative: bool,
    /// Problems found while reading, one entry per kind.
    pub warnings: Vec<Warning>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Interp {
    Linear,
    Cw,
    Ccw,
}

/// An open `%SR` block: repeats, steps, the output buffer it belongs to and where its content
/// starts in that buffer.
#[derive(Debug, Clone, Copy)]
struct StepRepeat {
    nx: u32,
    ny: u32,
    di: Coord,
    dj: Coord,
    depth: usize,
    start: usize,
}

#[derive(Clone, Copy, Default, PartialEq)]
struct DrillFunction {
    plated: Option<bool>,
    protection: Option<Ipc4761>,
}

/// Objects in the order they were plotted.
#[derive(Default)]
struct Buffer {
    /// The number of the aperture block that they make; `None` for the image.
    block: Option<i32>,
    items: Vec<Item>,
    /// The flashes among them that can be lands, in the same order.
    flashes: Vec<Flashed>,
}

struct Plotter {
    to_nm: f64,
    /// Integer/fractional digits for X/I and Y/J, respectively.
    format_x: (usize, usize),
    format_y: (usize, usize),
    omit_trailing: bool,
    incremental: bool,
    pos: Point,
    interp: Interp,
    multi_quadrant: bool,
    aperture: Option<i32>,
    apertures: HashMap<i32, Aperture>,
    /// Apertures retain the attributes in force at definition, even after TD.
    drill_functions: HashMap<i32, DrillFunction>,
    drill_function: DrillFunction,
    functions: HashMap<i32, Arc<str>>,
    function: Option<Arc<str>>,
    /// The flashed shapes of each aperture, all dark, worked out at its first flash. Redefining
    /// an aperture drops its entry.
    flashes: HashMap<i32, Rc<[Shape]>>,
    /// The shapes of each aperture that a draw sweeps, worked out at its first
    /// draw: not merged, so that a disc stays a stroke.
    swept: HashMap<i32, Rc<[Shape]>>,
    /// The merged shapes of each aperture without its discs, for the draws past a sweep budget.
    bodies: HashMap<i32, Rc<[Shape]>>,
    macros: HashMap<String, Macro>,
    clear: bool,
    mirror_x: bool,
    mirror_y: bool,
    rotation: f64,
    scale: f64,
    region: Option<Vec<Contour>>,
    contour: Option<Contour>,
    net: Option<Arc<str>>,
    nets: HashMap<String, Arc<str>>,
    pin: Option<Arc<Pin>>,
    /// Output buffers: the image, then one per open aperture block.
    stack: Vec<Buffer>,
    /// Aperture blocks opened beyond [`MAX_BLOCK_DEPTH`], whose content goes to the enclosing
    /// buffer.
    ignored_blocks: usize,
    blocks: Vec<Buffer>,
    /// The simple shape of each aperture that was flashed.
    looks: HashMap<i32, Rc<Look>>,
    step_repeat: Option<StepRepeat>,
    /// Objects produced so far, in all buffers, and the most allowed.
    emitted: usize,
    max_items: usize,
    /// Geometry the image may still hold (see [`MAX_SEGMENTS`]), and its limit.
    segments_left: usize,
    max_segments: usize,
    /// What macro apertures may still take (see [`MAX_MACRO_SEGMENTS`], [`MAX_MACRO_BYTES`]).
    macro_left: MacroBudget,
    /// Work the exposure of macro and block apertures may still take.
    exposure_left: Budget,
    /// Work the union of what aperture draws sweep may still take: apart from the exposure, so
    /// that costly draws leave the pads alone.
    sweep_left: Budget,
    /// Points convex sweeps may still use (see [`MAX_CONVEX_SWEEP_POINTS`]).
    convex_sweep_left: usize,
    /// Whether a unit and a number format are declared, or their absence was noted.
    unit_known: bool,
    format_known: bool,
    image_negative: bool,
    /// The last operation code (1, 2 or 3), repeated by blocks with coordinates only.
    last_op: i32,
    /// Deprecated `%SF` scale factors (A, B) and `%OF` offset.
    image_scale: (f64, f64),
    image_offset: Point,
    /// Aperture edges the image may still sweep (see [`MAX_SWEEP_EDGES`]).
    sweep_budget: usize,
    warnings: Warnings,
    out: Image,
}

/// The geometry of a shape for [`MAX_SEGMENTS`]: one, plus the segments of a polygon's
/// outline and holes or the points of a polyline.
fn shape_cost(shape: &Shape) -> usize {
    match shape {
        Shape::Polygon(p) => contours_cost(&p.outline, &p.holes),
        Shape::Polyline { points } => points.len().saturating_add(1),
        _ => 1,
    }
}

/// Parses and plots a Gerber file. Never fails: what cannot be read is left out and named in
/// [`Image::warnings`]. Text that is no Gerber file gives an image without items.
pub fn read(text: &str) -> Image {
    read_bytes(text.as_bytes())
}

/// Parses and plots a Gerber file given as bytes. The format is ASCII; a UTF-8 byte order mark
/// is skipped, attribute values are read as UTF-8, or as Latin-1 when the file is not valid UTF-8,
/// and other bytes outside ASCII are ignored with a warning.
pub fn read_bytes(bytes: &[u8]) -> Image {
    read_limited(bytes, Limits::default())
}

/// [`read_bytes`] for one file of a set, whose files together stay inside `budget`. A file that
/// reaches what the files before it left is cut like one that reaches its own limit, with the
/// same warning. The flashes that can be lands come with the image.
pub(crate) fn read_bytes_within(bytes: &[u8], budget: &mut SetBudget) -> (Image, Vec<Flashed>) {
    let limits = Limits::default().with(budget.0, usize::min);
    let (image, left) = read_counted(bytes, limits);
    let used = limits.with(left, usize::saturating_sub);
    budget.0 = budget.0.with(used, usize::saturating_sub);
    image
}

/// What the Gerber files of one set may still take together, in memory and in work: four times
/// the limits of one file at the start. For [`read_bytes_within`].
#[derive(Debug, Clone)]
pub(crate) struct SetBudget(Limits);

impl Default for SetBudget {
    fn default() -> Self {
        let file = Limits::default();
        Self(file.with(file, |n, _| n.saturating_mul(SET_FILES)))
    }
}

impl SetBudget {
    /// A budget for `items` objects and `segments` of geometry, with `work`, from 0 to 1, of the
    /// usual work on apertures.
    pub(crate) fn holding(items: usize, segments: usize, work: f64) -> Self {
        let usual = Self::default().0;
        Self(Limits {
            items,
            segments,
            ..usual.with(usual, |n, _| (n as f64 * work) as usize)
        })
    }

    /// Adds room for as many objects and segments.
    pub(crate) fn allow(&mut self, objects: usize, segments: usize) {
        self.0.items = self.0.items.saturating_add(objects);
        self.0.segments = self.0.segments.saturating_add(segments);
    }

    /// Whether no further object fits.
    pub(crate) fn is_full(&self) -> bool {
        self.0.items == 0 || self.0.segments == 0
    }

    /// The objects, the geometry and the bytes of macros left.
    #[cfg(test)]
    pub(crate) fn left(&self) -> (usize, usize, usize) {
        (self.0.items, self.0.segments, self.0.macro_bytes)
    }
}

/// The expansion limits of one image.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Limits {
    items: usize,
    segments: usize,
    macro_segments: usize,
    macro_bytes: usize,
    exposure: Budget,
    sweep: Budget,
    sweep_edges: usize,
    convex_sweep_points: usize,
}

impl Limits {
    /// Both limits combined one by one.
    fn with(self, other: Self, f: impl Fn(usize, usize) -> usize) -> Self {
        let work = |a: Budget, b: Budget| Budget {
            vertices: f(a.vertices, b.vertices),
            crossings: f(a.crossings, b.crossings),
            pairs: f(a.pairs, b.pairs),
        };
        Self {
            items: f(self.items, other.items),
            segments: f(self.segments, other.segments),
            macro_segments: f(self.macro_segments, other.macro_segments),
            macro_bytes: f(self.macro_bytes, other.macro_bytes),
            exposure: work(self.exposure, other.exposure),
            sweep: work(self.sweep, other.sweep),
            sweep_edges: f(self.sweep_edges, other.sweep_edges),
            convex_sweep_points: f(self.convex_sweep_points, other.convex_sweep_points),
        }
    }
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            items: MAX_ITEMS,
            segments: MAX_SEGMENTS,
            macro_segments: MAX_MACRO_SEGMENTS,
            macro_bytes: MAX_MACRO_BYTES,
            exposure: Budget::new(Budget::MAX_VERTICES),
            sweep: Budget::new(Budget::MAX_VERTICES),
            sweep_edges: MAX_SWEEP_EDGES,
            convex_sweep_points: MAX_CONVEX_SWEEP_POINTS,
        }
    }
}

fn read_limited(bytes: &[u8], limits: Limits) -> Image {
    read_counted(bytes, limits).0.0
}

/// An image with its flashes.
#[cfg(test)]
pub(crate) fn read_flashes(bytes: &[u8]) -> (Image, Vec<Flashed>) {
    read_counted(bytes, Limits::default()).0
}

/// Reads an image, and gives what it left of `limits`.
fn read_counted(bytes: &[u8], limits: Limits) -> ((Image, Vec<Flashed>), Limits) {
    let mut p = Plotter {
        max_items: limits.items,
        segments_left: limits.segments,
        max_segments: limits.segments,
        macro_left: MacroBudget {
            segments: limits.macro_segments,
            bytes: limits.macro_bytes,
        },
        exposure_left: limits.exposure,
        sweep_left: limits.sweep,
        convex_sweep_left: limits.convex_sweep_points,
        unit_known: false,
        format_known: false,
        to_nm: NM_PER_INCH,
        format_x: (2, 4),
        format_y: (2, 4),
        omit_trailing: false,
        incremental: false,
        pos: Point::ZERO,
        interp: Interp::Linear,
        multi_quadrant: true,
        aperture: None,
        apertures: HashMap::new(),
        drill_functions: HashMap::new(),
        drill_function: DrillFunction::default(),
        functions: HashMap::new(),
        function: None,
        flashes: HashMap::new(),
        swept: HashMap::new(),
        bodies: HashMap::new(),
        macros: HashMap::new(),
        clear: false,
        mirror_x: false,
        mirror_y: false,
        rotation: 0.0,
        scale: 1.0,
        region: None,
        contour: None,
        net: None,
        nets: HashMap::new(),
        pin: None,
        stack: vec![Buffer::default()],
        ignored_blocks: 0,
        blocks: Vec::new(),
        looks: HashMap::new(),
        step_repeat: None,
        emitted: 0,
        image_negative: false,
        last_op: 1,
        image_scale: (1.0, 1.0),
        image_offset: Point::ZERO,
        sweep_budget: limits.sweep_edges,
        warnings: Warnings::default(),
        out: Image::default(),
    };
    let text = warning::decode(bytes);
    let bytes = text.as_bytes();
    let ended = p.run(bytes);
    p.finish_step_repeat();
    p.warnings.at = None;
    if !ended && !bytes.trim_ascii().is_empty() {
        p.warnings.warn(
            "gerber.gerber.no-end",
            "the file ends without M02; its end may be missing",
        );
    }
    if p.region.is_some() {
        p.warnings.warn(
            "gerber.gerber.unclosed-region",
            "region without a closing G37 dropped at the end of the file",
        );
    }
    if p.stack.len() > 1 {
        p.warnings.warn(
            "gerber.gerber.unclosed-block",
            "aperture block not closed at the end of the file; its content is dropped",
        );
    }
    let image = p.stack.swap_remove(0);
    p.out.items = image.items;
    p.out.image_negative = p.image_negative;
    p.out.warnings = p.warnings.into_vec_of(bytes);
    let left = Limits {
        items: limits.items.saturating_sub(p.emitted),
        segments: p.segments_left,
        macro_segments: p.macro_left.segments,
        macro_bytes: p.macro_left.bytes,
        exposure: p.exposure_left,
        sweep: p.sweep_left,
        sweep_edges: p.sweep_budget,
        convex_sweep_points: p.convex_sweep_left,
    };
    ((p.out, image.flashes), left)
}

impl Plotter {
    /// Reads the commands up to the end of the program: false when there is none.
    fn run(&mut self, bytes: &[u8]) -> bool {
        let mut i = 0;
        while i < bytes.len() {
            self.warnings.at = Some(i);
            match bytes[i] {
                b'%' => {
                    let end = bytes[i + 1..]
                        .iter()
                        .position(|&b| b == b'%')
                        .map_or(bytes.len(), |e| i + 1 + e);
                    let body = String::from_utf8_lossy(&bytes[i + 1..end]);
                    self.extended(&body);
                    i = end + 1;
                }
                b'\r' | b'\n' | b' ' | b'\t' => i += 1,
                _ => {
                    let end = bytes[i..]
                        .iter()
                        .position(|&b| b == b'*')
                        .map_or(bytes.len(), |e| i + e);
                    let word = bytes[i..end].trim_ascii();
                    if !word.is_empty() && self.word(word) {
                        return true;
                    }
                    i = end + 1;
                }
            }
        }
        false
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
            if cmd.contains(['\r', '\n']) {
                self.command(&cmd.replace(['\r', '\n'], ""));
            } else {
                self.command(cmd);
            }
        }
    }

    fn unsupported(&mut self, cmd: &str) {
        let shown: String = cmd.chars().take(40).collect();
        self.warnings.warn(
            "gerber.gerber.unsupported-command",
            format!("unsupported command %{shown}%"),
        );
    }

    /// Names a command whose value cannot be read, and what is done instead.
    fn unreadable(&mut self, cmd: &str, instead: &str) {
        let shown: String = cmd.chars().take(40).collect();
        self.warnings.warn(
            "gerber.gerber.unreadable-command",
            format!("%{shown}% cannot be read; {instead}"),
        );
    }

    /// Notes once that sizes are used before the file declares their unit.
    fn need_unit(&mut self) {
        if !self.unit_known {
            self.unit_known = true;
            self.warnings.info(
                "gerber.gerber.undeclared-format",
                "no unit (%MO) before the first size or coordinate; read as inches",
            );
        }
    }

    fn command(&mut self, cmd: &str) {
        let Some(code) = cmd.get(..2) else {
            self.unsupported(cmd);
            return;
        };
        let rest = &cmd[2..];
        match code {
            "FS" => {
                // FS[L|T][A|I]X<i><d>Y<i><d>
                let digits = |axis: char| {
                    let mut d = rest.split_once(axis)?.1.chars();
                    let int = d.next()?.to_digit(10)? as usize;
                    let dec = d.next()?.to_digit(10)? as usize;
                    d.next()
                        .is_none_or(|c| !c.is_ascii_digit())
                        .then_some((int, dec))
                };
                let x = digits('X');
                let y = if rest.contains('Y') { digits('Y') } else { x };
                if let (Some(x), Some(y)) = (x, y) {
                    self.omit_trailing = rest.starts_with('T');
                    self.incremental = rest.contains('I') && !rest.contains('A');
                    self.format_x = x;
                    self.format_y = y;
                    self.format_known = true;
                } else {
                    self.unreadable(cmd, "the number format stays as it was");
                }
            }
            "MO" => {
                self.to_nm = if rest.starts_with("MM") {
                    NM_PER_MM
                } else {
                    if !rest.starts_with("IN") {
                        self.unreadable(cmd, "the unit is taken to be the inch");
                    }
                    NM_PER_INCH
                };
                self.unit_known = true;
            }
            "AD" => self.define_aperture(rest),
            "LP" => self.clear = rest.starts_with('C'),
            "LM" => {
                self.mirror_x = rest.contains('X');
                self.mirror_y = rest.contains('Y');
            }
            "LR" => {
                let rotation = finite(rest);
                if rotation.is_none() {
                    self.unreadable(cmd, "apertures are not rotated");
                }
                self.rotation = rotation.unwrap_or(0.0);
            }
            "LS" => {
                // A scale of 0 would make every aperture vanish.
                let scale = finite(rest).filter(|s| *s != 0.0);
                if scale.is_none() {
                    self.unreadable(cmd, "apertures are not scaled");
                }
                let scale = scale.unwrap_or(1.0);
                if scale.abs() > MAX_APERTURE_SCALE {
                    self.warnings.warn(
                        "gerber.gerber.coordinate-range",
                        format!("aperture scale beyond {MAX_APERTURE_SCALE} is clamped"),
                    );
                }
                self.scale = scale.clamp(-MAX_APERTURE_SCALE, MAX_APERTURE_SCALE);
            }
            "SR" => self.step_repeat(rest),
            "AB" => self.aperture_block(rest),
            "TF" => {
                let mut parts = rest.trim_start_matches('.').split(',');
                if let Some(name) = parts.next() {
                    self.out
                        .file_attributes
                        .insert(x2_unescape(name), parts.map(x2_unescape).collect());
                }
            }
            "TO" => {
                let mut parts = rest.split(',');
                let name = parts.next();
                let mut value = || parts.next().map(x2_unescape).filter(|v| !v.is_empty());
                if name == Some(".N") {
                    self.net = value().filter(|n| n != "N/C").map(|n| self.net_name(&n));
                } else if name == Some(".P") {
                    self.pin = value().zip(value()).map(|(designator, number)| {
                        Arc::new(Pin {
                            designator,
                            number,
                            name: value(),
                        })
                    });
                }
            }
            "TD" => {
                if rest.is_empty() || rest == ".N" {
                    self.net = None;
                }
                if rest.is_empty() || rest == ".P" {
                    self.pin = None;
                }
                if rest.is_empty() || rest == ".AperFunction" {
                    self.function = None;
                    self.drill_function = DrillFunction::default();
                }
            }
            "TA" => {
                if let Some(function) = rest.strip_prefix(".AperFunction,") {
                    self.function = Some(x2_unescape(function).into());
                    self.drill_function = DrillFunction {
                        plated: layers::plating_from_function(function),
                        protection: layers::via_type_from_function(function),
                    };
                }
            }
            "IP" => self.image_negative = rest.starts_with("NEG"),
            "SF" => {
                let (a, b) = ab(rest);
                self.image_scale = (a.unwrap_or(1.0), b.unwrap_or(1.0));
            }
            "OF" => {
                let (a, b) = ab(rest);
                self.image_offset = Point::new(
                    to_coord(a.unwrap_or(0.0) * self.to_nm),
                    to_coord(b.unwrap_or(0.0) * self.to_nm),
                );
            }
            "MI" | "IR" | "AS" => {
                let identity = match code {
                    "MI" => ab(rest) == (Some(0.0), Some(0.0)) || rest.is_empty(),
                    "IR" => finite(rest).is_none_or(|r| r == 0.0),
                    _ => rest == "AXBY" || rest.is_empty(),
                };
                if !identity {
                    self.warnings.warn(
                        "gerber.gerber.image-transform",
                        format!("deprecated image transform %{code}{rest}% is ignored"),
                    );
                }
            }
            "IN" | "LN" => {}
            _ => self.unsupported(cmd),
        }
    }

    /// One shared string per net name.
    fn net_name(&mut self, name: &str) -> Arc<str> {
        if let Some(n) = self.nets.get(name) {
            return Arc::clone(n);
        }
        let n: Arc<str> = name.into();
        self.nets.insert(name.to_owned(), Arc::clone(&n));
        n
    }

    fn aperture_block(&mut self, rest: &str) {
        if rest.is_empty() {
            if self.ignored_blocks > 0 {
                self.ignored_blocks -= 1;
                return;
            }
            if self.stack.len() > 1 {
                // A step and repeat opened inside this block ends with it.
                if self
                    .step_repeat
                    .is_some_and(|sr| sr.depth == self.stack.len() - 1)
                {
                    self.finish_step_repeat();
                }
                // The content of a block without a readable number is dropped here.
                if let Some(buffer) = self.stack.pop()
                    && let Some(d) = buffer.block
                {
                    self.blocks.push(buffer);
                    self.forget_aperture(d);
                    self.apertures
                        .insert(d, Aperture::Block(self.blocks.len() - 1));
                }
            }
        } else {
            let d = rest.strip_prefix('D').and_then(|d| d.parse().ok());
            if d.is_none() {
                let shown: String = rest.chars().take(40).collect();
                self.warnings.warn(
                    "gerber.gerber.aperture-parameter",
                    format!("%AB{shown}% has no readable number; the block is dropped"),
                );
            }
            if self.stack.len() > MAX_BLOCK_DEPTH {
                self.ignored_blocks += 1;
                self.warnings.warn(
                    "gerber.gerber.limit",
                    format!("aperture blocks nested deeper than {MAX_BLOCK_DEPTH}; inner blocks are flattened"),
                );
                return;
            }
            self.stack.push(Buffer {
                block: d,
                ..Buffer::default()
            });
        }
    }

    fn define_aperture(&mut self, rest: &str) {
        // D<nn><template>[,<params>]
        let rest = rest.strip_prefix('D').unwrap_or(rest);
        let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
        let Ok(d) = rest[..digits].parse::<i32>() else {
            let shown: String = rest.chars().take(40).collect();
            self.warnings.warn(
                "gerber.gerber.aperture-parameter",
                format!("%ADD{shown}% has no readable number; aperture left undefined"),
            );
            return;
        };
        // A bad replacement must not leave the previous pad or its cached
        // sweep active. Items emitted before this point own their geometry.
        self.forget_aperture(d);
        let def = &rest[digits..];
        let (name, params) = def.split_once(',').unwrap_or((def, ""));
        let Some(vals) = aperture_modifiers(name, params) else {
            self.warnings.warn(
                "gerber.gerber.aperture-parameter",
                format!("missing or invalid numeric modifier in D{d}; aperture left undefined"),
            );
            return;
        };
        // A hole of negative size is no hole; a negative rotation is fine.
        let (sizes, hole) = match name {
            "C" => (1, 1),
            "R" | "O" => (2, 2),
            "P" => (2, 3),
            _ => (0, usize::MAX),
        };
        if vals.iter().take(sizes).any(|&v| v < 0.0) {
            self.warnings.warn(
                "gerber.gerber.aperture-parameter",
                format!("negative size in D{d}; aperture left undefined"),
            );
            return;
        }
        if vals.iter().skip(hole).any(|&v| v < 0.0) {
            self.warnings.warn(
                "gerber.gerber.aperture-parameter",
                format!("negative hole size in D{d}; drawn without the hole"),
            );
        }
        self.need_unit();
        let nm = |i: usize| vals.get(i).map(|v| to_coord(v * self.to_nm));
        let ap = match name {
            "C" => Aperture::Circle {
                diameter: nm(0).unwrap_or(0),
                hole: Hole::from_params(nm(1), nm(2)),
            },
            "R" => Aperture::Rect {
                w: nm(0).unwrap_or(0),
                h: nm(1).unwrap_or(0),
                hole: Hole::from_params(nm(2), nm(3)),
            },
            "O" => Aperture::Obround {
                w: nm(0).unwrap_or(0),
                h: nm(1).unwrap_or(0),
                hole: Hole::from_params(nm(2), nm(3)),
            },
            "P" => Aperture::Polygon {
                diameter: nm(0).unwrap_or(0),
                vertices: vals.get(1).copied().unwrap_or(3.0) as u32,
                rotation: vals.get(2).copied().unwrap_or(0.0),
                hole: Hole::from_params(nm(3), nm(4)),
            },
            _ => {
                let Some(m) = self.macros.get(name) else {
                    self.warnings.warn(
                        "gerber.gerber.unknown-macro",
                        format!("aperture D{d} uses unknown macro {name}"),
                    );
                    return;
                };
                let mut problems = Vec::new();
                let pieces = m.instantiate(&vals, self.to_nm, &mut problems, &mut self.macro_left);
                for p in problems {
                    self.warnings
                        .warn("gerber.gerber.macro", format!("macro {name}: {p}"));
                }
                let Some(pieces) = pieces else {
                    self.macro_limit();
                    return;
                };
                Aperture::Macro(pieces)
            }
        };
        if ap.hole_reaches_out() {
            self.warnings.warn(
                "gerber.gerber.aperture-parameter",
                format!("the hole of D{d} reaches past the aperture; only the aperture is cut"),
            );
        }
        self.apertures.insert(d, ap);
        if self.drill_function != DrillFunction::default() {
            self.drill_functions.insert(d, self.drill_function);
        }
        if let Some(function) = &self.function {
            self.functions.insert(d, Arc::clone(function));
        }
    }

    fn macro_limit(&mut self) {
        self.warnings.warn(
            "gerber.gerber.limit",
            format!(
                "macro apertures hold more than {MAX_MACRO_SEGMENTS} pieces and segments or \
                 evaluate more than {MAX_MACRO_BYTES} bytes; the rest are left undefined"
            ),
        );
    }

    /// The resolved pieces of aperture `d` as shapes, or none, with one warning, when the image
    /// has used up the work allowed for the exposure of its apertures.
    fn resolved_shapes(&mut self, d: i32, pieces: Option<Vec<Exposed>>) -> Rc<[Shape]> {
        let pieces = pieces.unwrap_or_else(|| {
            self.warnings.warn(
                "gerber.gerber.limit",
                format!(
                    "the parts of the apertures take too much work to combine; D{d} is not drawn"
                ),
            );
            Vec::new()
        });
        // Only dark pieces remain once exposure is resolved.
        pieces.into_iter().map(|(p, _)| piece_shape(p)).collect()
    }

    fn forget_aperture(&mut self, d: i32) {
        self.apertures.remove(&d);
        self.drill_functions.remove(&d);
        self.functions.remove(&d);
        self.flashes.remove(&d);
        self.looks.remove(&d);
        self.swept.remove(&d);
        self.bodies.remove(&d);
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
                .take_while(|c| c.is_ascii_digit() || matches!(c, '.' | '-' | '+'))
                .collect();
            finite(&s)
        };
        let x = num('X').unwrap_or(1.0) as u32;
        let y = num('Y').unwrap_or(1.0) as u32;
        let di = to_coord(num('I').unwrap_or(0.0) * self.to_nm * self.image_scale.0);
        let dj = to_coord(num('J').unwrap_or(0.0) * self.to_nm * self.image_scale.1);
        let start = self.current().len();
        self.step_repeat = Some(StepRepeat {
            nx: x.max(1),
            ny: y.max(1),
            di,
            dj,
            depth: self.stack.len() - 1,
            start,
        });
    }

    fn finish_step_repeat(&mut self) {
        let Some(sr) = self.step_repeat.take() else {
            return;
        };
        // Only append to the buffer. Indexing the original range keeps the
        // source stable across reallocations without cloning the entire block.
        let Some(end) = self
            .stack
            .get(sr.depth)
            .map(|buffer| buffer.items.len())
            .filter(|&end| sr.start <= end)
        else {
            self.warnings.warn(
                "gerber.gerber.step-repeat",
                "step and repeat block interleaved with an aperture block; not repeated",
            );
            return;
        };
        if sr.start == end || sr.depth != self.stack.len() - 1 {
            if sr.start != end {
                self.warnings.warn(
                    "gerber.gerber.step-repeat",
                    "step and repeat block interleaved with an aperture block; not repeated",
                );
            }
            return;
        }
        let flashes = &self.stack[sr.depth].flashes;
        let flashes = flashes.partition_point(|f| f.first < sr.start)..flashes.len();
        'copies: for ix in 0..sr.nx {
            for iy in 0..sr.ny {
                if ix == 0 && iy == 0 {
                    continue;
                }
                let d = Point::new(
                    sr.di
                        .saturating_mul(i64::from(ix))
                        .clamp(-COORD_LIMIT, COORD_LIMIT),
                    sr.dj
                        .saturating_mul(i64::from(iy))
                        .clamp(-COORD_LIMIT, COORD_LIMIT),
                );
                let copy = self.stack[sr.depth].items.len();
                for k in sr.start..end {
                    let it = &self.stack[sr.depth].items[k];
                    let c = it.mapped(|s| s.translated(d));
                    if !self.push_item(c) {
                        break 'copies;
                    }
                }
                let buffer = &mut self.stack[sr.depth];
                for k in flashes.clone() {
                    let source = &buffer.flashes[k];
                    let flash = Flashed {
                        first: copy + (source.first - sr.start),
                        at: Point::new(clamp(source.at.x + d.x), clamp(source.at.y + d.y)),
                        ..source.clone()
                    };
                    buffer.flashes.push(flash);
                }
            }
        }
    }

    fn buffer(&mut self) -> &mut Buffer {
        self.stack.last_mut().expect("image buffer")
    }

    fn current(&mut self) -> &mut Vec<Item> {
        &mut self.buffer().items
    }

    /// Adds an object to the current buffer, unless the image already holds [`MAX_ITEMS`]
    /// objects or [`MAX_SEGMENTS`] of geometry.
    fn push_item(&mut self, item: Item) -> bool {
        let cost = shape_cost(&item.shape).saturating_add(item.path.as_ref().map_or(0, shape_cost));
        if !self.has_room(cost) {
            return false;
        }
        self.segments_left -= cost;
        self.emitted += 1;
        self.current().push(item);
        true
    }

    /// Whether the image has room for an object of `cost`; if not, a warning says so.
    fn has_room(&mut self, cost: usize) -> bool {
        // A file of a set may have less than its own limit left.
        if self.emitted >= self.max_items {
            let message = if self.max_items < MAX_ITEMS {
                SET_IS_FULL.to_owned()
            } else {
                format!("more than {MAX_ITEMS} objects; the rest is dropped")
            };
            self.warnings.warn("gerber.gerber.limit", message);
            return false;
        }
        if cost > self.segments_left || self.segments_left == 0 {
            self.segments_left = 0;
            let message = if self.max_segments < MAX_SEGMENTS {
                SET_IS_FULL.to_owned()
            } else {
                format!("more than {MAX_SEGMENTS} vertices; the rest is dropped")
            };
            self.warnings.warn("gerber.gerber.limit", message);
            return false;
        }
        true
    }

    fn aperture_item(&self, shape: Shape, width: Coord, filled: bool) -> Item {
        let drill = self
            .aperture
            .and_then(|d| self.drill_functions.get(&d))
            .copied()
            .unwrap_or_default();
        Item {
            shape,
            width,
            filled,
            region: false,
            clear: self.clear,
            net: self.net.clone(),
            pin: self.pin.clone(),
            function: self.aperture.and_then(|d| self.functions.get(&d)).cloned(),
            protection: drill.protection,
            plated: drill.plated,
            path: None,
        }
    }

    fn push(&mut self, shape: Shape, width: Coord, filled: bool) {
        self.push_item(self.aperture_item(shape, width, filled));
    }

    /// One word block such as `G01X100Y200D01`. Returns true at the end of the program.
    fn word(&mut self, w: &[u8]) -> bool {
        let mut w = w;
        // A sequence number.
        if let [b'N' | b'n', rest @ ..] = w {
            let digits = rest.iter().take_while(|b| b.is_ascii_digit()).count();
            if digits > 0 {
                w = rest[digits..].trim_ascii_start();
            }
        }
        // Deprecated prefixes and modes.
        for prefix in [b"G54", b"G55"] {
            if let Some(r) = w.strip_prefix(prefix) {
                w = r;
            }
        }
        if w.starts_with(b"G04") || w.starts_with(b"G4 ") || w == b"G4" {
            // X2 attributes written as structured comments: `G04 #@! TO.N,GND*`.
            let body = w[if w.starts_with(b"G04") { 3 } else { 2 }..].trim_ascii_start();
            if let Some(attribute) = body.strip_prefix(b"#@!") {
                let attribute = String::from_utf8_lossy(attribute.trim_ascii());
                if ["TF", "TA", "TO", "TD"]
                    .iter()
                    .any(|c| attribute.starts_with(c))
                {
                    self.command(&attribute);
                }
            }
            return false;
        }
        if let Some(m) = w.strip_prefix(b"M").and_then(warning::int::<u32>) {
            // `M02`, `M00` and their short forms end the program: gerbview stops there too.
            return m == 0 || m == 2;
        }
        let mut x = None;
        let mut y = None;
        let mut i = None;
        let mut j = None;
        let mut d = None;
        for (c, num) in warning::words(w) {
            match c {
                b'G' => match warning::int::<u32>(num).unwrap_or(999) {
                    1 => self.interp = Interp::Linear,
                    2 => self.interp = Interp::Cw,
                    3 => self.interp = Interp::Ccw,
                    36 => {
                        if self.region.replace(Vec::new()).is_some() {
                            self.warnings.warn(
                                "gerber.gerber.unclosed-region",
                                "region without a closing G37 dropped before the next G36",
                            );
                        }
                        self.contour = None;
                    }
                    37 => self.end_region(),
                    74 => self.multi_quadrant = false,
                    75 => self.multi_quadrant = true,
                    unit @ (70 | 71) => {
                        self.to_nm = if unit == 70 { NM_PER_INCH } else { NM_PER_MM };
                        self.unit_known = true;
                    }
                    90 => self.incremental = false,
                    91 => self.incremental = true,
                    _ => {}
                },
                b'X' => x = Some(self.coord(num, self.image_scale.0, self.format_x)),
                b'Y' => y = Some(self.coord(num, self.image_scale.1, self.format_y)),
                b'I' => i = Some(self.coord(num, self.image_scale.0, self.format_x)),
                b'J' => j = Some(self.coord(num, self.image_scale.1, self.format_y)),
                b'D' => match warning::int::<i32>(num) {
                    // The aperture holds for an operation in the same block.
                    Some(n) if n >= 10 => {
                        self.aperture = Some(n);
                        d = d.or(Some(n));
                    }
                    n => d = n,
                },
                0 => self.warnings.warn(
                    "gerber.gerber.syntax",
                    "bytes outside ASCII in a command are ignored",
                ),
                _ => {}
            }
        }
        let target = if self.incremental {
            Point::new(
                clamp(self.pos.x + x.unwrap_or(0)),
                clamp(self.pos.y + y.unwrap_or(0)),
            )
        } else {
            Point::new(x.unwrap_or(self.pos.x), y.unwrap_or(self.pos.y))
        };
        let offset =
            (i.is_some() || j.is_some()).then(|| Point::new(i.unwrap_or(0), j.unwrap_or(0)));
        let d = match d {
            Some(op @ 1..=3) => {
                if op != 3 || self.region.is_none() {
                    self.last_op = op;
                }
                Some(op)
            }
            None if x.is_some()
                || y.is_some()
                || offset.is_some() && self.interp != Interp::Linear && self.last_op == 1 =>
            {
                // Deprecated: coordinates without an operation repeat the last one.
                // A circular draw can omit both endpoint coordinates, leaving
                // just the I/J centre offset for a full circle.
                if self.last_op != 1 {
                    self.warnings.warn(
                        "gerber.gerber.modal-operation",
                        format!(
                            "coordinates without an operation code repeat D0{} (deprecated)",
                            self.last_op
                        ),
                    );
                }
                Some(self.last_op)
            }
            other => other,
        };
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
            Some(3) if self.region.is_some() => {
                // Never add a pad or move the pending contour's endpoint.
                self.warnings.warn(
                    "gerber.gerber.region-flash",
                    "flash inside a region ignored",
                );
            }
            Some(3) => {
                self.pos = target;
                let at = self.image_point(target);
                let first = self.current().len();
                self.flash(at);
                self.mark_flash(at, first);
            }
            _ => {}
        }
        false
    }

    /// Decodes a coordinate and applies the deprecated `%SF` scale factor of its axis.
    fn coord(&mut self, s: &[u8], scale: f64, digits: (usize, usize)) -> Coord {
        let v = warning::fixed_point(s, digits.0, digits.1, self.omit_trailing);
        self.need_unit();
        if !self.format_known && !s.contains(&b'.') {
            self.format_known = true;
            self.warnings.info(
                "gerber.gerber.undeclared-format",
                "no number format (%FS) before the first coordinate; read as 2.4",
            );
        }
        let nm = v * self.to_nm * scale;
        if nm.abs() > COORD_LIMIT as f64 {
            self.warnings.warn(
                "gerber.gerber.coordinate-range",
                "coordinates beyond 100 m are clamped",
            );
        }
        to_coord(nm)
    }

    /// Keep modal positions in scaled file coordinates. Apply the image origin
    /// once, when placing a top-level object. Block contents are aperture-local.
    fn image_point(&self, p: Point) -> Point {
        if self.stack.len() > 1 {
            return p;
        }
        Point::new(
            clamp(p.x + self.image_offset.x),
            clamp(p.y + self.image_offset.y),
        )
    }

    /// A D01 draw to `to`. `offset` is the `(I, J)` of the block, `None` when it has neither:
    /// an arc mode block without them, or with zeros, is drawn straight.
    fn interpolate(&mut self, to: Point, offset: Option<Point>) {
        let offset = offset.filter(|&o| o != Point::ZERO);
        let from = self.image_point(self.pos);
        self.pos = to;
        let to = self.image_point(to);
        let arc = match (self.interp, offset) {
            (Interp::Linear, _) | (_, None) => None,
            // In single-quadrant mode an arc is at most 90 degrees: equal ends are a
            // zero-length draw, not a full circle.
            (_, Some(_)) if !self.multi_quadrant && from == to => None,
            (Interp::Cw | Interp::Ccw, Some(offset)) => self.arc_center(from, to, offset),
        };
        if self.region.is_some() {
            if arc.is_none() && from == to {
                return;
            }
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
        let Some(ap) = self.selected_aperture() else {
            return;
        };
        if ap.draw_width() == 0 && !matches!(ap, Aperture::Macro(_) | Aperture::Block(_)) {
            // A zero-size aperture draws nothing: keep the path, not stroked.
            self.warnings.info(
                "gerber.gerber.zero-size-draw",
                "draws with a zero-size aperture carry no image; kept as paths that are not stroked",
            );
            let shape = match arc {
                None if from == to => return,
                None => Shape::Line {
                    start: from,
                    end: to,
                },
                Some(center) => {
                    Shape::arc_from_points(center, from, to, self.interp == Interp::Ccw)
                }
            };
            self.push(shape, NOT_STROKED, false);
            return;
        }
        // A single stroke width works only for a solid circle. Keep the
        // exact straight rectangular hull below and sweep every other shape.
        let sweep_aperture = match ap {
            Aperture::Circle { hole, .. } => hole.is_some_and(Hole::has_area),
            Aperture::Rect { hole, .. } => arc.is_some() || hole.is_some_and(Hole::has_area),
            _ => true,
        };
        if sweep_aperture {
            match arc {
                // A zero-length draw leaves the aperture's own image.
                None if from == to => self.flash(to),
                None => self.sweep(
                    &Shape::Line {
                        start: from,
                        end: to,
                    },
                    &[from, to],
                ),
                Some(center) => {
                    let ccw = self.interp == Interp::Ccw;
                    let shape = Shape::arc_from_points(center, from, to, ccw);
                    let mut path = match shape {
                        Shape::Arc {
                            center,
                            radius,
                            start_angle,
                            sweep,
                        } => {
                            outline::arc_points(center, radius, start_angle, sweep, SWEEP_TOLERANCE)
                        }
                        _ => vec![from, to],
                    };
                    if let Some(first) = path.first_mut() {
                        *first = from;
                    }
                    if let Some(last) = path.last_mut() {
                        *last = to;
                    }
                    self.sweep(&shape, &path);
                }
            }
            return;
        }
        let width = to_coord(ap.draw_width() as f64 * self.scale.abs());
        match arc {
            None if from == to => {
                if matches!(ap, Aperture::Circle { .. }) {
                    self.push(
                        Shape::Circle {
                            center: to,
                            radius: width / 2,
                        },
                        0,
                        true,
                    );
                } else {
                    // A zero-length draw leaves the aperture's own image.
                    self.flash(to);
                }
            }
            None => match ap {
                Aperture::Rect { w, h, .. } => {
                    // A rectangle swept along a line: the hull of the transformed rectangle at
                    // both ends.
                    let (hw, hh) = (w / 2, h / 2);
                    let corner = [
                        self.place_point(Point::new(-hw, -hh), Point::ZERO),
                        self.place_point(Point::new(hw, -hh), Point::ZERO),
                        self.place_point(Point::new(hw, hh), Point::ZERO),
                        self.place_point(Point::new(-hw, hh), Point::ZERO),
                    ];
                    let corners = |p: Point| corner.map(|c| c + p);
                    let pts: Vec<Point> = corners(from).into_iter().chain(corners(to)).collect();
                    let hull = convex_hull(pts);
                    let shape = Shape::Polygon(Polygon::simple(Contour::from_points(&hull)));
                    self.push_item(Item {
                        path: Some(Shape::Line {
                            start: from,
                            end: to,
                        }),
                        ..self.aperture_item(shape, 0, true)
                    });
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

    /// The dark shapes of aperture `d` once its exposure is resolved, worked out at first use.
    /// A block's pieces are the areas of its objects, each dark or clear as the block drew it.
    fn swept_shapes(&mut self, d: i32) -> Option<Rc<[Shape]>> {
        if let Some(p) = self.swept.get(&d) {
            return Some(Rc::clone(p));
        }
        let pieces = match self.apertures.get(&d)? {
            Aperture::Block(b) => {
                let mut pieces = Vec::with_capacity(self.blocks[*b].items.len());
                for it in &self.blocks[*b].items {
                    append_item_pieces(it, &mut pieces);
                }
                pieces
            }
            ap => ap.pieces(),
        };
        let pieces = aperture::resolve_exposure(pieces, &mut self.exposure_left)
            .and_then(|pieces| aperture::untangle(pieces, &mut self.exposure_left));
        let shapes = self.resolved_shapes(d, pieces);
        self.swept.insert(d, Rc::clone(&shapes));
        Some(shapes)
    }

    /// The shapes `swept` of aperture `d` but its discs, merged at first use.
    fn merged_bodies(&mut self, d: i32, swept: &[Shape]) -> Rc<[Shape]> {
        if let Some(b) = self.bodies.get(&d) {
            return Rc::clone(b);
        }
        let pieces = swept
            .iter()
            .filter_map(|s| match s {
                Shape::Polygon(p) => Some(Piece::Outline {
                    outline: p.outline.clone(),
                    holes: p.holes.clone(),
                }),
                _ => None,
            })
            .map(|piece| (piece, true))
            .collect();
        let pieces = aperture::merge_pieces(pieces, &mut self.exposure_left);
        let bodies = self.resolved_shapes(d, pieces);
        self.bodies.insert(d, Rc::clone(&bodies));
        bodies
    }

    /// A complex aperture draw along `drawn` (a line or an arc), flattened to
    /// `path` (two or more points): the area the aperture covers as it moves. The
    /// specification deprecates such draws; they are shown, with one note. A disc of the
    /// aperture becomes a stroke of `drawn` as wide as the disc. Other pieces give filled
    /// polygons (see [`Self::swept_union`]), or stay as they are at the ends of the draw when
    /// that takes too much work.
    fn sweep(&mut self, drawn: &Shape, path: &[Point]) {
        let Some(d) = self.aperture else {
            return;
        };
        if !self.has_room(0) {
            return;
        }
        let Some(shapes) = self.swept_shapes(d) else {
            return;
        };
        self.warnings.info(
            "gerber.gerber.aperture-draw",
            "complex aperture draws are shown as the area the aperture sweeps",
        );
        // The first body keeps the drawn path, unless a stroke of it was pushed already.
        let mut drawn_path = Some(drawn.clone());
        for shape in shapes.iter() {
            if !matches!(shape, Shape::Circle { .. }) {
                continue;
            }
            let Shape::Circle { center, radius } = self.place(shape, Point::ZERO) else {
                continue;
            };
            if radius <= 0 {
                continue;
            }
            let item =
                self.aperture_item(drawn.translated(center), radius.saturating_mul(2), false);
            if !self.push_item(item) {
                return;
            }
            // The stroke already carries the drawn path.
            drawn_path = None;
        }
        if shapes.iter().all(|s| matches!(s, Shape::Circle { .. })) {
            return;
        }
        if let Some(areas) = self.swept_union(&shapes, path) {
            let contour = |r: &Vec<[f64; 2]>| {
                Contour::from_points(
                    &r.iter()
                        .map(|&[x, y]| warning::point(x, y))
                        .collect::<Vec<_>>(),
                )
            };
            for area in areas {
                let Some((outer, holes)) = area.split_first() else {
                    continue;
                };
                let polygon = Polygon {
                    outline: contour(outer),
                    holes: holes.iter().map(contour).collect(),
                };
                if !self.push_body(polygon, &mut drawn_path) {
                    return;
                }
            }
            return;
        }
        // Too much work: a convex part sweeps straight from end to end, any other shows at the
        // two ends of the draw. Nothing is combined, so the cost is that of the objects added.
        let (from, to) = (path[0], path[path.len() - 1]);
        for body in self.merged_bodies(d, &shapes).iter() {
            let Shape::Polygon(body) = self.place(body, Point::ZERO) else {
                continue;
            };
            let len = flat_len_all(&body.outline, &[], SWEEP_TOLERANCE);
            if body.holes.is_empty() && self.sweep_left.spend(len).is_some() {
                let ring = body.outline.flatten(SWEEP_TOLERANCE);
                if ring.len() >= 3 && is_convex(&ring) {
                    let hull = convex_hull(copies(&ring, from, to));
                    let hull = Polygon::simple(Contour::from_points(&hull));
                    if !self.push_body(hull, &mut drawn_path) {
                        return;
                    }
                    continue;
                }
            }
            for at in [Some(from), (to != from).then_some(to)]
                .into_iter()
                .flatten()
            {
                let mut copy = body.clone();
                copy.outline.translate(at);
                for hole in &mut copy.holes {
                    hole.translate(at);
                }
                if !self.push_body(copy, &mut drawn_path) {
                    return;
                }
            }
        }
    }

    /// Adds a filled body of a draw; the first one takes the drawn path.
    fn push_body(&mut self, body: Polygon, drawn_path: &mut Option<Shape>) -> bool {
        self.push_item(Item {
            path: drawn_path.take(),
            ..self.aperture_item(Shape::Polygon(body), 0, true)
        })
    }

    /// The area the polygons of `shapes` cover as they move along `path`: the union of each
    /// one at the start and of the edges that lead its way, swept along every path segment (for
    /// a convex one, the hull of its two end copies per segment). What a piece covers later it
    /// entered through such an edge, so this is exact for straight paths; arcs are flattened within [`SWEEP_TOLERANCE`]. `None`, with a warning, when it
    /// takes more work than the image has left.
    fn swept_union(&mut self, shapes: &[Shape], path: &[Point]) -> Option<Vec<Area>> {
        use i_overlay::core::fill_rule::FillRule;
        use i_overlay::float::simplify::SimplifyShape;

        // What it takes to place and flatten the shapes, asked before doing so.
        let polygons = shapes.iter().filter_map(|s| match s {
            Shape::Polygon(p) => Some(p),
            _ => None,
        });
        let points = polygons
            .map(|p| flat_len_all(&p.outline, &p.holes, SWEEP_TOLERANCE))
            .fold(0, usize::saturating_add);
        if points > MAX_HELD_VERTICES || self.sweep_left.spend(points).is_none() {
            self.sweep_limit();
            return None;
        }
        // Rings of the transformed pieces at the origin: the outline counter-clockwise, holes
        // clockwise, so that each copy winds exactly once over its own area.
        let mut pieces: Vec<(Vec<Vec<Point>>, bool)> = Vec::new();
        let mut convex_points = 0_usize;
        let mut other_points = 0_usize;
        for shape in shapes {
            let Shape::Polygon(p) = self.place(shape, Point::ZERO) else {
                continue;
            };
            let rings: Vec<Vec<Point>> = std::iter::once(&p.outline)
                .chain(&p.holes)
                .enumerate()
                .map(|(k, c)| {
                    let mut pts = c.flatten(SWEEP_TOLERANCE);
                    if (signed_area(&pts) > 0.0) != (k == 0) {
                        pts.reverse();
                    }
                    pts
                })
                .filter(|r| r.len() >= 3)
                .collect();
            if rings.first().is_none_or(|r| signed_area(r) <= 0.0) {
                continue;
            }
            let points: usize = rings.iter().map(Vec::len).sum();
            let convex = matches!(rings.as_slice(), [ring] if is_convex(ring));
            let sum = if convex {
                &mut convex_points
            } else {
                &mut other_points
            };
            *sum = sum.saturating_add(points);
            pieces.push((rings, convex));
        }
        // A convex piece sweeps the hull of its two end copies per segment. Another piece needs
        // its copy at the start, and at most a quad per edge and segment.
        let convex_cost = convex_points.saturating_mul(2 * (path.len() - 1));
        let other_cost = other_points.saturating_mul(path.len());
        if convex_cost > self.convex_sweep_left {
            self.convex_sweep_left = 0;
            self.warnings.warn(
                "gerber.gerber.limit",
                format!(
                    "convex aperture draws sweep more than {MAX_CONVEX_SWEEP_POINTS} points; \
                     the rest sweep straight from end to end"
                ),
            );
            return None;
        }
        if other_cost > self.sweep_budget {
            self.sweep_budget = 0;
            self.sweep_limit();
            return None;
        }
        if convex_cost > MAX_HELD_VERTICES {
            self.sweep_limit();
            return None;
        }
        self.convex_sweep_left -= convex_cost;
        self.sweep_budget -= other_cost;
        let xy = |p: Point| [p.x as f64, p.y as f64];
        let mut subject: Vec<Area> = Vec::new();
        for (rings, convex) in &pieces {
            if let ([ring], true) = (rings.as_slice(), convex) {
                for seg in path.windows(2) {
                    let hull = convex_hull(copies(ring, seg[0], seg[1]));
                    subject.push(vec![hull.iter().map(|&v| xy(v)).collect()]);
                }
                continue;
            }
            subject.push(
                rings
                    .iter()
                    .map(|r| r.iter().map(|&q| xy(q + path[0])).collect())
                    .collect(),
            );
            for seg in path.windows(2) {
                let (p, q) = (seg[0], seg[1]);
                for r in rings {
                    for (k, &u) in r.iter().enumerate() {
                        let w = r[(k + 1) % r.len()];
                        let mut quad = [u + p, w + p, w + q, u + q];
                        // The area lies to the left of every edge, so an edge that leads
                        // sweeps clockwise. Behind the others is only what was covered before.
                        if signed_area(&quad) > -1.0 {
                            continue;
                        }
                        quad.reverse();
                        subject.push(vec![quad.iter().map(|&v| xy(v)).collect()]);
                    }
                }
            }
        }
        if self.sweep_left.spend_crossings(&[&subject]).is_none() {
            self.warnings.warn(
                "gerber.gerber.limit",
                "the area of an aperture draw takes too much work to combine; it only shows the \
                 aperture at its ends",
            );
            return None;
        }
        Some(subject.simplify_shape(FillRule::NonZero))
    }

    fn sweep_limit(&mut self) {
        self.warnings.warn(
            "gerber.gerber.limit",
            format!(
                "aperture draws sweep more than {MAX_SWEEP_EDGES} edges; the rest only show the aperture at their ends"
            ),
        );
    }

    /// The selected aperture's draw width and rectangle size, with one warning per missing
    /// D code.
    fn selected_aperture(&mut self) -> Option<Aperture> {
        let Some(d) = self.aperture else {
            self.warnings.warn(
                "gerber.gerber.no-aperture",
                "draw or flash before any aperture is selected",
            );
            return None;
        };
        let ap = self.apertures.get(&d).map(|ap| match ap {
            // Only the size matters for a draw: do not copy macro pieces.
            Aperture::Macro(_) => Aperture::Macro(Vec::new()),
            other => other.clone(),
        });
        if ap.is_none() {
            self.warnings.warn(
                "gerber.gerber.undefined-aperture",
                format!("aperture D{d} is used but not defined"),
            );
        }
        ap
    }

    /// The arc center for a draw from `from` to `to` with offset `(I, J)`; `None` when no
    /// single-quadrant centre fits.
    fn arc_center(&self, from: Point, to: Point, offset: Point) -> Option<Point> {
        if self.multi_quadrant {
            return Some(from + offset);
        }
        // Single quadrant: offsets are unsigned; pick the center with the best matching radii
        // among those that give an arc in the right direction. A quarter arc written with
        // rounded coordinates sweeps a little over 90 degrees, so only arcs over half a turn
        // are ruled out: the mirror centres then either sweep 270 degrees or more or have
        // radii far apart. Without any candidate the draw is straight.
        let ccw = self.interp == Interp::Ccw;
        let mut best: Option<(f64, Point)> = None;
        for (sx, sy) in [(1, 1), (1, -1), (-1, 1), (-1, -1)] {
            let c = Point::new(from.x + sx * offset.x.abs(), from.y + sy * offset.y.abs());
            let s = sweep(from, to, c, ccw).abs();
            if s > 180.0 {
                continue;
            }
            let err = (from.distance(c) - to.distance(c)).abs();
            if best.is_none_or(|(e, _)| err < e) {
                best = Some((err, c));
            }
        }
        best.map(|b| b.1)
    }

    fn end_region(&mut self) {
        let Some(mut contours) = self.region.take() else {
            self.warnings.warn(
                "gerber.gerber.unmatched-region-end",
                "G37 without a matching G36 ignored",
            );
            return;
        };
        if let Some(c) = self.contour.take()
            && !c.segments.is_empty()
        {
            contours.push(c);
        }
        for c in contours {
            let item = Item {
                shape: Shape::Polygon(Polygon::simple(c)),
                width: 0,
                filled: true,
                region: true,
                clear: self.clear,
                net: self.net.clone(),
                pin: self.pin.clone(),
                function: self.function.clone(),
                protection: None,
                plated: None,
                path: None,
            };
            if !self.push_item(item) {
                break;
            }
        }
    }

    fn flash(&mut self, at: Point) {
        let Some(d) = self.aperture else {
            self.warnings.warn(
                "gerber.gerber.no-aperture",
                "draw or flash before any aperture is selected",
            );
            return;
        };
        let Some(ap) = self.apertures.get(&d) else {
            self.warnings.warn(
                "gerber.gerber.undefined-aperture",
                format!("aperture D{d} is used but not defined"),
            );
            return;
        };
        if let Aperture::Block(b) = *ap {
            if !self.has_room(0) {
                return;
            }
            let first = self.current().len();
            for k in 0..self.blocks[b].items.len() {
                let source = &self.blocks[b].items[k];
                let mut it = source.mapped(|s| self.place(s, at));
                if it.width > 0 {
                    it.width = to_coord(it.width as f64 * self.scale.abs());
                }
                it.clear ^= self.clear;
                if it.net.is_none() {
                    it.net.clone_from(&self.net);
                }
                if it.pin.is_none() {
                    it.pin.clone_from(&self.pin);
                }
                if !self.push_item(it) {
                    break;
                }
            }
            self.mark_block(b, at, first);
            return;
        }
        // Same aperture, same pieces: work them out once, then only place them.
        let shapes = if let Some(s) = self.flashes.get(&d) {
            Rc::clone(s)
        } else {
            let pieces = aperture::merge_pieces(ap.pieces(), &mut self.exposure_left);
            let shapes = self.resolved_shapes(d, pieces);
            self.flashes.insert(d, Rc::clone(&shapes));
            shapes
        };
        if !self.has_room(0) {
            return;
        }
        for shape in shapes.iter() {
            let item = self.aperture_item(self.place(shape, at), 0, true);
            if !self.push_item(item) {
                break;
            }
        }
    }

    /// Notes that the objects from `first` on are one flash, when it can be a land.
    fn mark_flash(&mut self, at: Point, first: usize) {
        let count = self.current().len() - first;
        let Some(d) = self.aperture.filter(|_| count > 0 && !self.clear) else {
            return;
        };
        let function = self.functions.get(&d);
        if function.is_some_and(|f| layers::land_from_function(f).is_none()) {
            return;
        }
        let look = match (self.looks.get(&d), self.apertures.get(&d)) {
            (Some(look), _) => Rc::clone(look),
            // The flashes in a block are marked on their own.
            (None, None | Some(Aperture::Block(_))) => return,
            (None, Some(aperture)) => {
                let shapes = self.flashes.get(&d).map_or(&[][..], |s| s);
                let look = Rc::new(Look::of(aperture, shapes));
                self.looks.insert(d, Rc::clone(&look));
                look
            }
        };
        let flash = Flashed {
            first,
            count,
            at,
            rotation: self.turned(look.angle),
            scale: self.scale.abs(),
            look,
        };
        self.buffer().flashes.push(flash);
    }

    /// Notes the flashes of block `b`, whose copy at `at` starts with the object `first`. Those that no longer fit
    /// into the image are left out.
    fn mark_block(&mut self, b: usize, at: Point, first: usize) {
        if self.clear {
            return;
        }
        let end = self.current().len();
        for k in 0..self.blocks[b].flashes.len() {
            let source = &self.blocks[b].flashes[k];
            let flash = Flashed {
                first: first + source.first,
                count: source.count,
                at: self.place_point(source.at, at),
                rotation: self.turned(source.rotation),
                scale: source.scale * self.scale.abs(),
                look: Rc::clone(&source.look),
            };
            if flash.first + flash.count > end {
                break;
            }
            self.buffer().flashes.push(flash);
        }
    }

    /// An angle under the aperture transformations.
    fn turned(&self, angle: f64) -> f64 {
        let angle = if self.mirror_x == self.mirror_y {
            angle
        } else {
            -angle
        };
        normalize_degrees(angle + self.rotation) + 0.0
    }

    /// The aperture transformation's factors along X and Y: the `%LS` scale, negated on a
    /// mirrored axis.
    fn mirror_scale(&self) -> (f64, f64) {
        let sign = |mirrored: bool| if mirrored { -self.scale } else { self.scale };
        (sign(self.mirror_x), sign(self.mirror_y))
    }

    /// Applies the aperture transformations to a point (mirror and scale, then rotate) and
    /// moves it to `at`.
    fn place_point(&self, p: Point, at: Point) -> Point {
        let (sx, sy) = self.mirror_scale();
        let q =
            warning::point(p.x as f64 * sx, p.y as f64 * sy).rotated(Point::ZERO, self.rotation);
        Point::new(clamp(q.x + at.x), clamp(q.y + at.y))
    }

    /// Applies the aperture transformations to a shape (the model's `Shape::scaled` for mirror
    /// and scale, then `Shape::mapped` for the rotation) and moves it to `at`.
    fn place(&self, s: &Shape, at: Point) -> Shape {
        let (sx, sy) = self.mirror_scale();
        let rotation = self.rotation;
        if (sx, sy, rotation) == (1.0, 1.0, 0.0) {
            // Nearly every flash: one copy of the shape instead of two.
            let moved = |p: Point| Point::new(clamp(p.x + at.x), clamp(p.y + at.y));
            return s.mapped(moved, 0.0, false);
        }
        s.scaled(sx, sy, outline::DEFAULT_TOLERANCE as f64).mapped(
            |p| {
                let q = p.rotated(Point::ZERO, rotation);
                Point::new(clamp(q.x + at.x), clamp(q.y + at.y))
            },
            rotation,
            false,
        )
    }
}

/// The points of `ring` moved to `from` and to `to`.
fn copies(ring: &[Point], from: Point, to: Point) -> Vec<Point> {
    let at = |p: Point| ring.iter().map(move |&v| v + p);
    at(from).chain(at(to)).collect()
}

/// Whether a closed ring of points is convex: it turns one way only, once around.
fn is_convex(ring: &[Point]) -> bool {
    let n = ring.len();
    let mut sign = None;
    let mut turning = 0.0_f64;
    for k in 0..n {
        let (a, b, c) = (ring[k], ring[(k + 1) % n], ring[(k + 2) % n]);
        let (ux, uy) = (i128::from(b.x - a.x), i128::from(b.y - a.y));
        let (vx, vy) = (i128::from(c.x - b.x), i128::from(c.y - b.y));
        let cross = ux * vy - uy * vx;
        if cross == 0 {
            continue;
        }
        if *sign.get_or_insert(cross > 0) != (cross > 0) {
            return false;
        }
        turning += (cross as f64).atan2((ux * vx + uy * vy) as f64);
    }
    turning.abs() < std::f64::consts::TAU + 0.1
}

/// A flashed piece as a shape, before the aperture transformations.
fn piece_shape(piece: Piece) -> Shape {
    match piece {
        Piece::Circle { center, radius } => Shape::Circle { center, radius },
        Piece::Outline { outline, holes } => Shape::Polygon(Polygon { outline, holes }),
    }
}

/// Append the filled areas of one block object in exposure order. A stroked
/// line becomes a stadium and a stroked arc a band with round ends.
fn append_item_pieces(it: &Item, pieces: &mut Vec<Exposed>) {
    let h = it.width / 2;
    let piece = match &it.shape {
        Shape::Circle { center, radius } if it.filled => Some(Piece::Circle {
            center: *center,
            radius: *radius,
        }),
        Shape::Polygon(p) if it.filled => Some(Piece::Outline {
            outline: p.outline.clone(),
            holes: p.holes.clone(),
        }),
        _ if it.filled || h <= 0 => None,
        &Shape::Line { start, end } => Some(stadium(start, end, it.width)),
        &Shape::Arc {
            center,
            radius,
            sweep,
            ..
        } if sweep.abs() >= 360.0 => {
            // A closed stroke has no caps. Keep the hole separate, otherwise
            // the chord joining the two loops can contribute to the sweep.
            if radius <= h {
                Some(Piece::Circle {
                    center,
                    radius: radius + h,
                })
            } else {
                Some(Piece::Outline {
                    outline: Contour::circle(center, radius + h),
                    holes: vec![Contour::circle(center, radius - h)],
                })
            }
        }
        &Shape::Arc {
            center,
            radius,
            start_angle,
            sweep,
        } => {
            let at = |r: Coord, a: f64| {
                let (sin, cos) = a.to_radians().sin_cos();
                warning::point(
                    center.x as f64 + r as f64 * cos,
                    center.y as f64 + r as f64 * sin,
                )
            };
            let end_angle = start_angle + sweep;
            let start = at(radius, start_angle);
            let end = at(radius, end_angle);
            if radius <= h || (sweep.abs() > 180.0 && start.distance(end) <= 2.0 * h as f64) {
                // Negative inner radii and overlapping end caps would create
                // a self-intersecting outline. Use a sector and two discs of
                // the same polarity so either a dark or a clear arc composes.
                for center in [start, end] {
                    pieces.push((Piece::Circle { center, radius: h }, !it.clear));
                }
                let inner = (radius - h).max(0);
                let outer_start = at(radius + h, start_angle);
                let mut segments = vec![
                    PathSegment::Arc {
                        center,
                        to: at(radius + h, end_angle),
                        sweep,
                    },
                    PathSegment::Line {
                        to: at(inner, end_angle),
                    },
                ];
                if inner > 0 {
                    segments.push(PathSegment::Arc {
                        center,
                        to: at(inner, start_angle),
                        sweep: -sweep,
                    });
                }
                segments.push(PathSegment::Line { to: outer_start });
                pieces.push((
                    Piece::Outline {
                        outline: Contour {
                            start: outer_start,
                            segments,
                        },
                        holes: Vec::new(),
                    },
                    !it.clear,
                ));
                return;
            }
            let cap = 180.0_f64.copysign(sweep);
            let outline = Contour {
                start: at(radius + h, start_angle),
                segments: vec![
                    PathSegment::Arc {
                        center,
                        to: at(radius + h, end_angle),
                        sweep,
                    },
                    PathSegment::Arc {
                        center: end,
                        to: at(radius - h, end_angle),
                        sweep: cap,
                    },
                    PathSegment::Arc {
                        center,
                        to: at(radius - h, start_angle),
                        sweep: -sweep,
                    },
                    PathSegment::Arc {
                        center: start,
                        to: at(radius + h, start_angle),
                        sweep: cap,
                    },
                ],
            };
            Some(Piece::Outline {
                outline,
                holes: Vec::new(),
            })
        }
        _ => None,
    };
    if let Some(piece) = piece {
        pieces.push((piece, !it.clear));
    }
}

/// The `A` and `B` values of a deprecated image command such as `SFA1.5B0.5`.
fn ab(rest: &str) -> (Option<f64>, Option<f64>) {
    let value = |key: char| {
        let i = rest.find(key)?;
        let s: String = rest[i + 1..]
            .chars()
            .take_while(|c| c.is_ascii_digit() || matches!(c, '.' | '-' | '+'))
            .collect();
        finite(&s)
    };
    (value('A'), value('B'))
}

/// Standard templates require a diameter, two dimensions or a diameter
/// and a vertex count. Internal optional slots (polygon rotation or macro
/// variables) default to zero. Trailing empty slots are absent: a single
/// hole diameter followed by an X still describes a round hole.
fn aperture_modifiers(name: &str, params: &str) -> Option<Vec<f64>> {
    let required = match name {
        "C" => 1,
        "R" | "O" | "P" => 2,
        _ => 0,
    };
    let params = params.trim_end_matches(|c: char| matches!(c, 'X' | 'x') || c.is_whitespace());
    let mut values = Vec::new();
    if !params.is_empty() {
        for (i, param) in params.split(['X', 'x']).enumerate() {
            let value = if i >= required && param.trim().is_empty() {
                0.0
            } else {
                finite(param)?
            };
            values.push(value);
        }
    }
    (values.len() >= required).then_some(values)
}

/// Clamps a coordinate to the accepted range.
fn clamp(v: Coord) -> Coord {
    v.clamp(-COORD_LIMIT, COORD_LIMIT)
}

fn sweep(from: Point, to: Point, center: Point, ccw: bool) -> f64 {
    match Shape::arc_from_points(center, from, to, ccw) {
        Shape::Arc { sweep, .. } => sweep,
        _ => 0.0,
    }
}

/// Decodes the `\uXXXX` and `\UXXXXXXXX` escapes of an X2 attribute field (the writer escapes
/// `\ % * ,` and, in KiCad, every non-ASCII character). A UTF-16 surrogate pair becomes one
/// character; a control character is dropped, as in gerbview; a malformed escape stays as
/// written.
fn x2_unescape(text: &str) -> String {
    /// The value and the length of the escape `s` starts with.
    fn unit(s: &str) -> Option<(u32, usize)> {
        let (hex, len) = if let Some(hex) = s.strip_prefix("\\u") {
            (hex.get(..4)?, 6)
        } else {
            (s.strip_prefix("\\U")?.get(..8)?, 10)
        };
        hex.bytes()
            .all(|b| b.is_ascii_hexdigit())
            .then(|| u32::from_str_radix(hex, 16).ok())
            .flatten()
            .map(|code| (code, len))
    }
    /// The character code and the length of the escape, or pair of escapes, `s` starts with.
    fn escape(s: &str) -> Option<(u32, usize)> {
        let (hi, len) = unit(s)?;
        if (0xD800..0xDC00).contains(&hi)
            && let Some((lo, more)) =
                unit(&s[len..]).filter(|(lo, _)| (0xDC00..0xE000).contains(lo))
        {
            let code = 0x10000 + ((hi - 0xD800) << 10) + (lo - 0xDC00);
            return Some((code, len + more));
        }
        Some((hi, len))
    }
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find('\\') {
        out.push_str(&rest[..at]);
        rest = &rest[at..];
        // A malformed escape: its backslash is an ordinary character.
        let (code, used) = escape(rest).unwrap_or((u32::from('\\'), 1));
        match char::from_u32(code) {
            Some(c) if c >= ' ' => out.push(c),
            Some(_) => {}
            // A lone surrogate is not a character: keep the escape.
            None => out.push_str(&rest[..used]),
        }
        rest = &rest[used..];
    }
    out.push_str(rest);
    out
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
    fn unreadable_format_preserves_both_axes_zero_suppression_and_distance_mode() {
        for bad in ["FSLAX", "FSLAX35Y", "FSLAX35Y3?", "FSLAX35Y333"] {
            let img = read(&format!(
                "%FSTIX23Y34*%%MOMM*%%ADD10C,1*%D10*X01Y001D02*%{bad}*%X02Y003D03*M02*"
            ));
            assert_eq!(
                img.items[0].shape.bbox().center(),
                Point::from_mm(3., 4.),
                "{bad}"
            );
            assert_eq!(img.warnings.len(), 1, "{bad}");
            assert_eq!(img.warnings[0].code, "gerber.gerber.unreadable-command");
        }
        let img = read("%FSTIX*%%MOMM*%%ADD10C,1*%D10*X10000Y20000D03*M02*");
        assert_eq!(img.items[0].shape.bbox().center(), Point::from_mm(1., 2.));
        assert_eq!(img.warnings[1].code, "gerber.gerber.undeclared-format");

        let img = read("%FSLAX33*%%MOMM*%%ADD10C,1*%D10*X1000Y2000D03*M02*");
        assert_eq!(img.items[0].shape.bbox().center(), Point::from_mm(1., 2.));
        assert_eq!(img.warnings, []);
    }

    #[test]
    fn per_axis_format_applies_to_positions_and_arc_offsets() {
        let img = read(
            "%FSLAX24Y33*%%MOMM*%%ADD10C,0.1*%D10*X10000Y1000D02*G75*G03X20000Y2000I0J1000D01*M02*",
        );
        let Shape::Arc {
            center,
            radius,
            sweep,
            ..
        } = img.items[0].shape
        else {
            panic!()
        };
        assert_eq!(center, Point::from_mm(1.0, 2.0));
        assert_eq!(radius, 1_000_000);
        assert!((sweep - 90.0).abs() < 1e-6);
        let img = read("%FSTAX23Y34*%%MOMM*%%ADD10C,0.1*%D10*X01Y001D02*X02Y002D01*M02*");
        let Shape::Line { start, end } = img.items[0].shape else {
            panic!()
        };
        assert_eq!(start, Point::from_mm(1.0, 1.0));
        assert_eq!(end, Point::from_mm(2.0, 2.0));
    }

    #[test]
    fn step_and_repeat_copies() {
        let img = read("%FSLAX24Y24*%%MOMM*%%ADD10C,1*%%SRX2Y3I+5.0J+5.0*%D10*X0Y0D03*%SR*%M02*");
        assert_eq!(img.items.len(), 6);
        assert_eq!(img.items[5].shape.bbox().min, Point::from_mm(4.5, 9.5));
    }

    #[test]
    fn repeated_aperture_blocks_preserve_holes_attributes_and_order() {
        let img = read(
            "%FSLAX24Y24*%%MOMM*%%ADD10R,2X1X0.4*%%ABD20*%D10*X0Y0D03*\
            %LPC*%X10000Y0D03*%LPD*%%AB*%%TO.N,GND*%%SRX3Y1I5J0*%D20*X0Y0D03*%SR*%M02*",
        );
        assert!(img.warnings.is_empty(), "{:?}", img.warnings);
        assert_eq!(img.items.len(), 6);
        for (k, item) in img.items.iter().enumerate() {
            assert_eq!(item.net.as_deref(), Some("GND"));
            assert_eq!(item.clear, k % 2 == 1);
            let Shape::Polygon(p) = &item.shape else {
                panic!()
            };
            let x = (k / 2 * 5 + k % 2) as i64 * 1_000_000;
            assert_eq!(p.outline.bbox().min.x, x - 1_000_000);
            assert_eq!(p.holes[0].bbox().min.x, x - 200_000);
        }
    }
}

#[cfg(test)]
mod guard_tests {
    use super::*;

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
            .map(|t| crate::summary::hash(&crate::summary::image(&read(t))))
            .collect();
        assert_eq!(
            got,
            vec![
                0xaa66_7a09_ac10_3611,
                0x5cbf_9c90_31a5_c5f9,
                0x7b3d_e684_a145_0c4e
            ],
            "{got:#x?}"
        );
    }
}

#[cfg(test)]
mod robustness_tests {
    //! Malformed or hostile inputs (GB3, GB8, GB9, GB25, GB28): no panic, bounded output, one
    //! warning per kind.
    use super::*;
    use std::fmt::Write as _;

    fn codes(img: &Image) -> Vec<&str> {
        img.warnings.iter().map(|w| &*w.code).collect()
    }

    #[test]
    fn non_ascii_bytes_and_a_bom_do_not_panic() {
        let img = read("\u{feff}%FSLAX24Y24*%\n%MOMM*%\n%ADD10C,1*%\nD10*\nX0Y0D03*\nM02*\n");
        assert_eq!(img.items.len(), 1);
        assert!(img.warnings.is_empty(), "{:?}", img.warnings);
        let img = read("%FSLAX24Y24*%\n%MOMM*%\n%L\u{e9}*%\nM02*\n");
        assert_eq!(codes(&img), ["gerber.gerber.unsupported-command"]);
        let img = read("%FSLAX24Y24*%\n%MOMM*%\n%ADD10C,1*%\nD10*\nX0Y0D03*\nR\u{e9}v B*\nM02*\n");
        assert_eq!(img.items.len(), 1);
        assert_eq!(codes(&img), ["gerber.gerber.syntax"]);
        // Latin-1 bytes that are not UTF-8 at all.
        let img =
            read_bytes(b"%FSLAX24Y24*%%MOMM*%%ADD10C,1*%D10*X0Y0D03*G04 caf\xe9*X1\xe9Y0D03*M02*");
        assert_eq!(img.items.len(), 2);
    }

    #[test]
    fn step_repeat_interleaved_with_blocks_does_not_panic() {
        for text in [
            "%FSLAX24Y24*%%MOMM*%%ADD10C,1*%D10*X0Y0D03*X10000Y0D03*%SRX2Y1I5J0*%X0Y0D03*%ABD12*%X0Y0D03*M02*",
            "%FSLAX24Y24*%%MOMM*%%ADD10C,1*%D10*X0Y0D03*X10000Y0D03*%SRX2Y1I5J0*%%ABD12*%%SR*%",
        ] {
            let img = read(text);
            assert!(
                codes(&img).contains(&"gerber.gerber.unclosed-block"),
                "{text}"
            );
        }
    }

    #[test]
    fn deep_expressions_and_huge_outlines_are_bounded() {
        let deep = format!(
            "%FSLAX24Y24*%%MOMM*%%AMX*1,1,{}1*%%ADD10X*%D10*X0Y0D03*M02*",
            "(".repeat(300_000)
        );
        let img = read(&deep);
        assert_eq!(codes(&img), ["gerber.gerber.macro"]);
        let neg = format!(
            "%FSLAX24Y24*%%MOMM*%%AMX*1,1,{}1*%%ADD10X*%D10*X0Y0D03*M02*",
            "-".repeat(300_000)
        );
        assert_eq!(codes(&read(&neg)), ["gerber.gerber.macro"]);
        let img = read("%FSLAX24Y24*%%MOMM*%%AMX*4,1,3000000000,0,0*%%ADD10X*%D10*X0Y0D03*M02*");
        assert_eq!(codes(&img), ["gerber.gerber.macro"]);
        assert!(img.items.is_empty(), "{:?}", img.items);
    }

    #[test]
    fn step_repeat_expansion_is_capped() {
        let img = read_limited(
            b"%FSLAX24Y24*%%MOMM*%%ADD10C,1*%D10*%SRX3000Y3000I1J1*%X0Y0D03*%SR*%M02*",
            Limits {
                items: 10_000,
                ..Limits::default()
            },
        );
        assert_eq!(img.items.len(), 10_000);
        assert_eq!(codes(&img), ["gerber.gerber.limit"]);
        // Repeats of nothing cost nothing.
        let img = read("%FSLAX24Y24*%%MOMM*%%SRX4000000000Y4000000000I1J1*%%SR*%M02*");
        assert!(img.items.is_empty(), "{:?}", img.items);
        // A legitimate panel still gives every copy.
        let img = read("%FSLAX24Y24*%%MOMM*%%ADD10C,1*%D10*%SRX10Y10I5J5*%X0Y0D03*%SR*%M02*");
        assert_eq!(img.items.len(), 100);
        assert!(img.warnings.is_empty(), "{:?}", img.warnings);
    }

    #[test]
    fn huge_coordinates_are_clamped() {
        let img = read(
            "%FSLAX24Y24*%%MOMM*%%ADD10C,1*%D10*G75*X100Y100D02*G02X200Y200I99999999999999999999J0D01*M02*",
        );
        assert_eq!(codes(&img), ["gerber.gerber.coordinate-range"]);
        let img = read("%FSLAX24Y24*%%MOMM*%%ADD10C,1e300*%%LS1e300*%D10*X0Y0D03*M02*");
        assert_eq!(img.items.len(), 1);
        // GB26: the aperture scale is clamped before the model's scaling helper sees it.
        assert_eq!(codes(&img), ["gerber.gerber.coordinate-range"]);
        let Shape::Circle { radius, .. } = img.items[0].shape else {
            panic!("{:?}", img.items[0].shape)
        };
        assert!(radius > 0 && radius < i64::MAX / 4, "{radius}");
        let img = read(
            "%FSLIX24Y24*%%MOMM*%%ADD10C,1*%D10*X99999999999999D02*X99999999999999D01*X99999999999999D01*M02*",
        );
        assert_eq!(img.items.len(), 2);
    }

    /// The geometry an image holds, as [`MAX_SEGMENTS`] counts it.
    fn geometry(img: &Image) -> usize {
        img.items.iter().map(|i| shape_cost(&i.shape)).sum()
    }

    /// G6-1: memory follows vertices, not objects: step and repeat of a large region stops at
    /// the geometry budget, with one warning.
    #[test]
    fn step_repeat_of_a_large_region_is_capped_by_vertices() {
        let mut text = String::from("%FSLAX46Y46*%%MOMM*%G36*");
        for k in 0..5000 {
            let a = std::f64::consts::TAU * f64::from(k) / 5000.0;
            let (x, y) = (1e6 * a.cos(), 1e6 * a.sin());
            let op = if k == 0 { "D02" } else { "D01" };
            write!(text, "X{x:.0}Y{y:.0}{op}*").unwrap();
        }
        text.push_str("X1000000Y0D01*G37*");
        let region = text.clone() + "M02*";
        let one = read(&region);
        assert_eq!(one.items.len(), 1);
        let per_copy = geometry(&one);
        assert!(per_copy > 5000, "{per_copy}");
        let repeated = text.replacen("G36*", "%SRX1000Y1000I3J3*%G36*", 1) + "%SR*%M02*";
        let limit = 1_000_000;
        let start = std::time::Instant::now();
        let img = read_limited(
            repeated.as_bytes(),
            Limits {
                segments: limit,
                ..Limits::default()
            },
        );
        assert!(start.elapsed() < std::time::Duration::from_secs(30));
        assert!(geometry(&img) <= limit, "{}", geometry(&img));
        assert_eq!(img.items.len(), limit / per_copy);
        assert_eq!(codes(&img), ["gerber.gerber.limit"]);
        assert_eq!(img.warnings[0].count, 1);
        // Block flashes are copies too.
        let block = text.replacen("G36*", "%ABD20*%G36*", 1)
            + "%AB*%%ADD10C,1*%D20*"
            + &"X0Y0D03*".repeat(1000)
            + "M02*";
        let img = read_limited(
            block.as_bytes(),
            Limits {
                segments: limit,
                ..Limits::default()
            },
        );
        assert!(geometry(&img) <= limit, "{}", geometry(&img));
        assert_eq!(codes(&img), ["gerber.gerber.limit"]);
    }

    /// G6-1: a macro is worked out at every `%AD` that names it, used or not; past the macro
    /// budget, further macro apertures are left undefined, with one warning.
    #[test]
    fn many_apertures_of_a_large_macro_are_capped() {
        let mut text = String::from("%FSLAX46Y46*%%MOMM*%%AMBIG*");
        for k in 0..1000 {
            write!(text, "1,1,0.1,{}.{:03},0*", k / 1000, k % 1000).unwrap();
        }
        text.push('%');
        for d in 10..4010 {
            write!(text, "%ADD{d}BIG*%").unwrap();
        }
        text.push_str("D10*X0Y0D03*D4009*X0Y0D03*M02*");
        let start = std::time::Instant::now();
        let img = read(&text);
        assert!(start.elapsed() < std::time::Duration::from_mins(1));
        let limit: Vec<_> = img
            .warnings
            .iter()
            .filter(|w| w.code == "gerber.gerber.limit")
            .collect();
        assert_eq!(limit.len(), 1, "{:?}", img.warnings);
        // D10 is defined and flashed; D4009 is past the budget.
        assert!(!img.items.is_empty(), "{:?}", img.warnings);
        assert!(
            codes(&img).contains(&"gerber.gerber.undefined-aperture"),
            "{:?}",
            img.warnings
        );
    }

    /// G7-1: every clear part of this macro cuts everything drawn before it. Past the budget
    /// the aperture is not drawn, with one warning; plain apertures still are.
    #[test]
    fn overlapping_alternating_exposures_hit_the_limit() {
        let mut text = String::from("%FSLAX46Y46*%%MOMM*%%AMCOMB*");
        for k in 0..300 {
            write!(text, "1,1,1,0.{k:03},0*1,0,0.1,0.{k:03},0.5*").unwrap();
        }
        text.push_str(
            "%%ADD10COMB*%%ADD11C,1*%D10*X0Y0D03*X1000000Y0D03*X0Y0D02*X1000000Y0D01*\
             D11*X5000000Y0D03*M02*",
        );
        let limits = Limits {
            exposure: Budget::new(50_000),
            ..Limits::default()
        };
        let img = read_limited(text.as_bytes(), limits);
        assert_eq!(img.items.len(), 1, "{:?}", img.items);
        let limit: Vec<_> = img
            .warnings
            .iter()
            .filter(|w| w.code == "gerber.gerber.limit")
            .collect();
        assert_eq!(limit.len(), 1, "{:?}", img.warnings);
        assert!(limit[0].message.contains("D10"), "{limit:?}");
    }

    #[test]
    fn a_missing_aperture_is_reported_once_with_a_count() {
        let mut text = String::from("%FSLAX24Y24*%%MOMM*%D10*");
        for k in 0..50 {
            write!(text, "X{k}0000Y0D01*").unwrap();
        }
        text.push_str("M02*");
        let img = read(&text);
        assert_eq!(img.warnings.len(), 1);
        assert_eq!(img.warnings[0].count, 50);
        assert!(img.warnings[0].message.contains("D10"));
        // A hundred of them are a few lines, not a hundred.
        let mut text = String::from("%FSLAX24Y24*%%MOMM*%");
        for d in 10..110 {
            write!(text, "D{d}*X0Y0D03*").unwrap();
        }
        text.push_str("M02*");
        let img = read(&text);
        assert!(img.warnings.len() < 10, "{:?}", img.warnings);
        let all: usize = img.warnings.iter().map(|w| w.count + w.others).sum();
        assert_eq!(all, 100);
    }
}

#[cfg(test)]
mod behaviour_tests {
    //! Plotting semantics fixed after the review.
    use super::*;

    #[test]
    fn x2_escapes_are_decoded() {
        assert_eq!(x2_unescape("A\\u002CB"), "A,B");
        assert_eq!(x2_unescape("/\\u03A9_sense\\u005C"), "/\u{3a9}_sense\\");
        assert_eq!(x2_unescape("\\uD83D\\uDE00"), "\u{1f600}");
        assert_eq!(x2_unescape("x\\u0009y"), "xy");
        for bad in ["\\u12", "\\uZZZZ", "a\\", "\\uD83Dz", "\\x0041"] {
            assert_eq!(x2_unescape(bad), bad);
        }
        let img = read(
            "%FSLAX46Y46*%\n%MOMM*%\n%TF.FileFunction,Copper,L1,Top*%\n%TF.ProjectId,\\u03A9,x*%\n\
             %ADD10C,1*%\nD10*\n%TO.N,A\\u002CB*%\nX0Y0D03*\nG04 #@! TO.N,\\u00C4*\nX1000000Y0D03*\nM02*\n",
        );
        let nets: Vec<_> = img.items.iter().map(|i| i.net.as_deref()).collect();
        assert_eq!(nets, [Some("A,B"), Some("\u{c4}")]);
        assert_eq!(img.file_attributes["ProjectId"], ["\u{3a9}", "x"]);
    }

    /// GB14: KiCad writes X2 attributes as `G04 #@!` comments when X2 output is off.
    #[test]
    fn structured_comments_carry_attributes() {
        let img = read(
            "G04 #@! TF.FileFunction,Copper,L1,Top*\n%FSLAX46Y46*%\n%MOMM*%\n%ADD10C,1*%\nD10*\n\
             G04 #@! TO.N,GND*\nX0Y0D03*\nG04 #@! TD*\nX1000000Y0D03*\nG04 plain comment TO.N,X*\nM02*\n",
        );
        assert_eq!(img.file_attributes["FileFunction"], ["Copper", "L1", "Top"]);
        assert_eq!(img.items[0].net.as_deref(), Some("GND"));
        assert_eq!(img.items[1].net, None);
        assert!(img.warnings.is_empty(), "{:?}", img.warnings);
    }

    /// Whether `p` is inside the filled area of `img` (dark minus later clear items).
    fn covered(img: &Image, p: Point) -> bool {
        let inside = |pts: &[Point]| {
            let (x, y) = (p.x as f64, p.y as f64);
            let mut hit = false;
            for (k, a) in pts.iter().enumerate() {
                let b = pts[(k + 1) % pts.len()];
                let (ax, ay, bx, by) = (a.x as f64, a.y as f64, b.x as f64, b.y as f64);
                if (ay > y) != (by > y) && x < (bx - ax) * (y - ay) / (by - ay) + ax {
                    hit = !hit;
                }
            }
            hit
        };
        let mut on = false;
        for it in &img.items {
            let hit = match &it.shape {
                Shape::Circle { center, radius } => center.distance(p) <= *radius as f64,
                Shape::Line { start, end } if !it.filled => {
                    // Distance to the segment against half the stroke width.
                    let (dx, dy) = ((end.x - start.x) as f64, (end.y - start.y) as f64);
                    let (px, py) = ((p.x - start.x) as f64, (p.y - start.y) as f64);
                    let len2 = dx * dx + dy * dy;
                    let t = if len2 > 0.0 {
                        ((px * dx + py * dy) / len2).clamp(0.0, 1.0)
                    } else {
                        0.0
                    };
                    (px - t * dx).hypot(py - t * dy) <= it.width as f64 / 2.0
                }
                Shape::Polygon(poly) => {
                    inside(&poly.outline.flatten(100.0))
                        && !poly.holes.iter().any(|h| inside(&h.flatten(100.0)))
                }
                _ => false,
            };
            if hit {
                on = !it.clear;
            }
        }
        on
    }

    /// GB7: exposure off only removes what the same macro drew before it.
    #[test]
    fn macro_exposure_stays_inside_the_macro() {
        // A hole through a disc and a bar.
        let img = read(
            "%FSLAX24Y24*%%MOMM*%%AMTGT*1,1,2,0,0*21,1,3,0.5,0,0,0*1,0,1,0,0*%%ADD10TGT*%D10*X0Y0D03*M02*",
        );
        assert!(!covered(&img, Point::ZERO));
        assert!(covered(&img, Point::new(1_200_000, 0)));
        assert!(covered(&img, Point::new(0, 800_000)));
        assert!(img.items.iter().all(|i| !i.clear));
        // The clear part does not erase the disc flashed before the macro.
        let img = read(
            "%FSLAX24Y24*%%MOMM*%%AMNOTCH*21,1,2,1,0,0,0*21,0,1,1,1,0,0*%%ADD10C,5*%%ADD11NOTCH*%\
             D10*X0Y0D03*D11*X0Y0D03*M02*",
        );
        assert!(img.items.iter().all(|i| !i.clear));
        assert!(covered(&img, Point::new(1_000_000, 0)));
        // Under clear polarity the flash only clears; it never adds copper.
        let img = read(
            "%FSLAX24Y24*%%MOMM*%%AMNOTCH*21,1,2,1,0,0,0*21,0,1,1,1,0,0*%%ADD11NOTCH*%%LPC*%D11*X0Y0D03*M02*",
        );
        assert!(!img.items.is_empty(), "the image has no items");
        assert!(img.items.iter().all(|i| i.clear));
    }

    /// G4-13: a flash of a multi-primitive macro (KiCad's `RoundRect`) is one graphic.
    #[test]
    fn a_round_rect_flash_is_one_graphic() {
        let img = read(
            "%FSLAX46Y46*%%MOMM*%%AMRoundRect*4,1,4,$2,$3,$4,$5,$6,$7,$8,$9,$2,$3,0*\
             1,1,$1+$1,$2,$3*1,1,$1+$1,$4,$5*1,1,$1+$1,$6,$7*1,1,$1+$1,$8,$9*\
             20,1,$1+$1,$2,$3,$4,$5,0*20,1,$1+$1,$4,$5,$6,$7,0*20,1,$1+$1,$6,$7,$8,$9,0*\
             20,1,$1+$1,$8,$9,$2,$3,0*%\
             %ADD10RoundRect,0.25X-0.45X0.2625X-0.45X-0.2625X0.45X-0.2625X0.45X0.2625X0*%\
             D10*X0Y0D03*X5000000Y0D03*M02*",
        );
        assert_eq!(img.items.len(), 2, "{:?}", img.items);
        let Shape::Polygon(p) = &img.items[0].shape else {
            panic!("{:?}", img.items[0])
        };
        assert!(p.holes.is_empty(), "{:?}", p.holes);
        let b = p.outline.bbox();
        // 0.9 + 2 x 0.25 by 0.525 + 2 x 0.25 mm.
        assert!((b.width() - 1_400_000).abs() < 2_000, "{b:?}");
        assert!((b.height() - 1_025_000).abs() < 2_000, "{b:?}");
        assert!(covered(&img, Point::ZERO));
        assert!(covered(&img, Point::new(5_690_000, 0)));
        assert!(!covered(&img, Point::new(700_000, 512_000)));
    }

    /// G4-14: exposure of a macro with many primitives is resolved in time linear in their
    /// number (it was quadratic: 8 000 primitives took seconds).
    #[test]
    fn many_macro_primitives_resolve_quickly() {
        use std::fmt::Write as _;
        let mut t = String::from("%FSLAX46Y46*%%MOMM*%%AMBIG*");
        for k in 0..4000 {
            write!(
                t,
                "1,1,1,{:.3},{:.3}*",
                f64::from(k % 200) * 0.7,
                f64::from(k / 200) * 0.7
            )
            .unwrap();
        }
        t.push_str("1,0,0.2,0,0*%%ADD10BIG*%D10*X0Y0D03*M02*");
        let start = std::time::Instant::now();
        let img = read(&t);
        assert!(start.elapsed().as_secs() < 20, "{:?}", start.elapsed());
        assert!(!covered(&img, Point::ZERO));
        assert!(covered(&img, Point::new(300_000, 0)));
        assert!(covered(&img, Point::new(700_000 * 199, 700_000 * 19)));
    }

    /// GB6: a block with coordinates only repeats the last operation.
    #[test]
    fn coordinates_repeat_the_last_operation() {
        let img = read(
            "%FSLAX24Y24*%%MOMM*%%ADD10C,1*%D10*X10000Y10000D03*X20000Y10000*X30000Y10000*\
             X0Y0D02*X50000Y50000*X60000Y50000D01*M02*",
        );
        let flashes = img.items.iter().filter(|i| i.filled).count();
        assert_eq!(flashes, 3);
        assert_eq!(img.items.len(), 4);
        assert!(matches!(
            img.items[3].shape,
            Shape::Line {
                start: Point {
                    x: 5_000_000,
                    y: 5_000_000
                },
                ..
            }
        ));
        assert_eq!(img.warnings.len(), 2);
        assert!(
            img.warnings
                .iter()
                .all(|w| w.code == "gerber.gerber.modal-operation")
        );
    }

    #[test]
    fn a_modal_arc_can_return_to_its_start_with_only_center_offsets() {
        let img =
            read("%FSLAX33Y33*%%MOMM*%%ADD10C,0.1*%D10*G75*X0Y0D02*X1000D01*G03I1000*J-1000*M02*");
        assert_eq!(img.items.len(), 3);
        for (item, expected) in img.items[1..]
            .iter()
            .zip([Point::from_mm(2.0, 0.0), Point::from_mm(1.0, -1.0)])
        {
            let Shape::Arc { center, sweep, .. } = item.shape else {
                panic!("{item:?}")
            };
            assert_eq!(center, expected);
            assert!((sweep - 360.0).abs() < 1e-9);
        }
    }

    /// GB11: in single-quadrant mode equal ends are a dot, not a full circle.
    #[test]
    fn single_quadrant_zero_length_arc_is_a_dot() {
        let img = read("%FSLAX34Y34*%%MOIN*%%ADD10C,0.25*%D10*G74*G02*X0Y0I5000D01*M02*");
        assert_eq!(img.items.len(), 1);
        assert_eq!(
            img.items[0].shape,
            Shape::Circle {
                center: Point::ZERO,
                radius: 3_175_000
            }
        );
        // In a region it adds nothing; G75 keeps the full circle.
        let img = read(
            "%FSLAX24Y24*%%MOMM*%G74*G36*X0Y0D02*X10000Y0D01*X10000Y10000D01*G02*X10000Y10000I1J1D01*G01*X0Y0D01*G37*M02*",
        );
        let Shape::Polygon(p) = &img.items[0].shape else {
            panic!()
        };
        assert_eq!(p.outline.segments.len(), 3);
        let img = read("%FSLAX24Y24*%%MOMM*%%ADD10C,0.1*%D10*G75*G03*X0Y0I10000J0D01*M02*");
        assert!(
            matches!(img.items[0].shape, Shape::Arc { sweep, .. } if (sweep - 360.0).abs() < 1e-9)
        );
    }

    /// G4-2: a single-quadrant arc whose rounded coordinates sweep a little over 90 degrees
    /// keeps its centre.
    #[test]
    fn single_quadrant_arcs_with_rounded_coordinates() {
        let img = read(
            "%FSLAX24Y24*%%MOIN*%%ADD10C,0.005*%G74*D10*X5057Y1969D02*G03X4860Y2165I196J0D01*M02*",
        );
        let Shape::Arc { center, sweep, .. } = img.items[0].shape else {
            panic!("{:?}", img.items)
        };
        assert_eq!(center, Point::new(12_346_940, 5_001_260));
        assert!((sweep - 90.29).abs() < 0.01, "{sweep}");
        // 2.3 format, a quarter arc from (0.021, 0) to (0.010, 0.010) with I10.
        let img =
            read("%FSLAX23Y23*%%MOIN*%%ADD10C,0.005*%G74*D10*X21Y0D02*G03X10Y10I10J0D01*M02*");
        let Shape::Arc { sweep, .. } = img.items[0].shape else {
            panic!("{:?}", img.items)
        };
        assert!(sweep.abs() < 100.0, "{sweep}");
    }

    #[test]
    fn aperture_modifiers_do_not_shift_across_missing_or_bad_fields() {
        let img = read(
            "%FSLAX24Y24*%%MOMM*%%ADD10R,2XbadX1*%%ADD11P,4X6XX1*%\
             D10*X0Y0D03*D11*X50000Y0D03*M02*",
        );
        assert!(
            img.warnings
                .iter()
                .any(|w| w.code == "gerber.gerber.aperture-parameter")
        );
        assert_eq!(img.items.len(), 1);
        assert!(!covered(&img, Point::from_mm(5.0, 0.0)));
        assert!(covered(&img, Point::from_mm(6.0, 0.0)));
    }

    #[test]
    fn trailing_empty_modifiers_leave_round_holes_and_optional_slots_intact() {
        for template in ["C,4X1X", "R,4X3X1XX", "O,4X3X1x", "P,4X6XX1X"] {
            let img = read(&format!(
                "%FSLAX24Y24*%%MOMM*%%ADD10{template}*%D10*X0Y0D03*M02*"
            ));
            assert!(img.warnings.is_empty(), "{template}: {:?}", img.warnings);
            assert_eq!(img.items.len(), 1, "{template}");
            assert!(!covered(&img, Point::ZERO), "{template}");
            assert!(covered(&img, Point::from_mm(1., 0.)), "{template}");
        }
        let img =
            read("%FSLAX24Y24*%%MOMM*%%AMDISC*1,1,$3,$1,$2*%%ADD10DISC,1XX2X*%D10*X0Y0D03*M02*");
        assert!(img.warnings.is_empty(), "{:?}", img.warnings);
        assert_eq!(img.items[0].shape.bbox().center(), Point::from_mm(1., 0.));
        assert_eq!(img.items[0].shape.bbox().width(), 2_000_000);
    }

    #[test]
    fn invalid_redefinition_drops_both_caches_but_keeps_previous_artwork() {
        for bad in [
            "R,2XbadX1",
            "R,2XX1",
            "O,3X",
            "C,X1",
            "C",
            "P,3XX45",
            "UNKNOWN",
        ] {
            let img = read(&format!(
                "%FSLAX24Y24*%%MOMM*%%ADD10O,2X1*%D10*X0Y0D03*X20000Y0D01*\
                 %ADD10{bad}*%X60000Y0D03*X80000Y0D01*\
                 %ADD10O,4X1*%X120000Y0D03*X140000Y0D01*M02*"
            ));
            assert!(
                img.warnings
                    .iter()
                    .any(|w| w.code == "gerber.gerber.undefined-aperture"),
                "{bad}"
            );
            assert_eq!(img.items.len(), 4, "{bad}");
            for (x, expected) in [
                (-0.8, true),
                (2.8, true),
                (6., false),
                (7.5, false),
                (10.25, true),
                (15.75, true),
            ] {
                assert_eq!(
                    covered(&img, Point::from_mm(x, 0.)),
                    expected,
                    "{bad} at {x}"
                );
            }
        }
    }

    #[test]
    fn malformed_regions_warn_and_do_not_flash_or_move_the_pending_path() {
        let img = read(
            "%FSLAX24Y24*%%MOMM*%%ADD10C,1*%D10*G37*G36*G36*\
             X0Y0D02*X10000Y0D01*X90000Y90000D03*X10000Y10000*X0Y0D01*G37*\
             G36*X0Y0D02*X10000Y0D01*M02*",
        );
        assert_eq!(img.items.len(), 1);
        assert!(img.items[0].region);
        assert!(covered(&img, Point::from_mm(0.75, 0.25)));
        assert!(!covered(&img, Point::from_mm(9.0, 9.0)));
        for code in [
            "gerber.gerber.unmatched-region-end",
            "gerber.gerber.unclosed-region",
            "gerber.gerber.region-flash",
        ] {
            assert!(img.warnings.iter().any(|w| w.code == code), "{code}");
        }
    }

    #[test]
    fn image_offset_applies_once_to_omitted_axes_and_incremental_draws() {
        let img =
            read("%FSLAX24Y24*%%MOMM*%%OFA1B2*%%ADD10C,0.1*%D10*X30000D03*G91*Y40000D03*M02*");
        for (item, y) in img.items.iter().zip([2.0, 6.0]) {
            let Shape::Circle { center, .. } = item.shape else {
                panic!()
            };
            assert_eq!(center, Point::from_mm(4.0, y));
        }
        assert_eq!(img.items.len(), 2);
        let img = read(
            "%FSLIX24Y24*%%MOMM*%%OFA1B2*%%ADD10C,0.1*%D10*X10000Y0D01*\
             G75*G03X-10000Y10000I-10000J0D01*M02*",
        );
        let Shape::Line { start, end } = img.items[0].shape else {
            panic!()
        };
        assert_eq!(start, Point::from_mm(1.0, 2.0));
        assert_eq!(end, Point::from_mm(2.0, 2.0));
        let Shape::Arc {
            center,
            radius,
            sweep,
            ..
        } = img.items[1].shape
        else {
            panic!()
        };
        assert_eq!(center, start);
        assert_eq!(radius, 1_000_000);
        assert!((sweep - 90.0).abs() < 1e-6);
    }

    #[test]
    fn scaled_repeated_blocks_keep_their_local_origin() {
        let img = read(
            "%FSLAX24Y24*%%MOMM*%%OFA1B2*%%SFA2B0.5*%%ADD10C,0.1*%\
             %ABD20*%D10*X10000Y20000D03*%AB*%D20*%SRX2Y2I4J6*%X30000Y40000D03*%SR*%M02*",
        );
        let centers: Vec<_> = img
            .items
            .iter()
            .map(|item| match item.shape {
                Shape::Circle { center, .. } => center,
                _ => panic!(),
            })
            .collect();
        assert_eq!(
            centers,
            [
                Point::from_mm(9.0, 5.0),
                Point::from_mm(9.0, 8.0),
                Point::from_mm(17.0, 5.0),
                Point::from_mm(17.0, 8.0),
            ]
        );
    }

    /// GB18: `%SF%` and `%OF%` move coordinates; other image transforms are reported.
    #[test]
    fn deprecated_image_transforms() {
        // Each scale replaces the last one, per axis, with a fraction on either.
        let img = read(
            "%FSLAX25Y25*%%MOMM*%%ADD11C,0.3*%D11*%SFA2B0.25*%X300000Y800000D03*\
             %SFA0.75B3*%X400000Y-100000D03*M02*",
        );
        let centers: Vec<_> = img
            .items
            .iter()
            .map(|i| match i.shape {
                Shape::Circle { center, .. } => center,
                _ => panic!(),
            })
            .collect();
        assert_eq!(
            centers,
            [
                Point::new(6_000_000, 2_000_000),
                Point::new(3_000_000, -3_000_000)
            ]
        );
        let img = read("%FSLAX24Y24*%%MOMM*%%OFA1B2*%%ADD10C,0.1*%D10*X0Y0D03*M02*");
        assert!(
            matches!(img.items[0].shape, Shape::Circle { center, .. } if center == Point::new(1_000_000, 2_000_000))
        );
        let img = read("%FSLAX24Y24*%%MOMM*%%MIA0B0*%%IR0*%%ASAXBY*%%SFA1B1*%M02*");
        assert!(img.warnings.is_empty(), "{:?}", img.warnings);
        let img = read("%FSLAX24Y24*%%MOMM*%%MIA1B0*%%IR90*%M02*");
        assert_eq!(img.warnings.len(), 2);
        assert!(
            img.warnings
                .iter()
                .all(|w| w.code == "gerber.gerber.image-transform")
        );
    }

    /// GB19: aperture transforms apply to block widths and rectangle draws.
    #[test]
    fn aperture_transforms_apply_to_strokes() {
        let img = read(
            "%FSLAX24Y24*%\n%MOMM*%\n%ADD10C,0.2*%\n%ADD11R,1X0.5*%\n%ABD20*%\nD10*\nX0Y0D02*\n\
             X10000Y0D01*\nD11*\nX20000Y0D02*\nX30000Y0D01*\n%AB*%\n%LS2*%\n%LR90*%\nD20*\n\
             X0Y0D03*\nD11*\nX0Y0D02*\nX0Y50000D01*\nM02*\n",
        );
        assert_eq!(img.items[0].width, 400_000);
        // The rectangle turned 90 degrees and scaled 2: 1 mm across X, 2 mm along Y.
        let bb = img.items[2].shape.bbox();
        assert_eq!((bb.min.x, bb.max.x), (-500_000, 500_000));
        assert_eq!((bb.min.y, bb.max.y), (-1_000_000, 6_000_000));
        // A zero-length rectangle draw leaves the rectangle (tracespace rect-tool-zero-length).
        let img = read("%FSLAX34Y34*%%MOIN*%%ADD10R,0.5X0.25*%D10*G01*X0Y0D01*M02*");
        let bb = img.items[0].shape.bbox();
        assert_eq!((bb.width(), bb.height()), (12_700_000, 6_350_000));
        // A square draws as a swept square, not a round-ended line.
        let img = read("%FSLAX24Y24*%%MOMM*%%ADD10R,1X1*%D10*X0Y0D02*X100000Y0D01*M02*");
        assert!(matches!(img.items[0].shape, Shape::Polygon(_)));
    }

    /// GB20: two hole sizes make a rectangular hole.
    #[test]
    fn legacy_rectangular_holes() {
        let img = read("%FSLAX34Y34*%%MOIN*%%ADD10C,0.5X0.25X0.15*%D10*X0Y0D03*M02*");
        let Shape::Polygon(p) = &img.items[0].shape else {
            panic!()
        };
        let bb = p.holes[0].bbox();
        assert_eq!((bb.width(), bb.height()), (6_350_000, 3_810_000));
    }

    /// GB21: arc mode without I/J draws straight; nothing after M02.
    #[test]
    fn arc_without_offsets_and_end_of_program() {
        let img = read(
            "%FSLAX24Y24*%\n%MOMM*%\n%ADD10C,0.2*%\nD10*\nX0Y0D02*\nG02X10000Y0D01*\nG01*\n\
             X20000Y0D02*\nD01*\nM02*\nX90000Y90000D03*\n",
        );
        assert_eq!(img.items.len(), 2);
        assert!(matches!(img.items[0].shape, Shape::Line { .. }));
        assert!(matches!(img.items[1].shape, Shape::Circle { .. }));
    }

    /// DR18 (R10): a draw with a zero-size aperture carries no image. It is kept as a path that
    /// is not stroked, never as a zero-width (hairline) stroke, with one counted note.
    #[test]
    fn zero_size_draws_are_not_stroked() {
        let img = read(
            "%FSLAX24Y24*%%MOMM*%%ADD10C,0*%%ADD11R,0X0*%D10*X0Y0D02*X10000Y0D01*\
             G75*G03X0Y0I-5000J0D01*D11*X0Y10000D01*X0Y10000D01*M02*",
        );
        assert_eq!(img.items.len(), 3, "{:?}", img.items);
        assert!(
            img.items
                .iter()
                .all(|i| i.width == NOT_STROKED && !i.filled)
        );
        assert!(matches!(img.items[1].shape, Shape::Arc { .. }));
        assert_eq!(img.warnings.len(), 1, "{:?}", img.warnings);
        assert_eq!(img.warnings[0].code, "gerber.gerber.zero-size-draw");
        assert_eq!(img.warnings[0].count, 4);
        assert_eq!(img.warnings[0].severity, ecad_model::Severity::Info);
    }

    #[test]
    fn swept_block_full_turn_is_an_annulus_or_disc_without_caps() {
        for op in ["G02", "G03"] {
            let draw = |diameter| {
                read(&format!(
                    "%FSLAX24Y24*%%MOMM*%%ADD10C,{diameter}*%%ABD20*%D10*\
                 X10000Y0D02*G75*{op}I-10000J0D01*%AB*%D20*G01*X0Y0D02*X1000Y0D01*M02*"
                ))
            };
            let ring = draw(0.4);
            assert!(!covered(&ring, Point::ZERO));
            for (x, y) in [(1.0, 0.0), (0.0, 1.0), (1.25, 0.0), (-1.0, 0.0)] {
                assert!(covered(&ring, Point::from_mm(x, y)));
            }
            assert!(!covered(&ring, Point::from_mm(1.35, 0.0)));
            let disc = draw(3.0);
            assert_eq!(disc.items.len(), 1);
            assert!(matches!(disc.items[0].shape, Shape::Line { .. }));
            assert_eq!(disc.items[0].width, 5_000_000);
            assert!(covered(&disc, Point::ZERO));
            assert!(covered(&disc, Point::from_mm(2.55, 0.0)));
            assert!(!covered(&disc, Point::from_mm(2.65, 0.0)));
        }
    }

    #[test]
    fn swept_block_wide_arc_covers_center_sector_and_both_round_ends() {
        let img = read(
            "%FSLAX24Y24*%%MOMM*%%ADD10C,4*%%ABD20*%D10*X10000Y0D02*\
             G75*G03X0Y10000I-10000J0D01*%AB*%D20*G01*X0Y0D02*X1000Y0D01*M02*",
        );
        for (x, y) in [(0.0, 0.0), (1.0, -1.8), (-1.8, 1.0), (2.05, 2.05)] {
            assert!(covered(&img, Point::from_mm(x, y)));
        }
        assert!(!covered(&img, Point::from_mm(-1.0, -1.0)));
        assert!(!covered(&img, Point::from_mm(2.3, 2.3)));
    }

    /// GB19 (R16): a draw with a macro or block aperture shows the area the aperture sweeps,
    /// with the aperture transformations, and one counted note.
    #[test]
    fn macro_and_block_draws_show_the_swept_aperture() {
        let mm = |x: f64, y: f64| Point::from_mm(x, y);
        // A 1 mm square macro drawn twice along X.
        let img = read(
            "%FSLAX46Y46*%%MOMM*%%AMSQ*21,1,1,1,0,0,0*%%ADD10SQ*%D10*\
             X0Y0D02*X10000000Y0D01*X10000000Y5000000D01*M02*",
        );
        assert!(
            img.items
                .iter()
                .all(|i| i.filled && !i.clear && i.width == 0)
        );
        for (p, on) in [
            (mm(5.0, 0.45), true),
            (mm(5.0, -0.45), true),
            (mm(-0.45, 0.0), true),
            (mm(5.0, 0.6), false),
            (mm(-0.6, 0.0), false),
            (mm(10.45, 2.5), true),
            (mm(10.6, 2.5), false),
        ] {
            assert_eq!(covered(&img, p), on, "{p:?}");
        }
        assert_eq!(img.warnings.len(), 1, "{:?}", img.warnings);
        assert_eq!(img.warnings[0].code, "gerber.gerber.aperture-draw");
        assert_eq!(img.warnings[0].severity, ecad_model::Severity::Info);
        assert_eq!(img.warnings[0].count, 2);
        // Rotated by %LR: a 2 x 0.2 mm bar becomes 0.2 x 2 mm, swept along X.
        let img = read(
            "%FSLAX46Y46*%%MOMM*%%AMBAR*21,1,2,0.2,0,0,0*%%ADD10BAR*%%LR90*%D10*\
             X0Y0D02*X10000000Y0D01*M02*",
        );
        assert!(covered(&img, mm(5.0, 0.9)));
        assert!(!covered(&img, mm(5.0, 1.1)));
        // Along a quarter arc of radius 5 mm around the origin.
        let img = read(
            "%FSLAX46Y46*%%MOMM*%%AMSQ*21,1,1,1,0,0,0*%%ADD10SQ*%D10*G75*\
             X5000000Y0D02*G03X0Y5000000I-5000000J0D01*M02*",
        );
        let mid = 5.0 * std::f64::consts::FRAC_1_SQRT_2;
        assert!(covered(&img, mm(mid, mid)));
        assert!(covered(&img, mm(mid + 0.3, mid + 0.3)));
        assert!(!covered(&img, mm(mid - 0.8, mid - 0.8)));
        assert!(!covered(&img, Point::ZERO));
        // A block holding a 1 mm disc and a 0.2 mm wide horizontal line from -1 to 1 mm,
        // drawn along Y.
        let img = read(
            "%FSLAX46Y46*%%MOMM*%%ADD10C,1*%%ADD11C,0.2*%%ABD20*%D10*X0Y0D03*\
             D11*X-1000000Y0D02*X1000000Y0D01*%AB*%D20*X0Y0D02*X0Y10000000D01*M02*",
        );
        assert!(covered(&img, mm(0.45, 5.0)));
        assert!(covered(&img, mm(1.05, 5.0)));
        assert!(!covered(&img, mm(1.2, 5.0)));
        assert!(covered(&img, mm(0.0, 10.45)));
        assert!(!covered(&img, mm(0.0, 10.6)));
        assert!(!covered(&img, mm(0.6, 10.3)));
        // The disc is drawn as a stroke as wide as the disc.
        assert!(img.items.iter().any(|i| !i.filled && i.width == 1_000_000));
        assert_eq!(img.warnings.len(), 1, "{:?}", img.warnings);
    }

    /// GB19: exposure off inside the macro is resolved before sweeping: a disc with a hole
    /// drawn a short way keeps the part of the hole no copy covers.
    #[test]
    fn swept_macros_keep_their_uncovered_holes() {
        let img = read(
            "%FSLAX46Y46*%%MOMM*%%AMRING*1,1,4,0,0*1,0,2,0,0*%%ADD10RING*%D10*\
             X0Y0D02*X200000Y0D01*M02*",
        );
        assert!(!covered(&img, Point::from_mm(0.1, 0.0)));
        assert!(covered(&img, Point::from_mm(0.1, 1.5)));
        assert!(covered(&img, Point::from_mm(2.15, 0.0)));
        assert!(!covered(&img, Point::from_mm(2.25, 0.0)));
    }

    #[test]
    fn standard_draws_keep_the_aperture_profile() {
        let mm = Point::from_mm;
        // A rotated 4 x 1 mm obround extends two millimetres transversely.
        let img = read("%FSLAX24Y24*%%MOMM*%%ADD10O,4X1*%%LR90*%D10*X0Y0D02*X50000Y0D01*M02*");
        assert!(covered(&img, mm(2.5, 1.9)));
        assert!(!covered(&img, mm(2.5, 2.1)));
        // A square inscribed in a 2 mm circle has a half-width of sqrt(0.5).
        let img = read("%FSLAX24Y24*%%MOMM*%%ADD10P,2X4X45*%D10*X0Y0D02*X50000Y0D01*M02*");
        assert!(covered(&img, mm(2.5, 0.65)));
        assert!(!covered(&img, mm(2.5, 0.85)));
        // The centre of a short annular draw stays clear.
        let img = read("%FSLAX24Y24*%%MOMM*%%ADD10C,4X2*%D10*X0Y0D02*X2000Y0D01*M02*");
        assert!(!covered(&img, mm(0.1, 0.0)));
        assert!(covered(&img, mm(0.1, 1.5)));
        // A wide rectangle also keeps its horizontal extent around an arc.
        let img =
            read("%FSLAX24Y24*%%MOMM*%%ADD10R,4X1*%D10*X50000Y0D02*G03X0Y50000I-50000J0D01*M02*");
        assert!(covered(&img, mm(6.9, 0.0)));
        assert!(!covered(&img, mm(7.1, 0.0)));
    }

    /// G6-2: draws with standard apertures (obround, rectangle along an arc) do not use the
    /// macro sweep budget: thousands of them all keep their bodies.
    #[test]
    fn many_obround_draws_keep_their_bodies() {
        use std::fmt::Write;
        let mut text = String::from("%FSLAX46Y46*%%MOMM*%%ADD10O,0.5X0.25*%%ADD11R,0.5X0.25*%D10*");
        for k in 0..6000_i64 {
            write!(text, "X0Y{}D02*X5000000D01*", k * 500_000).unwrap();
        }
        text.push_str("D11*G75*");
        for k in 0..6000_i64 {
            let (cx, cy) = (
                10_000_000 + k % 100 * 2_000_000,
                -10_000_000 - k / 100 * 2_000_000,
            );
            write!(
                text,
                "X{}Y{cy}D02*G03X{cx}Y{}I-500000J0D01*",
                cx + 500_000,
                cy + 500_000
            )
            .unwrap();
        }
        text.push_str("M02*");
        let img = read(&text);
        assert!(
            !img.warnings.iter().any(|w| w.code == "gerber.gerber.limit"),
            "{:?}",
            img.warnings
        );
        assert_eq!(img.items.len(), 12_000);
        let alone = |i: usize| Image {
            items: vec![img.items[i].clone()],
            ..Image::default()
        };
        let mid = 0.5 * std::f64::consts::FRAC_1_SQRT_2;
        for k in (0..6000).step_by(250).chain([5999]) {
            let y = k as f64 * 0.5;
            assert!(covered(&alone(k), Point::from_mm(2.5, y)), "line {k}");
            let (cx, cy) = (
                10.0 + 2.0 * (k % 100) as f64,
                -10.0 - 2.0 * (k / 100) as f64,
            );
            assert!(
                covered(&alone(6000 + k), Point::from_mm(cx + mid, cy + mid)),
                "arc {k}"
            );
        }
    }

    /// GB1 (round 3): the sweep budget holds for the whole image and counts the copies of a
    /// non-convex piece, so many large draws with a many-pointed star stay cheap; past the
    /// budget the draws show the aperture at their ends, with one limit warning.
    #[test]
    fn the_sweep_budget_bounds_the_whole_image() {
        use std::fmt::Write;
        let mut star = String::from("%FSLAX46Y46*%%MOMM*%%AMSTAR*4,1,500");
        for k in 0..=500 {
            let a = std::f64::consts::TAU * f64::from(k % 500) / 500.0;
            let r = if k % 2 == 0 { 1.0 } else { 0.6 };
            write!(star, ",{:.4},{:.4}", r * a.cos(), r * a.sin()).unwrap();
        }
        star.push_str(",0*%%ADD10STAR*%D10*G75*");
        for _ in 0..10 {
            star.push_str("X50000000Y0D02*G03X50000000Y0I-50000000J0D01*");
        }
        star.push_str("M02*");
        let start = std::time::Instant::now();
        let img = read(&star);
        let elapsed = start.elapsed();
        let limit: Vec<_> = img
            .warnings
            .iter()
            .filter(|w| w.code == "gerber.gerber.limit")
            .collect();
        assert_eq!(limit.len(), 1, "{:?}", img.warnings);
        assert_eq!(limit[0].count, 10);
        assert!(!img.items.is_empty(), "{:?}", img.warnings);
        // The star at the start (and end) point of the circles.
        assert!(covered(&img, Point::from_mm(50.9, 0.0)));
        assert!(elapsed < std::time::Duration::from_secs(10), "{elapsed:?}");
        // A small draw still sweeps in full.
        let img = read(
            "%FSLAX46Y46*%%MOMM*%%AMSQ*21,1,1,1,0,0,0*%%ADD10SQ*%D10*\
             X0Y0D02*X10000000Y0D01*M02*",
        );
        assert!(covered(&img, Point::from_mm(5.0, 0.45)));
        assert_eq!(img.warnings.len(), 1, "{:?}", img.warnings);
        assert_eq!(img.warnings[0].code, "gerber.gerber.aperture-draw");
    }
}

#[cfg(test)]
mod round8_tests {
    //! Work and memory are asked before they are spent (GB8-1 to GB8-4, FZ8-6, FZ8-7).
    use super::*;
    use std::fmt::Write as _;

    const HEAD: &str = "%FSLAX24Y24*%%MOMM*%";

    /// The messages of the limit warnings.
    fn limits_hit(img: &Image) -> Vec<&Warning> {
        img.warnings
            .iter()
            .filter(|w| w.code == "gerber.gerber.limit")
            .collect()
    }

    /// Defaults with `crossings` for the pads and for the draws.
    fn crossings(crossings: usize) -> Limits {
        let work = Budget {
            crossings,
            ..Budget::new(Budget::MAX_VERTICES)
        };
        Limits {
            exposure: work,
            sweep: work,
            ..Limits::default()
        }
    }

    /// `n` vertical and `n` horizontal bars in one macro.
    fn grid(n: usize) -> String {
        let mut t = format!("{HEAD}%AMA*");
        for k in 0..n {
            let p = k as f64 * 0.01;
            write!(
                t,
                "20,1,.005,0,{p:.2},9,{p:.2},0*20,1,.005,{p:.2},0,{p:.2},9,0*"
            )
            .unwrap();
        }
        t + "%%ADD10A*%%ADD11C,1*%D10*X0Y0D03*D11*X0Y0D03*M02*"
    }

    #[test]
    fn bars_that_cross_all_others_are_bounded() {
        // 2 x 30 bars with two long sides each cross in 60 x 60 points.
        let img = read_limited(grid(30).as_bytes(), crossings(3_000));
        assert_eq!(limits_hit(&img).len(), 1, "{:?}", img.warnings);
        assert_eq!(img.items.len(), 1, "only the disc is left");
        let img = read_limited(grid(30).as_bytes(), crossings(5_000));
        assert_eq!(img.warnings, []);
        assert_eq!(img.items.len(), 2);
        // A million points are refused before they are worked out.
        let start = std::time::Instant::now();
        let img = read(&grid(1_000));
        assert_eq!(limits_hit(&img).len(), 1, "{:?}", img.warnings);
        assert!(start.elapsed().as_secs() < 60, "{:?}", start.elapsed());
    }

    #[test]
    fn a_comb_drawn_along_itself_is_bounded() {
        let n = 200;
        let mut t = format!("{HEAD}%AMA*4,1,{},0,-1", 2 * n + 1);
        for k in 0..n {
            let x = f64::from(k) * 0.01;
            write!(t, ",{x:.3},0,{:.3},1", x + 0.005).unwrap();
        }
        t += ",2,-1,0,-1,0*%%ADD10A*%D10*X0Y0D02*X90000D01*M02*";
        let img = read_limited(t.as_bytes(), crossings(10_000));
        assert_eq!(limits_hit(&img).len(), 1, "{:?}", img.warnings);
        // The comb itself, at both ends of the draw; the first has the drawn path.
        let at: Vec<_> = img.items.iter().map(|i| i.shape.bbox().min).collect();
        assert_eq!(at, [Point::from_mm(0.0, -1.0), Point::from_mm(9.0, -1.0)]);
        assert!(img.items[0].path.is_some() && img.items[1].path.is_none());
        let img = read(&t);
        assert!(limits_hit(&img).is_empty(), "{:?}", img.warnings);
        assert_eq!(img.items.len(), 1);
        assert_eq!(img.items[0].shape.bbox().max, Point::from_mm(11.0, 1.0));
    }

    #[test]
    fn discs_are_counted_before_they_are_flattened() {
        let t = format!(
            "{HEAD}%ADD10C,99000*%%ABD11*%D10*%SRX100000Y1I0J0*%X0Y0D03*%SR*%%LPC*%X0D03*%LPD*%\
             %AB*%D11*X0Y0D02*X1D01*M02*"
        );
        let limits = Limits {
            exposure: Budget::new(100_000),
            ..Limits::default()
        };
        let ((img, _), left) = read_counted(t.as_bytes(), limits);
        assert_eq!(limits_hit(&img).len(), 1, "{:?}", img.warnings);
        assert_eq!(left.exposure.vertices, 0);
        // With the real limits it stops at what one operation may hold.
        let ((img, _), left) = read_counted(t.as_bytes(), Limits::default());
        assert_eq!(limits_hit(&img).len(), 1, "{:?}", img.warnings);
        let used = Budget::MAX_VERTICES - left.exposure.vertices;
        assert!(used < MAX_HELD_VERTICES + 1_000, "{used}");
    }

    #[test]
    fn macros_are_counted_while_they_are_evaluated() {
        let limits = Limits {
            macro_segments: 10_000,
            macro_bytes: 100_000,
            ..Limits::default()
        };
        let thermals = "7,0,0,99999,9999,1,0*".repeat(1_000);
        let t = format!("{HEAD}%AMA*{thermals}%%ADD10A*%M02*");
        let ((img, _), left) = read_counted(t.as_bytes(), limits);
        assert_eq!(limits_hit(&img).len(), 1, "{:?}", img.warnings);
        assert_eq!(left.macro_segments, 0);
        // It stopped long before the last of the 1 000 statements.
        assert!(left.macro_bytes > 90_000, "{}", left.macro_bytes);
        // Statements without a piece count too: 100 a time, 21 bytes each.
        let mut t = format!("{HEAD}%AMA*{}%", "$1=1*".repeat(100));
        for d in 10..110 {
            write!(t, "%ADD{d}A*%").unwrap();
        }
        let ((img, _), left) = read_counted((t + "M02*").as_bytes(), limits);
        let hit = limits_hit(&img);
        assert_eq!(hit.len(), 1, "{:?}", img.warnings);
        assert!(hit[0].count > 40, "{hit:?}");
        assert_eq!(left.macro_bytes, 0);
    }

    /// A star of `corners` corners and 1 mm radius drawn along half a circle of 50 mm.
    fn star_on_an_arc(corners: u32) -> String {
        let mut t = format!("{HEAD}%AMA*4,1,{corners}");
        for k in 0..=corners {
            let turn = f64::from(k % corners) / f64::from(corners);
            let (sin, cos) = (std::f64::consts::TAU * turn).sin_cos();
            let r = if k % 2 == 0 { 1.0 } else { 0.6 };
            write!(t, ",{:.4},{:.4}", r * cos, r * sin).unwrap();
        }
        t + ",0*%%ADD10A*%D10*G75*X500000Y0D02*G03X-500000Y0I-500000J0D01*M02*"
    }

    #[test]
    fn a_round_macro_on_an_arc_is_drawn_in_full() {
        let img = read(&star_on_an_arc(200));
        assert_eq!(limits_hit(&img), [] as [&Warning; 0]);
        let [item] = img.items.as_slice() else {
            panic!("{} items", img.items.len());
        };
        let Shape::Polygon(band) = &item.shape else {
            panic!("{:?}", item.shape);
        };
        // Half a ring as wide as the star, and half the star at each end: at the start the
        // half behind the way, at the end the one ahead.
        assert_eq!(band.holes.len(), 0);
        let mm2 = signed_area(&band.outline.flatten(SWEEP_TOLERANCE)).abs() / 1e12;
        // Tips fill the gaps beside them, so the ends lie between a star and a disc.
        let ends = mm2 - std::f64::consts::PI * 50.0 * 2.0;
        let star = 100.0 * 0.6 * (std::f64::consts::TAU / 200.0).sin();
        assert!(ends > star && ends < std::f64::consts::PI, "{ends}");
        assert_eq!(band.outline.bbox().min.x, Point::from_mm(-51.0, 0.0).x);
        // Four times the crossings: only the two ends.
        let img = read(&star_on_an_arc(400));
        assert_eq!(limits_hit(&img).len(), 1, "{:?}", img.warnings);
        assert_eq!(img.items.len(), 2);
    }

    #[test]
    fn draws_past_a_sweep_budget_only_cost_what_they_add() {
        // 300 squares, all in one place.
        let mut t = format!("{HEAD}%AMA*{}%%ADD10A*%D10*", "21,1,1,1,0,0,0*".repeat(300));
        for _ in 0..2_000 {
            t += "X1D01*X0D01*";
        }
        t += "M02*";
        let limits = Limits {
            convex_sweep_points: 10_000,
            sweep: Budget::new(100_000),
            ..Limits::default()
        };
        let ((img, _), left) = read_counted(t.as_bytes(), limits);
        assert_eq!(limits_hit(&img).len(), 2, "{:?}", img.warnings);
        assert_eq!(left.sweep.vertices, 0);
        // One body a draw, not 300, each with its path. A straight draw stays exact while the
        // budget lasts.
        assert!(img.items.len() >= 4_000, "{}", img.items.len());
        assert!(img.items.len() <= 8_000, "{}", img.items.len());
        assert_eq!(img.items.iter().filter(|i| i.path.is_some()).count(), 4_000);
        for i in &img.items[..20] {
            assert_eq!(
                (i.shape.bbox().width(), i.shape.bbox().height()),
                (1_000_100, 1_000_000)
            );
        }
    }

    #[test]
    fn the_files_of_a_set_share_one_budget() {
        let t = format!("{HEAD}%ADD10C,1*%%SRX10Y10I1J1*%D10*X0Y0D03*%SR*%M02*");
        let mut budget = SetBudget(Limits {
            items: 250,
            ..Limits::default()
        });
        let read: Vec<(usize, usize)> = (0..4)
            .map(|_| read_bytes_within(t.as_bytes(), &mut budget).0)
            .map(|img| (img.items.len(), limits_hit(&img).len()))
            .collect();
        assert_eq!(read, [(100, 0), (100, 0), (50, 1), (0, 1)]);
        // A set starts with four files' worth, and one file cannot take more than its own.
        let mut budget = SetBudget::default();
        assert_eq!(budget.0.items, 4 * MAX_ITEMS);
        assert_eq!(
            read_bytes_within(t.as_bytes(), &mut budget).0,
            super::read(&t)
        );
        assert_eq!(budget.0.items, 4 * MAX_ITEMS - 100);
        assert_eq!(budget.0.segments, 4 * MAX_SEGMENTS - 100);
    }
}
