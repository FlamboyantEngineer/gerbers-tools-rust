//! Writes fabrication files from a board: one Gerber file (RS-274X with X2 attributes) for a
//! layer, one Excellon file for the holes that are drilled together.
//!
//! [`layer`] writes what a [`Board`] has on a layer, whatever made the board. A host with shapes of
//! its own, such as the openings of a stencil, puts them into an empty board as
//! [`Graphic`]s.
//!
//! ```
//! use ecad_model::board::{Graphic, Pad, PadShape};
//! use ecad_model::geometry::{Shape, Size, Stroke, mm};
//! use ecad_model::{Board, Layer, Point, Side};
//! use gerber_tools::write::{Options, drill, drill_sets, layer};
//!
//! let mut board = Board::new(2);
//! board.pads.push(Pad {
//!     shape: PadShape::Rect,
//!     size: Size::new(mm(1.2), mm(0.8)),
//!     position: Point::from_mm(10.0, 5.0),
//!     ..Pad::default()
//! });
//! let opening = Shape::Circle { center: Point::from_mm(3.0, 4.0), radius: mm(0.5) };
//! board.graphics.push(Graphic {
//!     filled: true,
//!     ..Graphic::new(Layer::SolderPaste(Side::Top), opening, Stroke::default())
//! });
//!
//! let options = Options {
//!     generator: Some(["Example", "Panel maker", "1.0"].map(String::from)),
//!     created: Some("2026-05-01T12:00:00Z".to_owned()),
//!     ..Options::default()
//! };
//! let copper = layer(&board, Layer::TOP_COPPER, &options)?;
//! assert!(copper.text.contains("%ADD10R,1.2X0.8*%"));
//! assert!(copper.text.contains("X10000000Y5000000D03*"));
//! let paste = layer(&board, Layer::SolderPaste(Side::Top), &options)?;
//! assert_eq!((paste.objects, paste.diagnostics.len()), (1, 0));
//! for set in drill_sets(&board) {
//!     let holes = drill(&board, set, &options)?;
//!     println!("{}", holes.text);
//! }
//! # Ok::<(), gerber_tools::write::WriteError>(())
//! ```
//!
//! Nothing here reads a clock or names a file. The same board and options give the same bytes.

mod aperture;
mod drill;
mod outline;
mod plot;

use std::fmt;
use std::fmt::Write as _;

use ecad_model::board::{Graphic, Pad, PadKind, Zone};
use ecad_model::geometry::{Contour, Coord, Dash, PathSegment, Point, Polygon, Shape};
use ecad_model::{Board, Diagnostic, Layer, Side, outline as shapes};

pub use drill::{DrillSet, drill, drill_sets};
use plot::{Plot, Tag};
#[cfg(feature = "serde")]
use serde::{Deserialize, Serialize};

/// How far a chain of lines may be from the curve it stands for, in nanometres.
const TOLERANCE: f64 = 1_000.0;

/// The unit of a file.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
#[cfg_attr(feature = "serde", serde(rename_all = "snake_case"))]
pub enum Unit {
    /// Millimetres.
    #[default]
    Millimetres,
    /// Inches.
    Inches,
}

/// The unit and the digits of the coordinates in a file. The default, millimetres with four integer
/// and six decimal digits, holds every nanometre up to 10 m.
///
/// An Excellon file has decimal points, so only the unit and the decimal digits count there.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
#[cfg_attr(feature = "serde", serde(default))]
pub struct Format {
    /// Unit.
    pub unit: Unit,
    /// Integer digits, 1 to 6.
    pub integers: u8,
    /// Decimal digits, 3 to 6. The Gerber format specification asks for 5 or 6.
    pub decimals: u8,
}

impl Default for Format {
    fn default() -> Self {
        Self {
            unit: Unit::Millimetres,
            integers: 4,
            decimals: 6,
        }
    }
}

impl Format {
    fn check(self) -> Result<(), WriteError> {
        if (1..=6).contains(&self.integers) && (3..=6).contains(&self.decimals) {
            Ok(())
        } else {
            Err(WriteError::Digits(self))
        }
    }

    fn unit_length(self) -> f64 {
        match self.unit {
            Unit::Millimetres => 1e6,
            Unit::Inches => 25.4e6,
        }
    }

    /// A length in the smallest steps of the format, a whole number.
    fn steps(self, nm: Coord) -> f64 {
        let step = self.unit_length() / 10f64.powi(self.decimals.into());
        // Adding zero turns -0 into 0.
        (nm as f64 / step).round() + 0.0
    }

    /// Whether so many steps have no more digits than the format.
    fn holds(self, steps: f64) -> bool {
        steps.abs() < 10f64.powi((self.integers + self.decimals).into())
    }

    /// A length with a decimal point and the decimals of the format.
    fn decimal(self, nm: Coord) -> String {
        let value = self.steps(nm) / 10f64.powi(self.decimals.into());
        format!("{value:.*}", usize::from(self.decimals))
    }

    /// A size with a decimal point, exact to a nanometre whatever the digits of coordinates.
    fn size(self, nm: Coord) -> String {
        let decimals = match self.unit {
            Unit::Millimetres => 6,
            Unit::Inches => 8,
        };
        let text = format!("{:.decimals$}", nm as f64 / self.unit_length() + 0.0);
        text.trim_end_matches('0').trim_end_matches('.').to_owned()
    }
}

/// How files are written. The default is a file without a word on who made it and when.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
#[cfg_attr(feature = "serde", serde(default))]
pub struct Options {
    /// Unit and digits.
    pub format: Format,
    /// Vendor, application and version for the attribute `GenerationSoftware`.
    pub generator: Option<[String; 3]>,
    /// The time for the attribute `CreationDate`, in the form `2026-05-01T12:00:00+02:00`.
    pub created: Option<String>,
    /// The value of the attribute `FileFunction` of a layer in place of the one that follows from
    /// the layer, such as `Vcut` for a mechanical layer. Drill files do not use it.
    pub function: Option<String>,
    /// Width of lines that have none of their own: of the board outline and of zero-width strokes.
    pub hairline: Coord,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            format: Format::default(),
            generator: None,
            created: None,
            function: None,
            hairline: 100_000,
        }
    }
}

/// A file as text, and what it lacks.
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
#[non_exhaustive]
pub struct Written {
    /// The file. It is ASCII.
    pub text: String,
    /// How many shapes or holes it has: 0 for an empty file, which is valid.
    pub objects: usize,
    /// What the board has on the layer and the file does not.
    pub diagnostics: Vec<Diagnostic>,
}

/// Why a file cannot be written.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum WriteError {
    /// Digits that no reader has to accept.
    Digits(Format),
    /// A coordinate with more integer digits than the format has.
    OutOfRange {
        /// The place on the board.
        at: Point,
    },
    /// A negative plane whose copper is more than the inverse of what is drawn on its layer: it has
    /// zones, or pads and vias go through it and need clearances. Give its copper as filled zones
    /// and take the layer out of [`Board::negative_planes`].
    NegativePlane(Layer),
}

impl fmt::Display for WriteError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Digits(format) => write!(
                f,
                "coordinates cannot have {} integer and {} decimal digits; 1 to 6 and 3 to 6 are \
                 possible",
                format.integers, format.decimals
            ),
            Self::OutOfRange { at } => write!(
                f,
                "the coordinate X {} mm, Y {} mm has too many digits for the format of the file",
                ecad_model::geometry::to_mm(at.x),
                ecad_model::geometry::to_mm(at.y)
            ),
            Self::NegativePlane(layer) => write!(
                f,
                "{} is a negative plane with zones, pads or vias; its copper has to be given as \
                 filled zones",
                layer.key()
            ),
        }
    }
}

impl std::error::Error for WriteError {}

/// Writes one layer of a board as a Gerber file.
///
/// Objects keep the order in which they lie on each other: zones, tracks, graphics, then pads and
/// vias. The board outline is written from [`Board::outlines`] and [`Board::cutouts`], and from the
/// graphics of its layer only when there are none. Keep-outs are left out, but for those on
/// [`Layer::KeepOut`]. For holes see [`drill`].
///
/// Texts need a font, so they are not drawn: turn them into graphics or zones before. Their number is in
/// [`Written::diagnostics`], as everything else that is not written as the board has it.
///
/// # Errors
///
/// For a format without a meaning, a coordinate that the format cannot hold, and a negative plane
/// that is not just an inverted picture ([`WriteError::NegativePlane`]).
pub fn layer(board: &Board, layer: Layer, options: &Options) -> Result<Written, WriteError> {
    options.format.check()?;
    let negative = board.negative_planes.contains(&layer);
    if negative && !is_plain_image(board, layer) {
        return Err(WriteError::NegativePlane(layer));
    }
    let mut draw = Draw {
        board,
        layer,
        hairline: options.hairline,
        plot: Plot::new(board, options.format),
        omissions: Omissions::default(),
    };
    draw.all()?;
    draw.omissions.unchecked = draw.plot.unchecked;
    let function = match &options.function {
        Some(function) => escape_fields(function),
        None => file_function(board, layer),
    };
    // A solder mask is drawn as its openings.
    let inverse = negative || matches!(layer, Layer::SolderMask(_));
    let polarity = if inverse { "Negative" } else { "Positive" };
    let attributes: String = file_attributes(options)
        .into_iter()
        .chain([
            format!("TF.FileFunction,{function}"),
            format!("TF.FilePolarity,{polarity}"),
        ])
        .fold(String::new(), |mut text, attribute| {
            // Writing to a `String` cannot fail.
            let _ = writeln!(text, "%{attribute}*%");
            text
        });
    Ok(Written {
        objects: draw.plot.objects,
        text: draw.plot.finish(&attributes),
        diagnostics: draw.omissions.diagnostics(&board.layer_name(layer)),
    })
}

/// Who made the files and when, as attributes without their `%` or comment signs.
fn file_attributes(options: &Options) -> Vec<String> {
    let generator = options.generator.as_ref().map(|fields| {
        let [vendor, application, version] = fields.each_ref().map(|f| escape(f));
        format!("TF.GenerationSoftware,{vendor},{application},{version}")
    });
    let created = options
        .created
        .as_ref()
        .map(|date| format!("TF.CreationDate,{}", escape(date)));
    generator.into_iter().chain(created).collect()
}

/// The fields of an attribute, which have commas between them, in ASCII.
fn escape_fields(text: &str) -> String {
    text.split(',').map(escape).collect::<Vec<_>>().join(",")
}

/// A text as one field of an attribute, in ASCII.
fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '%' | '*' | ',' | '\\' | '\0'..'\x20' | '\x7f'.. => {
                let code = u32::from(c);
                // Writing to a `String` cannot fail.
                let _ = if code > 0xffff {
                    write!(out, "\\U{code:08X}")
                } else {
                    write!(out, "\\u{code:04X}")
                };
            }
            _ => out.push(c),
        }
    }
    out
}

/// The number of a copper layer from the top, 1 for the first.
fn copper_number(board: &Board, layer: Layer) -> u8 {
    match layer {
        Layer::BOTTOM_COPPER => board.copper_layer_count.max(1),
        Layer::Copper(n) => n + 1,
        _ => 0,
    }
}

fn file_function(board: &Board, layer: Layer) -> String {
    let side = |side: Side| match side {
        Side::Top => "Top",
        Side::Bottom => "Bot",
    };
    match layer {
        Layer::Copper(_) => {
            let place = layer.side().map_or("Inr", side);
            format!("Copper,L{},{place}", copper_number(board, layer))
        }
        Layer::Silkscreen(s) => format!("Legend,{}", side(s)),
        Layer::SolderMask(s) => format!("Soldermask,{}", side(s)),
        Layer::SolderPaste(s) => format!("Paste,{}", side(s)),
        Layer::Adhesive(s) => format!("Glue,{}", side(s)),
        Layer::Fabrication(s) => format!("AssemblyDrawing,{}", side(s)),
        Layer::BoardOutline if board.build.edge_plating || !board.plated_edges.is_empty() => {
            "Profile,P".to_owned()
        }
        Layer::BoardOutline => "Profile,NP".to_owned(),
        Layer::Drill => "Drillmap".to_owned(),
        Layer::Courtyard(_) | Layer::Mechanical(_) | Layer::User(_) | Layer::KeepOut => {
            let info = board.layers.iter().find(|info| info.layer == layer);
            let known = info.and_then(|info| info.function.as_deref());
            match known.filter(|function| is_standard_function(function)) {
                Some(function) => escape_fields(function),
                None => format!("OtherDrawing,{}", escape(&board.layer_name(layer))),
            }
        }
    }
}

/// Whether a function that the source of a board gives a layer is one of a Gerber file.
fn is_standard_function(function: &str) -> bool {
    /// The functions of the format that no layer of the model stands for.
    const FUNCTIONS: [&str; 15] = [
        "ArrayDrawing",
        "Carbonmask",
        "Depthrout",
        "FabricationDrawing",
        "Goldmask",
        "Heatsinkmask",
        "Other",
        "OtherDrawing",
        "Pads",
        "Peelablemask",
        "Silvermask",
        "Tinmask",
        "Vcut",
        "Vcutmap",
        "Viafill",
    ];
    let kind = function.split(',').next().unwrap_or(function);
    FUNCTIONS.contains(&kind)
}

/// Whether a negative plane is nothing but the inverse of the tracks and graphics on it.
fn is_plain_image(board: &Board, layer: Layer) -> bool {
    let zone = |z: &Zone| z.layer == layer && z.keepout.is_none();
    let drilled = |p: &Pad| p.drill.is_some() && p.copper.is_some_and(|c| c.contains(layer));
    !board.zones.iter().any(zone)
        && !board.pads.iter().any(drilled)
        && !board.vias.iter().any(|v| v.span.contains(layer))
}

/// What a file cannot show, counted.
#[derive(Default)]
struct Omissions {
    texts: u32,
    unfilled: u32,
    dashes: u32,
    endings: u32,
    unchecked: u32,
}

impl Omissions {
    fn diagnostics(&self, layer: &str) -> Vec<Diagnostic> {
        [
            (
                self.texts,
                "gerber.write.text",
                "text(s) are left out: they have to be turned into shapes first",
            ),
            (
                self.unfilled,
                "gerber.write.unfilled-zone",
                "zone(s) without a stored fill are left out: they have to be filled first",
            ),
            (
                self.dashes,
                "gerber.write.dashed-line",
                "dashed or dotted line(s) are drawn as continuous lines",
            ),
            (
                self.endings,
                "gerber.write.line-ending",
                "line(s) are drawn without the figures at their ends",
            ),
            (
                self.unchecked,
                "gerber.write.unchecked-holes",
                "area(s) are too complex to find out whether their holes overlap; where they do, \
                 the picture may be wrong",
            ),
        ]
        .into_iter()
        .filter(|(count, ..)| *count > 0)
        .map(|(count, code, what)| {
            Diagnostic::warning(code, format!("{layer}: {count} {what}."))
                .on_layer(layer)
                .times(count)
        })
        .collect()
    }
}

struct Draw<'a> {
    board: &'a Board,
    layer: Layer,
    hairline: Coord,
    plot: Plot<'a>,
    omissions: Omissions,
}

impl<'a> Draw<'a> {
    fn all(&mut self) -> Result<(), WriteError> {
        let (board, layer) = (self.board, self.layer);
        let contours = board.outlines.iter().chain(&board.cutouts);
        if layer == Layer::BoardOutline && contours.clone().any(|c| !c.is_empty()) {
            let tag = Tag {
                function: Some("Profile"),
                ..Tag::default()
            };
            return contours
                .into_iter()
                .try_for_each(|c| self.plot.stroke(&closed(c), self.hairline, tag));
        }
        for zone in board.zones.iter().filter(|z| z.layer == layer) {
            self.zone(zone)?;
        }
        let copper = layer.is_copper();
        for track in board.tracks.iter().filter(|t| t.layer == layer) {
            let tag = Tag {
                function: copper.then_some("Conductor"),
                net: track.net.filter(|_| copper),
                component: track.component,
                pad: None,
            };
            self.outline(&track.shape, track.width, tag)?;
        }
        for graphic in board.graphics.iter().filter(|g| g.layer == layer) {
            if graphic.keepout.is_none() || layer == Layer::KeepOut {
                self.graphic(graphic)?;
            }
        }
        self.plot.polarity(false);
        self.pads()?;
        self.vias()?;
        let texts = board.texts.iter();
        let texts = texts.filter(|t| t.layer == layer && t.text.visible);
        self.omissions.texts = u32::try_from(texts.count()).unwrap_or(u32::MAX);
        Ok(())
    }

    fn zone(&mut self, zone: &'a Zone) -> Result<(), WriteError> {
        let tag = Tag {
            net: zone.net.filter(|_| self.layer.is_copper()),
            component: zone.component,
            ..Tag::default()
        };
        if zone.keepout.is_some() {
            if self.layer == Layer::KeepOut {
                let area = Polygon {
                    outline: zone.outline.clone(),
                    holes: zone.holes.clone(),
                };
                self.plot.fill(&area, tag)?;
            }
            return Ok(());
        }
        self.omissions.unfilled += u32::from(zone.fill.is_empty());
        zone.fill.iter().try_for_each(|p| self.plot.fill(p, tag))
    }

    fn graphic(&mut self, graphic: &'a Graphic) -> Result<(), WriteError> {
        let tag = Tag {
            net: graphic.net.filter(|_| self.layer.is_copper()),
            component: graphic.component,
            ..Tag::default()
        };
        self.plot.polarity(graphic.clear);
        let area = graphic.filled.then(|| area(&graphic.shape)).flatten();
        let stroke = &graphic.stroke;
        if let Some(polygon) = &area {
            if let Shape::Circle { center, radius } = graphic.shape {
                let diameter = radius.saturating_mul(2);
                let around = stroke.width.max(0);
                return self.plot.disc(center, diameter.saturating_add(around), tag);
            }
            self.plot.fill(polygon, tag)?;
        }
        // A filled shape has an edge of its own only when that has a width.
        if stroke.is_none() || (stroke.width == 0 && area.is_some()) {
            return Ok(());
        }
        self.omissions.dashes += u32::from(stroke.dash != Dash::Solid);
        self.omissions.endings += u32::from(stroke.has_endings());
        self.outline(&graphic.shape, stroke.width, tag)
    }

    /// Draws along a shape: an open one from end to end, a closed one around it.
    fn outline(&mut self, shape: &Shape, width: Coord, tag: Tag<'a>) -> Result<(), WriteError> {
        let width = if width == 0 { self.hairline } else { width };
        let line = |points: &[Point]| Contour {
            start: points.first().copied().unwrap_or_default(),
            segments: points[points.len().min(1)..]
                .iter()
                .map(|&to| PathSegment::Line { to })
                .collect(),
        };
        let path = match shape {
            Shape::Line { start, end } => line(&[*start, *end]),
            Shape::Polyline { points } => line(points),
            Shape::Bezier { points } => {
                let steps = shapes::bezier_steps(points, TOLERANCE);
                line(&shapes::flatten_bezier(points, steps))
            }
            Shape::Arc { center, sweep, .. } => {
                let Some([start, _, end]) = shape.start_mid_end() else {
                    return Ok(());
                };
                if !sweep.is_finite() {
                    return Ok(());
                }
                let full = sweep.abs() >= 360.0;
                Contour {
                    start,
                    segments: vec![PathSegment::Arc {
                        center: *center,
                        to: if full { start } else { end },
                        sweep: sweep.clamp(-360.0, 360.0),
                    }],
                }
            }
            Shape::Circle { center, radius } => {
                let start = *center + Point::new(*radius, 0);
                Contour {
                    start,
                    segments: vec![PathSegment::Arc {
                        center: *center,
                        to: start,
                        sweep: 360.0,
                    }],
                }
            }
            Shape::Ellipse { .. } | Shape::Rect { .. } | Shape::Polygon(_) => {
                let Some(area) = area(shape) else {
                    return Ok(());
                };
                return std::iter::once(&area.outline)
                    .chain(&area.holes)
                    .try_for_each(|c| self.plot.stroke(&closed(c), width, tag));
            }
        };
        self.plot.stroke(&path, width, tag)
    }

    fn pads(&mut self) -> Result<(), WriteError> {
        for pad in &self.board.pads {
            let (polygons, on_copper) = match self.layer {
                Layer::Copper(_) => {
                    let Some(copper) = pad.copper_on(self.layer) else {
                        continue;
                    };
                    (pad.placed_polygons(&copper, 0), true)
                }
                Layer::SolderMask(side) if pad.mask_open(side) => {
                    let margin = pad.mask_margin.unwrap_or(0);
                    (pad.placed_polygons(&pad.mask_geometry(side), margin), false)
                }
                Layer::SolderPaste(side) => (pad.paste_polygons(side), false),
                _ => continue,
            };
            let tag = Tag {
                function: on_copper.then(|| pad_function(pad)),
                net: pad.net.filter(|_| on_copper),
                component: pad.component,
                pad: Some(pad.number.as_str()).filter(|n| on_copper && !n.is_empty()),
            };
            self.plot.flash(&polygons, pad.position, tag)?;
        }
        Ok(())
    }

    fn vias(&mut self) -> Result<(), WriteError> {
        for via in &self.board.vias {
            let (diameter, tag) = match self.layer {
                Layer::Copper(_) => {
                    let tag = Tag {
                        function: Some("ViaPad"),
                        net: via.net,
                        ..Tag::default()
                    };
                    (via.land_on(self.layer), tag)
                }
                Layer::SolderMask(side) => {
                    let outer = match side {
                        Side::Top => Layer::TOP_COPPER,
                        Side::Bottom => Layer::BOTTOM_COPPER,
                    };
                    let opening = via.mask_opening(side);
                    (opening.filter(|_| via.span.contains(outer)), Tag::default())
                }
                _ => return Ok(()),
            };
            if let Some(diameter) = diameter {
                self.plot.disc(via.position, diameter, tag)?;
            }
        }
        Ok(())
    }
}

fn pad_function(pad: &Pad) -> &'static str {
    match pad.kind {
        PadKind::Smd if pad.mask_margin.is_some_and(|m| m < 0) => "SMDPad,SMDef",
        PadKind::Smd => "SMDPad,CuDef",
        PadKind::ThroughHole => "ComponentPad",
        PadKind::NonPlated => "WasherPad",
        PadKind::Connector => "ConnectorPad",
    }
}

/// The contour with a line back to its start where that is missing.
fn closed(contour: &Contour) -> Contour {
    let mut contour = contour.clone();
    let start = contour.start;
    if contour.segments.last().is_some_and(|s| s.end() != start) {
        contour.segments.push(PathSegment::Line { to: start });
    }
    contour
}

/// The area of a closed shape, or `None` for an open one.
fn area(shape: &Shape) -> Option<Polygon> {
    let outline = match shape {
        Shape::Polygon(polygon) => return Some(polygon.clone()),
        Shape::Circle { center, radius } => Contour::circle(*center, *radius),
        Shape::Rect {
            min,
            max,
            corner_radius,
        } => {
            let low = Point::new(min.x.min(max.x), min.y.min(max.y));
            let high = Point::new(min.x.max(max.x), min.y.max(max.y));
            Contour::rounded_rect(low, high, *corner_radius)
        }
        Shape::Ellipse {
            center,
            radius_x,
            radius_y,
            rotation,
        } => {
            let turn = if rotation.is_finite() { *rotation } else { 0.0 };
            let radius = (*radius_x).max(*radius_y);
            let circle = shapes::arc_points(Point::ZERO, radius, 0.0, 360.0, TOLERANCE);
            let steps = circle.len().max(8);
            let points: Vec<Point> = (0..steps)
                .map(|k| {
                    let (sin, cos) = (std::f64::consts::TAU * k as f64 / steps as f64).sin_cos();
                    let at = Point::from_f64(*radius_x as f64 * cos, *radius_y as f64 * sin);
                    *center + at.rotated(Point::ZERO, turn)
                })
                .collect();
            Contour::from_points(&points)
        }
        Shape::Line { .. } | Shape::Arc { .. } | Shape::Polyline { .. } | Shape::Bezier { .. } => {
            return None;
        }
    };
    Some(Polygon::simple(outline))
}
