//! Turns a parsed ODB++ step into an [`ecad_model`] board.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::rc::Rc;

use ecad_model::board::{
    Board, BoardText, Component, Drill, Graphic, Hole, NetId, NetInterner, Pad, PadCopper, PadKind,
    PadShape, TextRole, Track, Via, ViaMask, ViaProtection, Zone,
};
use ecad_model::fabrication::{
    Evidence, Flash, HoleFunction, HoleRecord, LandFunction, LandRecord,
};
use ecad_model::geometry::{
    BBox, Contour, Coord, PathSegment, Point, Polygon, Shape, Size, Stroke, Text, TextMetrics,
    TextStyle, normalize_degrees, signed_area,
};
use ecad_model::layer::{Layer, LayerInfo, LayerSpan, Side, StackEntry, StackMaterial};
use ecad_model::outline::DEFAULT_TOLERANCE;
use ecad_model::stackup::DielectricKind;
use ecad_model::{Design, Diagnostic, Owner};

use super::facts::{Basis, Tools, Uses};
use super::parse::{
    self, Block, Comp, Eda, Feature, Features, Kind, Mount, Orient, SubnetKind, Units,
};
use super::symbols::Std;
use super::{Job, MatrixLayer, Quota, Step};
use crate::Error;
use crate::aperture::{Budget, Exposed, Piece, convex_hull, pieces_cost, stadium};
use crate::protection::{self, Mark, Marks};
use crate::warning::Warnings;
use crate::{NetlistReport, ProfileReport, ProfileSource};

/// Deepest nesting of user symbols inside user symbols.
const MAX_SYMBOL_DEPTH: usize = 8;
/// Most geometry (pieces plus their outline segments) one expanded user symbol may hold:
/// nesting multiplies the pieces at every level, so a few kilobytes could make millions.
const MAX_SYMBOL_SEGMENTS: usize = 100_000;
/// Most geometry (pieces plus their outline segments) the user symbols and package outlines
/// placed on one board may add, so that many placements of a large one stay bounded too. A standard symbol has
/// a bounded size, so its placements are linear in the input and not counted.
const MAX_PLACED_SEGMENTS: usize = 5_000_000;
/// Line width of the ODB++ standard font at width factor 1: 12 mil.
const FONT_LINE: Coord = 304_800;
/// Copper thickness for one ounce per square foot.
const COPPER_OZ: f64 = 34_798.0;
/// A `.copper_weight` of a metric file is a thickness in micrometres. Some writers keep ounces
/// there. The copper of a board is thicker than this many micrometres, so a smaller value is in
/// ounces.
const MIN_FOIL_UM: f64 = 5.0;
/// Up to this many, a metric `.copper_weight` could be ounces (heavy copper) as well as
/// micrometres (a thin foil), so how it is read is reported.
const MAX_WEIGHT_OZ: f64 = 10.0;
/// Most layer names one message gives.
const MAX_NAMES: usize = 10;

/// The steps of the job, in the column order of its matrix.
pub(crate) fn steps(job: &Job<'_>) -> Result<Vec<Step>, Error> {
    job.intact(matrix(job).map(|blocks| {
        let names = block_steps(&blocks);
        let preferred = preferred_step(job, &names);
        let step = |(i, name): (usize, String)| Step {
            panel: is_panel(job, &name),
            parts: has_parts(job, &name),
            preferred: preferred == Some(i),
            name,
        };
        names.into_iter().enumerate().map(step).collect()
    }))
}

/// The blocks of the matrix.
fn matrix(job: &Job<'_>) -> Result<Vec<Block>, Error> {
    let text = job
        .text(super::MATRIX)
        .ok_or(Error::Matrix("matrix/matrix cannot be read"))?;
    Ok(parse::structured(&text, &job.quota).1)
}

// The step is one folder name even when the matrix itself supplies it.
fn step_name(name: &str) -> bool {
    !name.is_empty() && !name.contains(['/', '\\'])
}

fn block_steps(blocks: &[Block]) -> Vec<String> {
    let mut steps: Vec<(i64, String)> = blocks
        .iter()
        .filter(|b| b.name == "STEP")
        .filter_map(|b| {
            Some((
                b.get("COL").and_then(|c| c.parse().ok()).unwrap_or(0),
                b.get("NAME").filter(|name| step_name(name))?.to_owned(),
            ))
        })
        .collect();
    steps.sort_by_key(|s| s.0);
    steps.into_iter().map(|s| s.1).collect()
}

/// What a matrix layer holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Class {
    Copper,
    Mask,
    Paste,
    Silk,
    Component,
    Drill,
    Rout,
    Dielectric,
    Other,
}

/// A layer of the matrix.
#[derive(Debug, Clone)]
struct MLayer {
    name: String,
    key: String,
    class: Class,
    board: bool,
    negative: bool,
    start: Option<String>,
    end: Option<String>,
    add_type: String,
    /// `TYPE`, with `ADD_TYPE` behind a comma, for a layer the model has no name for.
    function: String,
    /// `DIELECTRIC_TYPE`.
    kind: Option<DielectricKind>,
    /// `DIELECTRIC_NAME`: the material.
    substance: String,
    /// The model layer it draws on, when it draws.
    layer: Option<Layer>,
    side: Option<Side>,
}

fn class_of(kind: &str) -> Class {
    match kind {
        "SIGNAL" | "POWER_GROUND" | "MIXED" => Class::Copper,
        "SOLDER_MASK" => Class::Mask,
        "SOLDER_PASTE" => Class::Paste,
        "SILK_SCREEN" => Class::Silk,
        "COMPONENT" => Class::Component,
        "DRILL" => Class::Drill,
        "ROUT" => Class::Rout,
        "DIELECTRIC" => Class::Dielectric,
        _ => Class::Other,
    }
}

/// The matrix layers in row order, each given its model layer.
fn matrix_layers(blocks: &[Block], board: &mut Board) -> Vec<MLayer> {
    let mut rows: Vec<(i64, &Block)> = blocks
        .iter()
        .filter(|b| b.name == "LAYER")
        .map(|b| (b.get("ROW").and_then(|r| r.parse().ok()).unwrap_or(0), b))
        .collect();
    rows.sort_by_key(|r| r.0);
    let mut layers: Vec<MLayer> = rows
        .iter()
        .filter_map(|(_, b)| {
            let name = b.get("NAME")?.to_owned();
            let kinds = ["TYPE", "ADD_TYPE"].into_iter().filter_map(|k| b.get(k));
            let kinds: Vec<String> = kinds
                .filter(|k| !k.is_empty())
                .map(str::to_ascii_uppercase)
                .collect();
            let nonempty = |k: &str| {
                b.get(k)
                    .filter(|v| !v.is_empty())
                    .map(str::to_ascii_lowercase)
            };
            Some(MLayer {
                key: name.to_ascii_lowercase(),
                name,
                class: class_of(&b.get("TYPE").unwrap_or("").to_ascii_uppercase()),
                board: b
                    .get("CONTEXT")
                    .is_none_or(|c| c.eq_ignore_ascii_case("BOARD")),
                negative: b
                    .get("POLARITY")
                    .is_some_and(|p| p.eq_ignore_ascii_case("NEGATIVE")),
                start: nonempty("START_NAME"),
                end: nonempty("END_NAME"),
                function: kinds.join(","),
                add_type: b.get("ADD_TYPE").unwrap_or("").to_ascii_uppercase(),
                kind: match b.get("DIELECTRIC_TYPE").map(str::to_ascii_uppercase) {
                    Some(k) if k == "CORE" => Some(DielectricKind::Core),
                    Some(k) if k == "PREPREG" => Some(DielectricKind::Prepreg),
                    _ => None,
                },
                substance: b.get("DIELECTRIC_NAME").unwrap_or("").to_owned(),
                layer: None,
                side: None,
            })
        })
        .collect();
    let coppers: Vec<usize> = (0..layers.len())
        .filter(|&i| layers[i].board && layers[i].class == Class::Copper)
        .collect();
    let n = coppers.len();
    board.copper_layer_count = u8::try_from(n).unwrap_or(u8::MAX);
    for (k, &i) in coppers.iter().enumerate() {
        layers[i].layer = Some(if k == 0 {
            Layer::TOP_COPPER
        } else if k + 1 == n {
            Layer::BOTTOM_COPPER
        } else {
            Layer::Copper(u8::try_from(k).unwrap_or(254).min(254))
        });
    }
    let (first, last) = (coppers.first().copied(), coppers.last().copied());
    let mut user: u8 = crate::FIRST_FREE_USER_LAYER;
    let mut next_user = || {
        let l = Layer::User(user);
        user = user.saturating_add(1);
        l
    };
    for (i, l) in layers.iter_mut().enumerate() {
        let side = match (first, last) {
            (Some(f), _) if i < f => Some(Side::Top),
            (_, Some(l)) if i > l => Some(Side::Bottom),
            (None, None) => Some(if l.key.contains("bot") {
                Side::Bottom
            } else {
                Side::Top
            }),
            _ => None,
        };
        l.side = side;
        if l.layer.is_some() {
            continue;
        }
        l.layer = match (l.class, side) {
            (Class::Mask, Some(s)) if l.board && l.add_type != "COVERLAY" => {
                Some(Layer::SolderMask(s))
            }
            (Class::Paste, Some(s)) if l.board => Some(Layer::SolderPaste(s)),
            (Class::Silk, Some(s)) if l.board => Some(Layer::Silkscreen(s)),
            (Class::Drill, _) if l.board => Some(Layer::Drill),
            (Class::Copper | Class::Component | Class::Dielectric, _) => None,
            _ if l.board => Some(next_user()),
            _ => None,
        };
    }
    for l in &layers {
        if let Some(layer) = l.layer
            && !board.layers.iter().any(|i| i.layer == layer)
        {
            board.layers.push(LayerInfo {
                function: matches!(layer, Layer::User(_))
                    .then(|| l.function.clone())
                    .filter(|f| !f.is_empty()),
                ..LayerInfo::new(layer, l.name.clone())
            });
        }
        if l.negative
            && l.class == Class::Copper
            && let Some(layer) = l.layer
        {
            board.negative_planes.push(layer);
            // The features are all gaps that the plane has. The model would add its usual ones around pins and vias.
            board.plane_clearance = Some(0);
        }
    }
    layers
}

/// Picks the step to read.
fn choose_step(job: &Job<'_>, steps: &[String], options: &super::Options) -> Result<String, Error> {
    if let Some(want) = &options.step {
        return steps
            .iter()
            .find(|s| s.eq_ignore_ascii_case(want))
            .cloned()
            .or_else(|| {
                let w = want.to_ascii_lowercase();
                (step_name(&w) && job.has_dir(&format!("steps/{w}"))).then_some(want.clone())
            })
            .ok_or_else(|| Error::MissingStep {
                wanted: want.clone(),
                available: steps.to_vec(),
            });
    }
    preferred_step(job, steps)
        .and_then(|i| steps.get(i).cloned())
        .ok_or(Error::Matrix("the matrix names no step"))
}

/// Whether a step has EDA data or components.
fn has_parts(job: &Job<'_>, step: &str) -> bool {
    let k = step.to_ascii_lowercase();
    job.has(&format!("steps/{k}/eda/data"))
        || job.has_dir(&format!("steps/{k}/layers/comp_+_top"))
        || job.has_dir(&format!("steps/{k}/layers/comp_+_bot"))
}

/// Whether a step repeats others.
fn is_panel(job: &Job<'_>, step: &str) -> bool {
    job.shared_text(&format!("steps/{}/stephdr", step.to_ascii_lowercase()))
        .is_some_and(|t| t.contains("STEP-REPEAT"))
}

/// The step that is read when the caller names none.
fn preferred_step(job: &Job<'_>, steps: &[String]) -> Option<usize> {
    let first = |wanted: &dyn Fn(&str) -> bool| steps.iter().position(|s| wanted(s));
    first(&|s| has_parts(job, s) && !is_panel(job, s))
        .or_else(|| first(&|s| has_parts(job, s)))
        .or_else(|| first(&|s| !is_panel(job, s)))
        .or_else(|| first(&|_| true))
}

/// Symbol geometry, cached by name.
struct Symbols<'j, 'a> {
    job: &'j Job<'a>,
    /// Units of a user symbol that declares none: the job's.
    units: Units,
    cache: HashMap<(String, Units), Option<Rc<[Exposed]>>>,
    busy: HashSet<String>,
    /// The unknown symbols, with the number of features that use each.
    unknown: BTreeMap<String, usize>,
    /// How far each symbol reaches from its origin; `None` when it draws nothing.
    reach: HashMap<(String, Units), Option<Coord>>,
    /// What [`Symbols::land_shape`] found for user symbols named like a standard one.
    same: HashMap<(String, Units), bool>,
    warnings: Warnings,
    /// Geometry that placed user symbols may still add (see [`MAX_PLACED_SEGMENTS`]).
    placed_left: usize,
    /// Work of combining positive and negative features that user symbols may still take.
    exposure_left: Budget,
    /// Work of cutting lands by later negative features that is left.
    cuts_left: Budget,
    /// The user symbols read so far.
    user: HashSet<String>,
    /// The symbols that each symbol is a part of.
    parents: HashMap<String, BTreeSet<String>>,
    /// The rows of the matrix whose layers use each symbol themselves.
    rows: HashMap<String, BTreeSet<usize>>,
}

impl Symbols<'_, '_> {
    /// Records the symbols of the layer in row `row`.
    fn used_on(&mut self, row: usize, f: &Features) {
        let pads = f.items.iter().filter_map(|item| match &item.kind {
            Kind::Pad { symbol, .. } => Some(*symbol),
            _ => None,
        });
        let used: BTreeSet<usize> = pads.collect();
        for symbol in used.iter().filter_map(|i| f.symbols.get(i)) {
            self.rows
                .entry(symbol.name.clone())
                .or_default()
                .insert(row);
        }
    }

    /// The rows of the layers that use one of `names`, also inside another symbol.
    fn rows_of<'n>(&self, names: impl Iterator<Item = &'n str>) -> BTreeSet<usize> {
        let mut rows = BTreeSet::new();
        let mut left: Vec<&str> = names.collect();
        let mut seen = HashSet::new();
        while let Some(name) = left.pop() {
            if !seen.insert(name.to_owned()) {
                continue;
            }
            rows.extend(self.rows.get(name).into_iter().flatten());
            let parents = self.parents.get(name).into_iter().flatten();
            left.extend(parents.map(String::as_str));
        }
        rows
    }

    /// Takes the geometry of one placement of symbol `name` (`pieces`) from the board's
    /// budget when it is a user symbol; false, with one warning, once it is spent.
    fn charge(&mut self, name: &str, pieces: &[Exposed]) -> bool {
        if !self.user.contains(name) {
            return true;
        }
        self.charge_segments(pieces_cost(pieces))
    }

    /// Takes geometry that is copied to the board at every place it is used.
    fn charge_segments(&mut self, cost: usize) -> bool {
        if cost > self.placed_left {
            self.placed_left = 0;
            self.warnings.warn(
                "odb.symbols.too-large",
                format!(
                    "symbols and package outlines placed on the board add more than \
                     {MAX_PLACED_SEGMENTS} pieces and segments; the rest are not drawn"
                ),
            );
            return false;
        }
        self.placed_left -= cost;
        true
    }

    /// The geometry of a symbol around its origin (dark pieces), `None` when unknown.
    fn pieces(&mut self, name: &str, units: Units) -> Option<Rc<[Exposed]>> {
        let key = (name.to_owned(), units);
        if let Some(hit) = self.cache.get(&key) {
            return hit.clone();
        }
        let user = format!("symbols/{name}/features");
        let result: Option<Rc<[Exposed]>> = if self.job.has(&user) {
            if self.busy.len() >= MAX_SYMBOL_DEPTH || !self.busy.insert(name.to_owned()) {
                self.warnings
                    .warning(
                        "odb.symbols.recursive",
                        format!("symbol {name} contains itself or nests too deep"),
                    )
                    .about(name);
                None
            } else {
                self.user.insert(name.to_owned());
                let text = self.job.text(&user).unwrap_or_default();
                self.warnings.symbol = Some(name.to_owned());
                let f = parse::features(&text, self.units, &self.job.quota, &mut self.warnings);
                self.warnings.symbol = None;
                for part in f.symbols.values() {
                    let parents = self.parents.entry(part.name.clone()).or_default();
                    parents.insert(name.to_owned());
                }
                let mut out = Vec::new();
                let mut cost = 0usize;
                let mut too_large = false;
                for item in &f.items {
                    let more = self.feature_pieces(&f, item);
                    cost = cost.saturating_add(pieces_cost(&more));
                    if cost > MAX_SYMBOL_SEGMENTS {
                        too_large = true;
                        break;
                    }
                    out.extend(more);
                }
                self.busy.remove(name);
                if too_large {
                    self.warnings.warning(
                        "odb.symbols.too-large",
                        format!(
                            "symbol {name} expands to more than {MAX_SYMBOL_SEGMENTS} pieces and \
                             segments; it is not drawn"
                        ),
                    ).about(name);
                    None
                } else {
                    let resolved = crate::aperture::resolve_exposure(out, &mut self.exposure_left);
                    if resolved.is_none() {
                        self.warnings.warning(
                            "odb.symbols.too-large",
                            format!(
                                "the positive and negative features of the symbols take too much \
                                 work to combine; symbol {name} is not drawn"
                            ),
                        ).about(name);
                    }
                    resolved.map(Rc::from)
                }
            }
        } else if let Some(std) = Std::parse(name, units) {
            Some(std.pieces().into())
        } else {
            self.unknown.entry(name.to_owned()).or_default();
            None
        };
        self.cache.insert(key, result.clone());
        result
    }

    /// Counts a feature that is not drawn because its symbol is unknown.
    fn count_unknown(&mut self, name: &str) {
        if let Some(n) = self.unknown.get_mut(name) {
            *n += 1;
        }
    }

    /// The standard symbol a land with symbol `name` can be drawn as. A user symbol of the
    /// same name comes first, unless it has the same outline (jobs store the standard symbols
    /// they use that way), so that such a land keeps its simple shape.
    fn land_shape(&mut self, name: &str, units: Units) -> Option<Std> {
        let std = Std::parse(name, units)?;
        if !self.job.has(&format!("symbols/{name}/features")) {
            return Some(std);
        }
        let key = (name.to_owned(), units);
        let same = if let Some(&same) = self.same.get(&key) {
            same
        } else {
            let same = self
                .pieces(name, units)
                .is_some_and(|user| same_outline(&user, &std.pieces()));
            self.same.insert(key, same);
            same
        };
        same.then_some(std)
    }

    /// How far symbol `name` reaches from its origin.
    fn reach(&mut self, name: &str, units: Units) -> Option<Coord> {
        let key = (name.to_owned(), units);
        if let Some(&r) = self.reach.get(&key) {
            return r;
        }
        let r = self
            .pieces(name, units)
            .and_then(|p| p.iter().map(|(p, _)| piece_reach(p)).max());
        self.reach.insert(key, r);
        r
    }

    /// A box around what a feature draws; `None` when it draws nothing.
    fn feature_box(&mut self, f: &Features, item: &Feature) -> Option<BBox> {
        let mut b = BBox::EMPTY;
        match &item.kind {
            Kind::Pad { at, symbol, .. } => {
                let s = f.symbols.get(symbol)?;
                b.include_circle(*at, self.reach(&s.name, s.units)?);
            }
            Kind::Line { start, end, symbol } => {
                let (w, _) = Self::std(f, *symbol).and_then(Std::line_width)?;
                b.include_circle(*start, w);
                b.include_circle(*end, w);
            }
            Kind::Arc {
                start,
                end,
                center,
                symbol,
                cw,
            } => {
                let (w, _) = Self::std(f, *symbol).and_then(Std::line_width)?;
                let arc = arc_shape(*start, *end, *center, *cw).bbox();
                b.include_circle(arc.min, w);
                b.include_circle(arc.max, w);
            }
            Kind::Surface(polys) => {
                for p in polys {
                    b.union(&p.outline.bbox());
                }
            }
            Kind::Text { .. } | Kind::Barcode | Kind::Bad => {}
        }
        (!b.is_empty()).then_some(b)
    }

    /// Takes the negative features `cuts` (with their boxes), which the file draws after the
    /// positive feature `item`, away from its land.
    fn cut_land(
        &mut self,
        f: &Features,
        item: &Feature,
        land: Land,
        cuts: &[(usize, BBox)],
    ) -> CutLand {
        let Some(b) = self.feature_box(f, item) else {
            return CutLand::Whole(land);
        };
        if cuts.is_empty() {
            return CutLand::Whole(land);
        }
        if !self.job.quota.work(cuts.len()) {
            return CutLand::TooMuch(land);
        }
        let near: Vec<usize> = cuts
            .iter()
            .filter(|(_, c)| boxes_meet(&b, c))
            .map(|c| c.0)
            .collect();
        if near.is_empty() {
            return CutLand::Whole(land);
        }
        let own = self.feature_pieces(f, item);
        let mut pieces = own.clone();
        let mut cost = pieces_cost(&pieces);
        for i in near {
            let more = self.feature_pieces(f, &f.items[i]);
            let n = pieces_cost(&more);
            cost = cost.saturating_add(n);
            if cost > MAX_SYMBOL_SEGMENTS || !self.job.quota.work(n) {
                return CutLand::TooMuch(land);
            }
            pieces.extend(more);
        }
        let left = &mut self.cuts_left;
        let (Some(own), Some(rest)) = (
            crate::aperture::merge_pieces(own, left),
            crate::aperture::resolve_exposure(pieces, left),
        ) else {
            return CutLand::TooMuch(land);
        };
        let area = |p: &[Exposed]| p.iter().map(|(p, _)| piece_area(p)).sum::<f64>();
        let (before, after) = (area(&own), area(&rest));
        if before - after <= before * UNCUT {
            return CutLand::Whole(land);
        }
        if after <= before * UNCUT {
            return CutLand::Gone;
        }
        let frame = |p: Point| (p - land.at).rotated(Point::ZERO, -land.rotation);
        let polygons = rest
            .iter()
            .map(|(p, _)| {
                let mut p = piece_polygon(p);
                for c in std::iter::once(&mut p.outline).chain(&mut p.holes) {
                    *c = c.mapped(frame, false);
                }
                p
            })
            .collect();
        match custom_land(land.layer, land.at, land.rotation, polygons) {
            Some(cut) => CutLand::Cut { whole: land, cut },
            None => CutLand::Gone,
        }
    }

    fn std(f: &Features, symbol: usize) -> Option<Std> {
        let s = f.symbols.get(&symbol)?;
        Std::parse(&s.name, s.units)
    }

    /// A feature as filled pieces (clear when the feature is negative), for user symbols and
    /// pad shapes.
    fn feature_pieces(&mut self, f: &Features, item: &Feature) -> Vec<Exposed> {
        let dark = !item.negative;
        let mut out = Vec::new();
        match &item.kind {
            Kind::Pad {
                at, symbol, orient, ..
            } => {
                if let Some(s) = f.symbols.get(symbol) {
                    if let Some(p) = self.pieces(&s.name, s.units) {
                        out.extend(
                            p.iter()
                                .map(|(piece, d)| (place(piece, *at, *orient), *d == dark)),
                        );
                    } else {
                        self.count_unknown(&s.name);
                    }
                }
            }
            Kind::Line { start, end, symbol } => {
                if let Some((w, square)) = Self::std(f, *symbol).and_then(Std::line_width) {
                    out.push((stroke_outline(*start, *end, w, square), dark));
                }
            }
            Kind::Arc {
                start,
                end,
                center,
                symbol,
                cw,
            } => {
                if let Some((w, _)) = Self::std(f, *symbol).and_then(Std::line_width) {
                    out.extend(
                        arc_points(*start, *end, *center, *cw)
                            .windows(2)
                            .map(|p| (stroke_outline(p[0], p[1], w, false), dark)),
                    );
                }
            }
            Kind::Surface(polys) => {
                out.extend(polys.iter().map(|p| {
                    (
                        Piece::Outline {
                            outline: p.outline.clone(),
                            holes: p.holes.clone(),
                        },
                        dark,
                    )
                }));
            }
            Kind::Text { .. } | Kind::Barcode | Kind::Bad => {}
        }
        out
    }
}

/// Share of a land's area below which a cut, or what a cut leaves, is only rounding.
const UNCUT: f64 = 1e-6;

/// What the negative features after a land leave of it.
enum CutLand {
    /// They miss it.
    Whole(Land),
    /// They cut a part of it.
    Cut { whole: Land, cut: Land },
    /// They erase it.
    Gone,
    /// The work to tell is spent.
    TooMuch(Land),
}

fn boxes_meet(a: &BBox, b: &BBox) -> bool {
    a.min.x <= b.max.x && a.max.x >= b.min.x && a.min.y <= b.max.y && a.max.y >= b.min.y
}

fn piece_box(piece: &Piece) -> BBox {
    match piece {
        Piece::Circle { center, radius } => {
            let mut b = BBox::EMPTY;
            b.include_circle(*center, *radius);
            b
        }
        Piece::Outline { outline, .. } => outline.bbox(),
    }
}

/// How far a piece reaches from the origin, at most.
fn piece_reach(piece: &Piece) -> Coord {
    let b = piece_box(piece);
    let (x, y) = (
        b.min.x.abs().max(b.max.x.abs()),
        b.min.y.abs().max(b.max.y.abs()),
    );
    (x as f64).hypot(y as f64).ceil() as Coord
}

/// The area a piece covers, with arcs flattened as for combining pieces.
fn piece_area(piece: &Piece) -> f64 {
    let area = |c: &Contour| signed_area(&c.flatten(1_000.0)).abs();
    match piece {
        Piece::Circle { center, radius } => area(&Contour::circle(*center, *radius)),
        Piece::Outline { outline, holes } => area(outline) - holes.iter().map(area).sum::<f64>(),
    }
}

/// Whether two symbols cover the same: equal boxes (to 1 um) and areas (to 0.5 percent, as a
/// writer may give a circle as a polygon).
fn same_outline(a: &[Exposed], b: &[Exposed]) -> bool {
    let measure = |p: &[Exposed]| {
        let mut bbox = BBox::EMPTY;
        for (p, _) in p {
            bbox.union(&piece_box(p));
        }
        (bbox, p.iter().map(|(p, _)| piece_area(p)).sum::<f64>())
    };
    let ((ba, aa), (bb, ab)) = (measure(a), measure(b));
    if ba.is_empty() || bb.is_empty() {
        return ba.is_empty() == bb.is_empty();
    }
    let near = |a: Coord, b: Coord| (a - b).abs() <= 1_000;
    near(ba.min.x, bb.min.x)
        && near(ba.min.y, bb.min.y)
        && near(ba.max.x, bb.max.x)
        && near(ba.max.y, bb.max.y)
        && (aa - ab).abs() <= aa.max(ab) * 0.005
}

/// A piece of a symbol placed at `at` with `orient`.
fn place(piece: &Piece, at: Point, orient: Orient) -> Piece {
    match piece {
        Piece::Circle { center, radius } => Piece::Circle {
            center: orient.apply(at, *center),
            radius: *radius,
        },
        Piece::Outline { outline, holes } => Piece::Outline {
            outline: outline.mapped(|p| orient.apply(at, p), orient.mirror),
            holes: holes
                .iter()
                .map(|h| h.mapped(|p| orient.apply(at, p), orient.mirror))
                .collect(),
        },
    }
}

/// The area a line of width `w` covers: a stadium, or with square ends the hull of the two
/// squares.
fn stroke_outline(a: Point, b: Point, w: Coord, square: bool) -> Piece {
    let r = w / 2;
    if square {
        let mut pts = Vec::with_capacity(8);
        for c in [a, b] {
            for (dx, dy) in [(-r, -r), (r, -r), (r, r), (-r, r)] {
                pts.push(Point::new(c.x + dx, c.y + dy));
            }
        }
        return Piece::Outline {
            outline: Contour::from_points(&convex_hull(pts)),
            holes: Vec::new(),
        };
    }
    stadium(a, b, w)
}

/// An arc as an [`ecad_model`] shape.
fn arc_shape(start: Point, end: Point, center: Point, cw: bool) -> Shape {
    let radius = start.distance(center).round() as Coord;
    Shape::Arc {
        center,
        radius,
        start_angle: start.angle_from(center),
        sweep: parse::sweep(start, end, center, cw),
    }
}

/// Points along an arc, about 1 um from the true curve.
fn arc_points(start: Point, end: Point, center: Point, cw: bool) -> Vec<Point> {
    let Shape::Arc {
        center,
        radius,
        start_angle,
        sweep,
    } = arc_shape(start, end, center, cw)
    else {
        return vec![start, end];
    };
    ecad_model::outline::arc_points(center, radius, start_angle, sweep, 1_000.0)
}

/// What `eda/data` says a copper or drill feature is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Role {
    /// A pin of a component: (component id, pin index).
    Pin(usize, usize),
    /// Part of via `n` (a subnet number).
    Via(usize),
    Trace,
    Plane,
    Other,
}

#[derive(Debug, Clone, Copy)]
struct Tag {
    net: Option<NetId>,
    role: Role,
}

/// Copper of one pin or via on one layer.
struct Land {
    layer: Layer,
    at: Point,
    shape: PadShape,
    size: Size,
    rotation: f64,
    /// The `ID` of its feature.
    id: Option<String>,
    function: Option<LandFunction>,
}

/// A drilled feature.
#[derive(Clone)]
struct Drilled {
    at: Point,
    end: Point,
    diameter: Coord,
    plated: bool,
    span: Option<LayerSpan>,
    /// The `ID` of its feature.
    id: Option<String>,
    facts: DrillFacts,
}

impl Drilled {
    /// Whether the job says that it is plated.
    fn is_known_plated(&self) -> bool {
        self.plated && self.facts.plating != Evidence::Unknown
    }
}

/// What the job says of a drilled feature beside its geometry.
#[derive(Clone, Copy)]
struct DrillFacts {
    function: Option<HoleFunction>,
    plating: Evidence,
    span: Evidence,
    basis: Basis,
    /// The number of its layer among the drill layers.
    source: usize,
}

impl DrillFacts {
    fn record(self, owner: Owner, function: Option<HoleFunction>) -> HoleRecord {
        HoleRecord {
            function,
            plating: self.plating,
            span: self.span,
            basis: self.basis.0,
            finished: self.basis.1,
            source: Some(self.source),
            ..HoleRecord::new(owner)
        }
    }
}

impl Drilled {
    /// Whether it is at the place of another one, whatever their diameters.
    fn is_at(&self, other: &Self) -> bool {
        let near = |a: Point, b: Point| {
            (a.x - b.x).abs().max((a.y - b.y).abs()) <= crate::statistics::holes::SAME_PLACE
        };
        (near(self.at, other.at) && near(self.end, other.end))
            || (near(self.at, other.end) && near(self.end, other.at))
    }

    fn center(&self) -> Point {
        Point::new(
            i64::midpoint(self.at.x, self.end.x),
            i64::midpoint(self.at.y, self.end.y),
        )
    }
}

fn diag(design: &mut Design, code: &str, message: String) {
    design.diagnostics.push(Diagnostic::warning(code, message));
}

/// Adds the names of what a note is about.
fn naming<'n>(note: Diagnostic, names: impl IntoIterator<Item = &'n str>) -> Diagnostic {
    names.into_iter().fold(note, Diagnostic::about)
}

/// Names the layers that a note is about: the first as its layer, and the others as items.
fn on_layers<'n>(note: Diagnostic, mut names: impl Iterator<Item = &'n str>) -> Diagnostic {
    match names.next() {
        Some(first) => naming(note.on_layer(first), names),
        None => note,
    }
}

/// The copper layers a drill layer runs between, `None` for a through drill, and whether the job states them. An end that is no
/// copper row (a dielectric, a mask) stands for the nearest copper towards the other end. A
/// span that cannot be understood is reported and reads as through.
fn span_of(
    l: &MLayer,
    layers: &[MLayer],
    rows: &HashMap<&str, usize>,
    warnings: &mut Warnings,
) -> (Option<LayerSpan>, Evidence) {
    if l.start.is_none() && l.end.is_none() {
        return (None, Evidence::Unknown);
    }
    let copper = |i: usize| layers[i].layer.filter(|_| layers[i].class == Class::Copper);
    let ends = || {
        let a = *rows.get(l.start.as_deref()?)?;
        let b = *rows.get(l.end.as_deref()?)?;
        // A drill starting on the bottom face names its lower layer first.
        let (a, b) = (a.min(b), a.max(b));
        let from = (a..=b).find_map(copper)?;
        let to = (a..=b).rev().find_map(copper)?;
        Some(LayerSpan { from, to })
    };
    let Some(span) = ends() else {
        let name = |n: &Option<String>| n.clone().unwrap_or_default();
        warnings
            .warning(
                "odb.drill.span",
                format!(
                    "drill layer {} runs from `{}` to `{}`, which names no copper; it is read as \
                 drilled through",
                    l.name,
                    name(&l.start),
                    name(&l.end)
                ),
            )
            .on_layer(&l.name);
        return (None, Evidence::Unknown);
    };
    (
        (span != LayerSpan::THROUGH).then_some(span),
        Evidence::Stated,
    )
}

/// Up to [`MAX_NAMES`] names, and how many more there are.
pub(super) fn name_list(names: &[&str]) -> String {
    let more = names.len().saturating_sub(MAX_NAMES);
    let list = names[..names.len() - more].join(", ");
    if more > 0 {
        format!("{list} and {more} more")
    } else {
        list
    }
}

/// Reports the board layers without a features file: they come out empty.
fn report_missing_layers(job: &Job<'_>, sdir: &str, layers: &[MLayer], design: &mut Design) {
    let missing = |copper: bool| -> Vec<&str> {
        layers
            .iter()
            .filter(|l| l.board && (l.class == Class::Copper) == copper)
            .filter(|l| matches!(l.class, Class::Copper | Class::Mask | Class::Drill))
            .filter(|l| !job.has(&format!("{sdir}/layers/{}/features", l.key)))
            .map(|l| l.name.as_str())
            .collect()
    };
    let copper = missing(true);
    if !copper.is_empty() {
        let note = Diagnostic::warning(
            "odb.layers.missing",
            format!(
                "copper layers of the matrix have no features file and are empty: {}",
                name_list(&copper)
            ),
        );
        design.diagnostics.push(naming(note, copper));
    }
    let other = missing(false);
    if !other.is_empty() {
        let note = Diagnostic::info(
            "odb.layers.missing",
            format!(
                "mask and drill layers of the matrix have no features file and are empty: {}",
                name_list(&other)
            ),
        );
        design.diagnostics.push(naming(note, other));
    }
}

/// Work units (see [`Quota::work`]) of each point a [`Grid`] gives: it is copied, sorted and
/// measured.
const NEAR_WORK: usize = 4;

/// Points by place, to find those near another point without looking at all of them.
struct Grid {
    min: Point,
    cell: Coord,
    columns: Coord,
    rows: Coord,
    cells: Vec<Vec<u32>>,
}

impl Grid {
    /// About as many cells as points.
    fn new(points: impl ExactSizeIterator<Item = Point> + Clone) -> Self {
        let mut b = BBox::EMPTY;
        for p in points.clone() {
            b.include(p);
        }
        let side = (points.len() as f64).sqrt().ceil().max(1.0) as Coord;
        let cell = b.width().max(b.height()) / side + 1;
        let (columns, rows) = (b.width() / cell + 1, b.height() / cell + 1);
        let mut grid = Self {
            min: if b.is_empty() { Point::ZERO } else { b.min },
            cell,
            columns,
            rows,
            cells: vec![Vec::new(); usize::try_from(columns * rows).unwrap_or(1)],
        };
        for (i, p) in points.enumerate() {
            let k = grid.index(grid.column(p.x), grid.row(p.y));
            if let (Some(c), Ok(i)) = (grid.cells.get_mut(k), u32::try_from(i)) {
                c.push(i);
            }
        }
        grid
    }

    fn column(&self, x: Coord) -> Coord {
        ((x - self.min.x) / self.cell).clamp(0, self.columns - 1)
    }

    fn row(&self, y: Coord) -> Coord {
        ((y - self.min.y) / self.cell).clamp(0, self.rows - 1)
    }

    fn index(&self, column: Coord, row: Coord) -> usize {
        usize::try_from(row * self.columns + column).unwrap_or(usize::MAX)
    }

    /// The points that may lie within `reach` of `at`, in their own order; none once the work
    /// is spent.
    fn near(&self, at: Point, reach: Coord, quota: &Quota) -> Vec<usize> {
        let mut out = Vec::new();
        for row in self.row(at.y - reach)..=self.row(at.y + reach) {
            for column in self.column(at.x - reach)..=self.column(at.x + reach) {
                let Some(cell) = self.cells.get(self.index(column, row)) else {
                    continue;
                };
                if quota.tired() || !quota.work(cell.len().saturating_mul(NEAR_WORK) + 1) {
                    return Vec::new();
                }
                out.extend(cell.iter().map(|&i| i as usize));
            }
        }
        out.sort_unstable();
        out
    }
}

/// What the reader learned beside the board.
#[derive(Default)]
pub(crate) struct Facts {
    pub step: String,
    pub layers: Vec<MatrixLayer>,
    pub profile: ProfileReport,
    pub netlist: Option<NetlistReport>,
    /// The thickness in a tool table.
    pub thickness: Option<Coord>,
}

/// The layers of the matrix for the caller. `drawn` has the number of objects of each.
fn listed(
    job: &Job<'_>,
    sdir: &str,
    layers: &[MLayer],
    drawn: &HashMap<&str, usize>,
) -> Vec<MatrixLayer> {
    let mut coppers = 0;
    let mut row = |l: &MLayer| {
        let is_copper = l.board && l.class == Class::Copper;
        coppers += usize::from(is_copper);
        MatrixLayer {
            name: l.name.clone(),
            function: l.function.clone(),
            board: l.board,
            layer: l.layer,
            position: is_copper.then_some(coppers),
            negative: l.negative,
            supplied: ["features", "components"]
                .iter()
                .any(|file| job.has(&format!("{sdir}/layers/{}/{file}", l.key))),
            objects: drawn.get(l.key.as_str()).copied().unwrap_or(0),
        }
    };
    layers.iter().map(&mut row).collect()
}

/// Reads the job into `design`.
pub(crate) fn read(
    job: &Job<'_>,
    options: &super::Options,
    design: &mut Design,
) -> Result<Facts, Error> {
    let info = job.text("misc/info").unwrap_or_default();
    let (info_fields, _) = parse::structured(&info, &job.quota);
    let job_units = parse::get(&info_fields, "UNITS")
        .and_then(Units::parse)
        .unwrap_or_default();
    let major = parse::get(&info_fields, "ODB_VERSION_MAJOR");
    let minor = parse::get(&info_fields, "ODB_VERSION_MINOR");
    design.source.version = major.map(|m| match minor {
        Some(n) => format!("{m}.{n}"),
        None => m.to_owned(),
    });
    design.source.generator = parse::get(&info_fields, "SAVE_APP")
        .or_else(|| parse::get(&info_fields, "ODB_SOURCE"))
        .filter(|s| !s.is_empty())
        .map(str::to_owned);

    let blocks = matrix(job)?;
    let steps = block_steps(&blocks);
    let step = choose_step(job, &steps, options)?;
    if steps.len() > 1 && options.step.is_none() {
        let note = Diagnostic::info(
            "odb.job.step",
            format!("the job has steps {}; read `{step}`", steps.join(", ")),
        );
        let others = steps.iter().map(|s| &**s).filter(|s| *s != step);
        let names = std::iter::once(step.as_str()).chain(others);
        design.diagnostics.push(naming(note, names));
    }
    let sdir = format!("steps/{}", step.to_ascii_lowercase());
    if is_panel(job, &step) {
        design.diagnostics.push(Diagnostic::info(
            "odb.job.panel",
            format!("step `{step}` repeats other steps (a panel); only its own features are read"),
        ));
    }

    let mut board = Board::default();
    let mlayers = matrix_layers(&blocks, &mut board);
    let mut warnings = Warnings::default();
    let mut symbols = Symbols {
        job,
        units: job_units,
        cache: HashMap::new(),
        busy: HashSet::new(),
        unknown: BTreeMap::new(),
        reach: HashMap::new(),
        same: HashMap::new(),
        warnings: Warnings::default(),
        placed_left: MAX_PLACED_SEGMENTS,
        exposure_left: Budget::new(job.costs.exposure_vertices),
        cuts_left: Budget::new(job.costs.exposure_vertices),
        user: HashSet::new(),
        parents: HashMap::new(),
        rows: HashMap::new(),
    };

    // One layer's features at a time: they take far more memory than the file.
    let read_layer = |l: &MLayer, design: &mut Design| -> Option<Features> {
        let text = job.text(&format!("{sdir}/layers/{}/features", l.key))?;
        let mut w = Warnings::default();
        let f = parse::features(&text, job_units, &job.quota, &mut w);
        let warnings = w.into_vec();
        let first = design.diagnostics.len();
        crate::report(design, &l.name, &warnings);
        for note in &mut design.diagnostics[first..] {
            note.layer = Some(l.name.clone());
        }
        Some(f)
    };
    // How many features each layer has, for the references of `eda/data`.
    let mut feature_counts: HashMap<&str, usize> = HashMap::new();
    let misc: Vec<&str> = mlayers
        .iter()
        .filter(|l| !l.board)
        .map(|l| l.name.as_str())
        .collect();
    if !misc.is_empty() {
        let note = Diagnostic::info(
            "odb.layers.misc",
            format!(
                "documentation (misc) layers are not read: {}",
                misc.join(", ")
            ),
        );
        design.diagnostics.push(naming(note, misc));
    }
    report_missing_layers(job, &sdir, &mlayers, design);

    // Components.
    let mut eda_warnings = Warnings::default();
    let eda = job
        .text(&format!("{sdir}/eda/data"))
        .map(|t| parse::eda(&t, job_units, &job.quota, &mut eda_warnings));
    crate::report(design, "eda/data", &eda_warnings.into_vec());
    if eda.is_none() {
        diag(
            design,
            "odb.eda.missing",
            "no eda/data in the step: copper has no nets and pins are not pads".to_owned(),
        );
    }
    let has_eda = eda.is_some();
    let eda = eda.unwrap_or_default();
    let mut interner = NetInterner::new(&board);
    let net_ids: Vec<Option<NetId>> = eda
        .nets
        .iter()
        .map(|n| {
            if n.name.eq_ignore_ascii_case("$NONE$") {
                None
            } else {
                interner.intern(&mut board, &n.name)
            }
        })
        .collect();
    // (bottom, index in its file) -> component id.
    // `None` for a component that was left out, which is reported already.
    let mut comp_ids: HashMap<(bool, usize), Option<usize>> = HashMap::new();
    // The package and `TOP` records of each component, by component id.
    let mut comp_pins: Vec<ComponentPins> = Vec::new();
    board.fabrication.unstated = vec![
        LandFunction::Bga,
        LandFunction::Connector,
        LandFunction::Thermal,
        LandFunction::Castellated,
    ];
    for l in mlayers
        .iter()
        .filter(|l| l.board && l.class == Class::Component)
    {
        // The names of the two component layers are reserved; the row decides for others.
        let bottom = match l.key.as_str() {
            "comp_+_top" => false,
            "comp_+_bot" => true,
            other => l.side == Some(Side::Bottom) || other.contains("bot"),
        };
        let Some(text) = job.text(&format!("{sdir}/layers/{}/components", l.key)) else {
            continue;
        };
        let (comps, units) = parse::components(&text, job_units, &job.quota);
        for (i, c) in comps.into_iter().enumerate() {
            if c.unreadable {
                // It keeps its number, so later components keep theirs; its pins have no part.
                warnings
                    .warning(
                        "odb.components.record",
                        format!(
                            "component record {i} on {} has no readable position and is left out",
                            l.name
                        ),
                    )
                    .on_layer(&l.name);
                comp_ids.insert((bottom, i), None);
                continue;
            }
            let id = board.components.len();
            comp_ids.insert((bottom, i), Some(id));
            if c.mirror && !bottom {
                warnings
                    .warning(
                        "odb.components.mirror",
                        "mirrored component on the top component layer is placed unmirrored",
                    )
                    .about(&c.name);
            }
            comp_pins.push(ComponentPins {
                package: c.package,
                toeprints: c.pins.clone(),
            });
            add_component(
                &mut board,
                &eda,
                c,
                bottom,
                units,
                &mut symbols,
                &mut warnings,
            );
        }
    }

    // What each copper or drill feature is, by (layer key, feature index).
    let mut tags: HashMap<&str, HashMap<usize, Tag>> = HashMap::new();
    let mut via_count = 0usize;
    // References to components, layers or features that do not exist, and features that two
    // nets claim (the later one gets them).
    let mut dangling = 0usize;
    for (n, net) in eda.nets.iter().enumerate() {
        for s in &net.subnets {
            let role = match s.kind {
                SubnetKind::Toeprint {
                    bottom,
                    component,
                    pin,
                } => match comp_ids.get(&(bottom, component)) {
                    Some(&Some(id)) => Role::Pin(id, pin),
                    Some(None) => Role::Other,
                    None => {
                        dangling += 1;
                        Role::Other
                    }
                },
                SubnetKind::Via => {
                    via_count += 1;
                    Role::Via(via_count)
                }
                SubnetKind::Trace => Role::Trace,
                SubnetKind::Plane => Role::Plane,
                SubnetKind::Other => Role::Other,
            };
            for fid in &s.fids {
                if let Some(layer) = eda.layers.get(fid.layer) {
                    let net = net_ids.get(n).copied().flatten();
                    let before = tags
                        .entry(layer)
                        .or_default()
                        .insert(fid.feature, Tag { net, role });
                    if let Some(Tag { net: Some(old), .. }) = before
                        && net.is_some_and(|n| n != old)
                    {
                        dangling += 1;
                    }
                } else {
                    dangling += 1;
                }
            }
        }
    }

    // Drill layers first: holes by role.
    let mut pin_holes: HashMap<(usize, usize), Vec<Drilled>> = HashMap::new();
    let mut via_holes: HashMap<usize, (Option<NetId>, Vec<Drilled>)> = HashMap::new();
    let mut free_holes: Vec<Drilled> = Vec::new();
    let mut via_slots = 0usize;
    let mut rows: HashMap<&str, usize> = HashMap::new();
    for (i, l) in mlayers.iter().enumerate().filter(|(_, l)| l.board) {
        rows.entry(l.key.as_str()).or_insert(i);
    }
    for l in mlayers
        .iter()
        .filter(|l| l.board && l.class == Class::Drill)
    {
        let Some(f) = read_layer(l, design) else {
            continue;
        };
        let f = &f;
        warnings.layer = Some(l.name.clone());
        feature_counts.insert(&l.key, f.items.len());
        // A backdrill (KiCad 11 writes one drill layer per span) removes the plating of a via
        // part way down; its holes are tagged to the via but are not vias or board holes.
        if l.add_type == "BACKDRILL" {
            if !f.items.is_empty() {
                warnings.info(
                    "odb.drill.backdrill",
                    format!(
                        "backdrill layer {} is not represented: its operations are left out",
                        l.name
                    ),
                );
            }
            continue;
        }
        let mut tools = Tools::read(job, &format!("{sdir}/layers/{}/tools", l.key), job_units);
        let (span, span_known) = span_of(l, &mlayers, &rows, &mut warnings);
        let uses = Uses::of(f);
        let source = board.fabrication.hole_sources.len();
        board.fabrication.hole_sources.push(l.name.clone());
        let drill_attribute = f.attr_index(".drill");
        let layer_tags = tags.get(l.key.as_str());
        for (i, item) in f.items.iter().enumerate() {
            let symbol_plating = match &item.kind {
                Kind::Pad { symbol, .. } | Kind::Line { symbol, .. } => f
                    .symbols
                    .get(symbol)
                    .and_then(|s| Std::parse(&s.name, s.units))
                    .and_then(|s| match s {
                        Std::Hole(_, plated) => plated,
                        _ => None,
                    }),
                _ => None,
            };
            let stated = tools
                .get(item)
                .and_then(|t| t.plated)
                .or(symbol_plating)
                .or_else(|| {
                    let option: usize = item.attrs.value(drill_attribute?)?.parse().ok()?;
                    Some(option != 1)
                });
            let plated = stated.unwrap_or(true);
            let width = |symbol: usize| {
                f.symbols
                    .get(&symbol)
                    .and_then(|s| Std::parse(&s.name, s.units))
                    .and_then(Std::line_width)
                    .map(|(w, _)| w)
            };
            // An oval is a slot: its width, and the way from its middle to one end of its middle line.
            let slot = |symbol: usize, orient: Orient| {
                let oval = f.symbols.get(&symbol);
                match oval.and_then(|s| Std::parse(&s.name, s.units)) {
                    Some(Std::Oval(w, h)) if w > 0 && h > 0 => {
                        let half = Point::new((w - h).max(0) / 2, (h - w).max(0) / 2);
                        Some((w.min(h), orient.apply(Point::new(0, 0), half)))
                    }
                    _ => width(symbol).map(|d| (d, Point::new(0, 0))),
                }
            };
            let mut facts = |width: Coord| DrillFacts {
                function: uses.hole(item, tools.get(item)),
                plating: match stated {
                    Some(_) => Evidence::Stated,
                    None => Evidence::Unknown,
                },
                span: span_known,
                basis: tools.basis(item, width, plated, &job.quota),
                source,
            };
            let drilled = match &item.kind {
                Kind::Pad {
                    at,
                    symbol,
                    resize,
                    orient,
                } => slot(*symbol, *orient).map(|(d, half)| {
                    if resize.is_some() {
                        warnings.warn(RESIZED.0, RESIZED.1);
                    }
                    Drilled {
                        at: *at - half,
                        end: *at + half,
                        diameter: d,
                        plated,
                        span,
                        id: feature_id(item, &job.quota),
                        facts: facts(d),
                    }
                }),
                Kind::Line { start, end, symbol } => width(*symbol).map(|d| Drilled {
                    at: *start,
                    end: *end,
                    diameter: d,
                    plated,
                    span,
                    id: feature_id(item, &job.quota),
                    facts: facts(d),
                }),
                _ => {
                    warnings.warn(
                        "odb.drill.unsupported",
                        "drill arcs, surfaces and text are not read as holes",
                    );
                    None
                }
            };
            let Some(d) = drilled else {
                if matches!(item.kind, Kind::Pad { .. } | Kind::Line { .. }) {
                    warnings.warn(
                        "odb.drill.symbol",
                        "drill feature with a symbol that is not round",
                    );
                }
                continue;
            };
            match layer_tags.and_then(|t| t.get(&i)) {
                Some(Tag {
                    role: Role::Pin(c, p),
                    ..
                }) => pin_holes.entry((*c, *p)).or_default().push(d),
                // A non-plated hole is never a via, even when tagged to one.
                Some(Tag {
                    role: Role::Via(v),
                    net,
                }) if d.plated && d.at == d.end => {
                    via_holes.entry(*v).or_insert((*net, Vec::new())).1.push(d);
                }
                tag => {
                    // A via is round, so a slot of a via subnet stays a slot.
                    if d.plated
                        && matches!(
                            tag,
                            Some(Tag {
                                role: Role::Via(_),
                                ..
                            })
                        )
                    {
                        via_slots += 1;
                    }
                    free_holes.push(d);
                }
            }
        }
    }

    // Every drawing layer.
    let mut pin_lands: HashMap<(usize, usize), (Option<NetId>, Vec<Land>)> = HashMap::new();
    let mut via_lands: HashMap<usize, (Option<NetId>, Vec<Land>)> = HashMap::new();
    let mut drawn: HashMap<&str, usize> = HashMap::new();
    let mut late_copper: Vec<(&str, usize)> = Vec::new();
    let mut uncut: Vec<(&str, usize)> = Vec::new();
    let mut marks: Vec<(&str, Marks)> = Vec::new();
    for (row, l) in mlayers.iter().enumerate() {
        let Some(layer) = l.layer else {
            continue;
        };
        if l.class == Class::Drill {
            continue;
        }
        let Some(f) = read_layer(l, design) else {
            continue;
        };
        let f = &f;
        warnings.layer = Some(l.name.clone());
        symbols.warnings.layer = Some(l.name.clone());
        symbols.used_on(row, f);
        feature_counts.insert(&l.key, f.items.len());
        let mut draws = |item: &Feature| match &item.kind {
            Kind::Text { text, .. } => !text.trim().is_empty(),
            _ => symbols
                .feature_box(f, item)
                .is_some_and(|b| b.width() > 0 && b.height() > 0),
        };
        let positive = f.items.iter().filter(|it| !it.negative);
        drawn.insert(&l.key, positive.filter(|it| draws(it)).count());
        if l.class == Class::Other
            && let Some(mark) = Mark::from_layer_name(&l.key)
        {
            let place = |item: &Feature| match &item.kind {
                Kind::Pad { at, .. } if !item.negative => Some(*at),
                _ => None,
            };
            let named = mark.is_through() && l.start.is_some();
            marks.push((
                l.name.as_str(),
                Marks {
                    mark,
                    span: named.then(|| {
                        span_of(l, &mlayers, &rows, &mut warnings)
                            .0
                            .unwrap_or_default()
                    }),
                    places: f.items.iter().filter_map(place).collect(),
                },
            ));
        }
        let copper = l.class == Class::Copper && !l.negative;
        let layer_tags = tags.get(l.key.as_str());
        // A negative feature erases only what comes before it in the file. Tracks and zones
        // are drawn before every graphic, so copper after the first negative feature stays an
        // ordered graphic (with its net) to be drawn after the clearance.
        let first_negative = if copper {
            f.items.iter().position(|it| it.negative)
        } else {
            None
        };
        // The negative features with their boxes: pads and vias are drawn after every graphic,
        // so a later negative feature has to be cut out of their lands.
        let negatives: Vec<(usize, BBox)> = f
            .items
            .iter()
            .enumerate()
            .filter(|(_, it)| copper && it.negative)
            .filter_map(|(i, it)| Some((i, symbols.feature_box(f, it)?)))
            .collect();
        let has_nets = !board.nets.is_empty();
        let uses = Uses::of(f);
        let mut late_on_layer = 0usize;
        let mut uncut_lands = 0usize;
        for (i, item) in f.items.iter().enumerate() {
            if let Kind::Pad {
                resize: Some(_), ..
            } = &item.kind
            {
                warnings.warn(RESIZED.0, RESIZED.1);
            }
            let tag = if copper {
                layer_tags.and_then(|t| t.get(&i)).copied()
            } else {
                None
            };
            let net = tag.and_then(|t| t.net);
            let late = first_negative.is_some_and(|k| i > k);
            // In a job with nets, a line that is in no net and no trace is text or a drawing in copper.
            let is_trace = tag.is_some_and(|t| t.role == Role::Trace);
            let is_track = net.is_some() || is_trace || !has_nets;
            if late && !item.negative {
                // What would have been a track or a zone.
                let round = |symbol: usize| {
                    matches!(
                        Symbols::std(f, symbol).and_then(Std::line_width),
                        Some((_, false))
                    )
                };
                let pin = matches!(tag.map(|t| t.role), Some(Role::Pin(..)));
                late_on_layer += usize::from(match &item.kind {
                    Kind::Line { symbol, .. } | Kind::Arc { symbol, .. } => round(*symbol),
                    Kind::Surface(_) => net.is_some() && !pin,
                    _ => false,
                });
            }
            if copper && !item.negative {
                match (tag.map(|t| t.role), &item.kind) {
                    (Some(Role::Pin(c, p)), Kind::Pad { .. } | Kind::Surface(_)) => {
                        let cuts = &negatives[negatives.partition_point(|n| n.0 < i)..];
                        let land = land_of(&mut symbols, f, item, layer)
                            .map(|land| symbols.cut_land(f, item, land, cuts));
                        let land = match land {
                            Some(CutLand::Whole(land) | CutLand::Cut { cut: land, .. }) => {
                                Some(land)
                            }
                            Some(CutLand::TooMuch(land)) => {
                                uncut_lands += 1;
                                Some(land)
                            }
                            // Drawn in file order, where the negative features erase it.
                            Some(CutLand::Gone) | None => None,
                        };
                        if let Some(mut land) = land {
                            land.id = feature_id(item, &job.quota);
                            land.function = uses.land(item);
                            let e = pin_lands.entry((c, p)).or_insert((net, Vec::new()));
                            e.1.push(land);
                            continue;
                        }
                    }
                    (Some(Role::Via(v)), Kind::Pad { .. }) => {
                        let cuts = &negatives[negatives.partition_point(|n| n.0 < i)..];
                        let land = land_of(&mut symbols, f, item, layer)
                            .map(|land| symbols.cut_land(f, item, land, cuts));
                        let land = match land {
                            Some(CutLand::Whole(land)) => Some(land),
                            // A via has round lands only.
                            Some(CutLand::Cut { whole: land, .. } | CutLand::TooMuch(land)) => {
                                uncut_lands += 1;
                                Some(land)
                            }
                            Some(CutLand::Gone) | None => None,
                        };
                        if let Some(mut land) = land {
                            land.id = feature_id(item, &job.quota);
                            land.function = uses.land(item);
                            via_lands
                                .entry(v)
                                .or_insert_with(|| (net, Vec::new()))
                                .1
                                .push(land);
                            continue;
                        }
                    }
                    (_, Kind::Line { start, end, symbol }) if !late && is_track => {
                        if let Some((w, false)) = Symbols::std(f, *symbol).and_then(Std::line_width)
                        {
                            board.tracks.push(Track {
                                layer,
                                width: w,
                                shape: Shape::Line {
                                    start: *start,
                                    end: *end,
                                },
                                net,
                                component: pin_component(tag),
                                id: feature_id(item, &job.quota),
                            });
                            continue;
                        }
                    }
                    (
                        _,
                        Kind::Arc {
                            start,
                            end,
                            center,
                            symbol,
                            cw,
                        },
                    ) if !late && is_track => {
                        if let Some((w, false)) = Symbols::std(f, *symbol).and_then(Std::line_width)
                        {
                            board.tracks.push(Track {
                                layer,
                                width: w,
                                shape: arc_shape(*start, *end, *center, *cw),
                                net,
                                component: pin_component(tag),
                                id: feature_id(item, &job.quota),
                            });
                            continue;
                        }
                    }
                    (_, Kind::Surface(polys)) if net.is_some() && !late => {
                        for p in polys {
                            board.zones.push(Zone {
                                settings: None,
                                layer,
                                net,
                                outline: p.outline.clone(),
                                holes: p.holes.clone(),
                                fill: vec![p.clone()],
                                priority: 0,
                                keepout: None,
                                component: None,
                                name: None,
                                id: feature_id(item, &job.quota),
                            });
                        }
                        continue;
                    }
                    _ => {}
                }
            }
            let first = board.graphics.len();
            emit(&mut board, &mut symbols, &mut warnings, f, item, layer, net);
            // What is left of the land of a pin here was erased by a later feature.
            let is_erased = matches!(tag.map(|t| t.role), Some(Role::Pin(..)));
            if copper && !item.negative && !is_erased {
                let function = uses
                    .land(item)
                    .or_else(|| matches!(tag?.role, Role::Via(_)).then_some(LandFunction::Via));
                record_flash(&mut board, &mut symbols, f, item, function, first);
            }
        }
        if late_on_layer > 0 {
            late_copper.push((l.name.as_str(), late_on_layer));
        }
        if uncut_lands > 0 {
            uncut.push((l.name.as_str(), uncut_lands));
        }
    }
    warnings.layer = None;
    symbols.warnings.layer = None;
    if !late_copper.is_empty() {
        let list = |&(name, n): &(&str, usize)| format!("{name} ({n})");
        let note = Diagnostic::info(
            "odb.layers.negative-order",
            format!(
                "copper drawn after a negative feature stays in file order as graphics, not \
                 tracks or zones, so the clearance does not erase it: {}",
                late_copper.iter().map(list).collect::<Vec<_>>().join(", ")
            ),
        );
        let names = late_copper.iter().map(|(name, _)| *name);
        design.diagnostics.push(naming(note, names));
    }

    let uncut_lands: usize = uncut.iter().map(|(_, n)| n).sum();
    if uncut_lands > 0 {
        let note = Diagnostic::warning(
            "odb.layers.negative-land",
            format!(
                "{uncut_lands} lands of vias or pins are cut by a later negative feature but \
                 are drawn whole"
            ),
        );
        let note = on_layers(note, uncut.iter().map(|(name, _)| *name));
        design
            .diagnostics
            .push(note.times(crate::counted(uncut_lands)));
    }
    if via_slots > 0 {
        let note = Diagnostic::info(
            "odb.vias.slot",
            format!("{via_slots} slots belong to vias; they are read as slots without a net"),
        );
        design
            .diagnostics
            .push(note.times(crate::counted(via_slots)));
    }
    for (layer, tagged) in &tags {
        if let Some(&n) = feature_counts.get(layer) {
            dangling += tagged.keys().filter(|&&i| i >= n).count();
        }
    }
    if dangling > 0 {
        let note = Diagnostic::warning(
            "odb.eda.reference",
            format!(
                "{dangling} references of eda/data name a component, layer or feature that does \
                 not exist, or a feature of another net"
            ),
        );
        design
            .diagnostics
            .push(note.times(crate::counted(dangling)));
    }

    // Pins become pads.
    let mut pins: Vec<_> = pin_lands.into_iter().collect();
    pins.sort_by_key(|(k, _)| *k);
    for ((c, p), (net, lands)) in pins {
        let holes = pin_holes.remove(&(c, p)).unwrap_or_default();
        let pin = PinOf::find(c, p, &eda, &comp_pins);
        add_pads(&mut board, &pin, net, lands, &holes, &job.quota);
    }
    // A pin whose drill has no copper (an unplated mounting hole).
    let mut rest: Vec<_> = pin_holes.into_iter().collect();
    rest.sort_by_key(|(k, _)| *k);
    for ((c, p), holes) in rest {
        let pin = PinOf::find(c, p, &eda, &comp_pins);
        add_pads(&mut board, &pin, None, Vec::new(), &holes, &job.quota);
    }
    // Vias.
    let mut vias: Vec<_> = via_holes.into_iter().collect();
    vias.sort_by_key(|(k, _)| *k);
    let mut odd_vias = 0usize;
    for (v, (net, holes)) in vias {
        let (_, lands) = via_lands.remove(&v).unwrap_or_default();
        odd_vias += add_vias(&mut board, net, &holes, &lands, &job.quota);
    }
    let mut leftover: Vec<_> = via_lands.into_iter().collect();
    leftover.sort_by_key(|(k, _)| *k);
    for (_, (net, lands)) in leftover {
        for land in lands {
            land_graphic(&mut board, &land, net);
        }
    }
    if odd_vias > 0 {
        let note = Diagnostic::warning(
            "odb.vias.shape",
            format!("{odd_vias} via lands are not round; drawn as circles of their larger side"),
        );
        design
            .diagnostics
            .push(note.times(crate::counted(odd_vias)));
    }
    for h in free_holes {
        push_hole(&mut board, &h, h.facts.function);
    }
    open_vias(&mut board, &job.quota);
    for (name, layer) in &marks {
        let missed = protection::apply(layer, &mut board);
        if missed > 0 {
            let note = Diagnostic::warning(
                "odb.vias.no-hole-to-protect",
                format!("layer {name}: {missed} mark(s) of protected vias are at no plated hole"),
            );
            let note = note.on_layer(*name).times(crate::counted(missed));
            design.diagnostics.push(note);
        }
    }

    let profile = read_profile(job, &sdir, job_units, &mut board, design);
    if has_eda {
        name_negative_planes(&mlayers, &tags, &mut board, design);
    }
    let kicad = parse::get(&info_fields, "ODB_SOURCE") == Some("KiCad EDA");
    let thickness = stackup(
        job,
        &sdir,
        &mlayers,
        job_units,
        kicad,
        &mut board,
        &mut warnings,
    );

    let netlist = super::netlist::check(
        job,
        &sdir,
        super::netlist::Style {
            units: job_units,
            kicad,
        },
        &board,
        &mut warnings,
        &mut design.diagnostics,
    );

    if !symbols.unknown.is_empty() {
        let n: usize = symbols.unknown.values().sum();
        let names: Vec<&str> = symbols.unknown.keys().take(5).map(String::as_str).collect();
        let note = Diagnostic::warning(
            "odb.symbols.unknown",
            format!(
                "{n} features use {} symbols that are neither standard nor in symbols/ ({}); \
                 they are not drawn",
                symbols.unknown.len(),
                names.join(", ")
            ),
        );
        let all = || symbols.unknown.keys().map(String::as_str);
        let note = naming(note.times(crate::counted(n)), all());
        let rows = symbols.rows_of(all());
        let rows = rows.iter().filter_map(|&row| mlayers.get(row));
        let note = on_layers(note, rows.map(|l| l.name.as_str()));
        design.diagnostics.push(note);
    }
    let mut of_symbols = std::mem::take(&mut symbols.warnings).into_vec();
    for problem in &mut of_symbols {
        let rows = symbols.rows_of(problem.items.iter().map(String::as_str));
        for name in rows.iter().filter_map(|&row| Some(&mlayers.get(row)?.name)) {
            if !problem.items.contains(name) {
                problem.on_layer(name);
            }
        }
    }
    crate::report(design, "symbols", &of_symbols);
    crate::report(design, &step, &warnings.into_vec());
    // What names nothing is about the step.
    for note in &mut design.diagnostics {
        if note.layer.is_none() && note.items.is_empty() {
            note.items.push(step.clone());
        }
    }
    design.board = Some(board);
    Ok(Facts {
        layers: listed(job, &sdir, &mlayers, &drawn),
        step,
        profile,
        netlist,
        thickness,
    })
}

fn pin_component(tag: Option<Tag>) -> Option<usize> {
    match tag?.role {
        Role::Pin(c, _) => Some(c),
        _ => None,
    }
}

/// The shape of a flashed symbol, when it is one that pads have, and its size before it is turned.
fn flash_form(
    symbols: &mut Symbols<'_, '_>,
    symbol: &parse::SymbolRef,
    orient: Orient,
) -> Option<(PadShape, Size)> {
    let (mut shape, size) = symbols
        .land_shape(&symbol.name, symbol.units)
        .and_then(Std::pad_shape)?;
    if orient.mirror
        && let PadShape::Chamfered { corners, .. } = &mut shape
    {
        corners.swap(0, 1);
        corners.swap(2, 3);
    }
    Some((shape, size))
}

/// The longer side of the smallest pad feature without a use that counts as a land: 50 um. Smaller ones paint areas.
const MIN_LAND: Coord = 50_000;

/// Records the pad feature `item` of a copper layer, which became the graphics from `first` on, as a land.
fn record_flash(
    board: &mut Board,
    symbols: &mut Symbols<'_, '_>,
    f: &Features,
    item: &Feature,
    function: Option<LandFunction>,
    first: usize,
) {
    let end = board.graphics.len();
    let Kind::Pad {
        at, symbol, orient, ..
    } = &item.kind
    else {
        return;
    };
    let Some(symbol) = f.symbols.get(symbol).filter(|_| end > first) else {
        return;
    };
    let std = Std::parse(&symbol.name, symbol.units);
    if function.is_none() && std.is_some_and(Std::is_thermal) {
        return;
    }
    let form = flash_form(symbols, symbol, *orient);
    let (shape, size) = if let Some((shape, size)) = form {
        (Some(shape), size)
    } else {
        let mut bounds = BBox::EMPTY;
        for (piece, _) in symbols
            .pieces(&symbol.name, symbol.units)
            .iter()
            .flat_map(|p| p.iter())
        {
            bounds.union(&piece_box(piece));
        }
        if bounds.is_empty() {
            return;
        }
        (None, Size::new(bounds.width(), bounds.height()))
    };
    if function.is_none() && size.width.max(size.height) < MIN_LAND {
        return;
    }
    board.fabrication.lands.push(LandRecord {
        more: (first + 1..end).collect(),
        function,
        flash: Some(Flash {
            position: *at,
            shape,
            size,
            rotation: normalize_degrees(-orient.cw) + 0.0,
        }),
        ..LandRecord::new(Owner::Graphic(first))
    });
}

/// The copper of a pin or via feature: a model pad shape where one fits, else its outline.
fn land_of(
    symbols: &mut Symbols<'_, '_>,
    f: &Features,
    item: &Feature,
    layer: Layer,
) -> Option<Land> {
    match &item.kind {
        Kind::Pad {
            at, symbol, orient, ..
        } => {
            let s = f.symbols.get(symbol)?;
            let rotation = normalize_degrees(-orient.cw) + 0.0;
            if let Some((shape, size)) = flash_form(symbols, s, *orient) {
                return Some(Land {
                    layer,
                    at: *at,
                    shape,
                    size,
                    rotation,
                    id: None,
                    function: None,
                });
            }
            // Free-form: the pieces in the pad's own frame (mirror only; the rotation is the
            // pad's).
            let pieces = symbols.pieces(&s.name, s.units)?;
            if !symbols.charge(&s.name, &pieces) {
                return None;
            }
            let frame = Orient {
                cw: 0.0,
                mirror: orient.mirror,
            };
            let polygons: Vec<Polygon> = pieces
                .iter()
                .map(|(p, _)| piece_polygon(&place(p, Point::ZERO, frame)))
                .collect();
            custom_land(layer, *at, rotation, polygons)
        }
        Kind::Surface(polys) => {
            let mut b = BBox::EMPTY;
            for p in polys {
                b.union(&p.outline.bbox());
            }
            if b.is_empty() {
                return None;
            }
            let c = b.center();
            let polygons = polys
                .iter()
                .map(|p| {
                    let mut p = p.clone();
                    p.outline.translate(Point::new(-c.x, -c.y));
                    for h in &mut p.holes {
                        h.translate(Point::new(-c.x, -c.y));
                    }
                    p
                })
                .collect();
            custom_land(layer, c, 0.0, polygons)
        }
        _ => None,
    }
}

fn custom_land(layer: Layer, at: Point, rotation: f64, polygons: Vec<Polygon>) -> Option<Land> {
    let mut b = BBox::EMPTY;
    for p in &polygons {
        b.union(&p.outline.bbox());
    }
    if b.is_empty() {
        return None;
    }
    Some(Land {
        layer,
        at,
        shape: PadShape::Custom { polygons },
        size: Size::new(b.width(), b.height()),
        rotation,
        id: None,
        function: None,
    })
}

fn piece_polygon(p: &Piece) -> Polygon {
    match p {
        Piece::Circle { center, radius } => Polygon::simple(Contour::circle(*center, *radius)),
        Piece::Outline { outline, holes } => Polygon {
            outline: outline.clone(),
            holes: holes.clone(),
        },
    }
}

/// Draws a via land without a hole as filled copper.
fn land_graphic(board: &mut Board, land: &Land, net: Option<NetId>) {
    let first = board.graphics.len();
    let pad = PadCopper {
        shape: land.shape.clone(),
        size: land.size,
        offset: Point::ZERO,
    };
    for p in pad.polygons() {
        let shape = Shape::Polygon(p).mapped(
            |q| land.at + q.rotated(Point::ZERO, land.rotation),
            land.rotation,
            false,
        );
        board.graphics.push(Graphic {
            id: land.id.clone(),
            ..filled(land.layer, shape, net, false)
        });
    }
    let end = board.graphics.len();
    if end > first {
        board.fabrication.lands.push(LandRecord {
            more: (first + 1..end).collect(),
            function: land.function.or(Some(LandFunction::Via)),
            flash: Some(Flash {
                position: land.at,
                shape: Some(land.shape.clone()),
                size: land.size,
                rotation: land.rotation,
            }),
            ..LandRecord::new(Owner::Graphic(first))
        });
    }
}

fn filled(layer: Layer, shape: Shape, net: Option<NetId>, clear: bool) -> Graphic {
    Graphic {
        layer,
        shape,
        stroke: Stroke {
            width: -1,
            ..Stroke::default()
        },
        filled: true,
        component: None,
        net,
        clear,
        keepout: None,
        id: None,
    }
}

/// The warning for a resized symbol.
const RESIZED: (&str, &str) = (
    "odb.features.resized",
    "resized symbols are drawn at their nominal size",
);

/// Reports a line or arc without a usable symbol.
fn warn_line_symbol(f: &Features, symbol: usize, warnings: &mut Warnings) {
    if f.symbols.contains_key(&symbol) {
        warnings.warn(
            "odb.features.line-symbol",
            "line drawn with a symbol that is not round or square; skipped",
        );
    } else {
        warnings.warn(
            "odb.features.symbol-index",
            "line refers to a missing symbol",
        );
    }
}

/// Draws any feature as graphics (or text) on `layer`.
fn emit(
    board: &mut Board,
    symbols: &mut Symbols<'_, '_>,
    warnings: &mut Warnings,
    f: &Features,
    item: &Feature,
    layer: Layer,
    net: Option<NetId>,
) {
    let clear = item.negative;
    let job = symbols.job;
    let id = || feature_id(item, &job.quota);
    match &item.kind {
        Kind::Line { start, end, symbol } => {
            match Symbols::std(f, *symbol).and_then(Std::line_width) {
                Some((w, false)) => board.graphics.push(Graphic {
                    layer,
                    shape: Shape::Line {
                        start: *start,
                        end: *end,
                    },
                    stroke: Stroke {
                        width: w,
                        ..Stroke::default()
                    },
                    filled: false,
                    component: None,
                    net,
                    clear,
                    keepout: None,
                    id: id(),
                }),
                Some((w, true)) => {
                    let p = stroke_outline(*start, *end, w, true);
                    board.graphics.push(Graphic {
                        id: id(),
                        ..filled(layer, Shape::Polygon(piece_polygon(&p)), net, clear)
                    });
                }
                None => warn_line_symbol(f, *symbol, warnings),
            }
        }
        Kind::Arc {
            start,
            end,
            center,
            symbol,
            cw,
        } => {
            let Some((w, _)) = Symbols::std(f, *symbol).and_then(Std::line_width) else {
                warn_line_symbol(f, *symbol, warnings);
                return;
            };
            board.graphics.push(Graphic {
                layer,
                shape: arc_shape(*start, *end, *center, *cw),
                stroke: Stroke {
                    width: w,
                    ..Stroke::default()
                },
                filled: false,
                component: None,
                net,
                clear,
                keepout: None,
                id: id(),
            });
        }
        Kind::Pad {
            at, symbol, orient, ..
        } => {
            let Some(s) = f.symbols.get(symbol) else {
                warnings.warn(
                    "odb.features.symbol-index",
                    "pad refers to a missing symbol",
                );
                return;
            };
            let Some(pieces) = symbols.pieces(&s.name, s.units) else {
                symbols.count_unknown(&s.name);
                return;
            };
            if !symbols.charge(&s.name, &pieces) {
                return;
            }
            for (piece, _) in pieces.iter() {
                let shape = match place(piece, *at, *orient) {
                    Piece::Circle { center, radius } => Shape::Circle { center, radius },
                    p @ Piece::Outline { .. } => Shape::Polygon(piece_polygon(&p)),
                };
                board.graphics.push(Graphic {
                    id: id(),
                    ..filled(layer, shape, net, clear)
                });
            }
        }
        Kind::Surface(polys) => {
            for p in polys {
                board.graphics.push(Graphic {
                    id: id(),
                    ..filled(layer, Shape::Polygon(p.clone()), net, clear)
                });
            }
        }
        // The model can only draw such a text cut out of a filled box, which would add copper.
        Kind::Text { .. } if clear => {
            warnings.warn(
                "odb.features.negative-text",
                "negative text is not drawn: what it erases stays",
            );
        }
        Kind::Text {
            at,
            orient,
            xsize,
            ysize,
            width_factor,
            text,
        } => {
            board.texts.push(BoardText {
                layer,
                text: Text {
                    text: text.clone(),
                    position: *at,
                    rotation: normalize_degrees(-orient.cw),
                    style: TextStyle {
                        height: *ysize,
                        width: *xsize,
                        thickness: crate::warning::to_coord(*width_factor * FONT_LINE as f64),
                        mirrored: orient.mirror,
                        metrics: TextMetrics::Altium,
                        ..TextStyle::default()
                    },
                    visible: true,
                },
                role: TextRole::Plain,
                component: None,
                knockout: false,
                frame: None,
                id: id(),
            });
        }
        Kind::Barcode => {
            warnings.warn("odb.features.barcode", "barcodes are not drawn");
        }
        Kind::Bad => {}
    }
}

/// Farthest a `TOP` record may lie from its package pin mapped through a placement frame for
/// the frame to fit (coordinates are written with a few decimals): 5 um.
const FRAME_TOLERANCE: f64 = 5_000.0;

/// Whether a bottom-side component's package is written as seen from the top. Writers differ:
/// Valor-style jobs give the package as seen from below, placed at `at + Rccw(rot) * (-x, y)`
/// with mirror flag `N`; others (KiCad) give the package as seen from the top, placed at
/// `at + Rcw(rot) * p` with mirror flag `M`. The component's own `TOP` records decide; when
/// both frames fit them (one pin, a symmetric part) or none can be checked, the mirror flag
/// does. When neither fits, one warning, and the mirror flag decides.
fn bottom_from_top_view(c: &Comp, eda: &Eda, warnings: &mut Warnings) -> bool {
    let Some(package) = c.package.and_then(|i| eda.packages.get(i)) else {
        return c.mirror;
    };
    let below = |p: Point| c.at + Point::new(-p.x, p.y).rotated(Point::ZERO, c.rotation);
    let above = |p: Point| c.at + p.rotated(Point::ZERO, -c.rotation);
    let (mut checked, mut below_fits, mut above_fits) = (false, true, true);
    for t in &c.pins {
        let Some(pin) = package.pins.get(t.pin) else {
            continue;
        };
        checked = true;
        below_fits &= below(pin.center).distance(t.at) <= FRAME_TOLERANCE;
        above_fits &= above(pin.center).distance(t.at) <= FRAME_TOLERANCE;
    }
    match (checked, below_fits, above_fits) {
        (true, true, false) => false,
        (true, false, true) => true,
        (true, false, false) => {
            warnings
                .warning(
                    "odb.components.frame",
                    "bottom component whose pins fit its package neither as seen from below nor \
                 from the top; placed by its mirror flag",
                )
                .about(&c.name);
            c.mirror
        }
        _ => c.mirror,
    }
}

/// Adds a component and its package outline.
fn add_component(
    board: &mut Board,
    eda: &Eda,
    c: Comp,
    bottom: bool,
    units: Units,
    symbols: &mut Symbols<'_, '_>,
    warnings: &mut Warnings,
) {
    let package = c.package.and_then(|i| eda.packages.get(i));
    let side = if bottom { Side::Bottom } else { Side::Top };
    let top_view = bottom && bottom_from_top_view(&c, eda, warnings);
    // Top: board = at + Rcw(rot) * p. Bottom seen from below: board = at + Rccw(rot) * (-x, y),
    // which is the model's bottom frame (x, -y) turned by rot + 180. Bottom seen from the top:
    // board = at + Rcw(rot) * p, the model's bottom frame turned by -rot for the package
    // point (x, -y).
    let rotation = normalize_degrees(if bottom && !top_view {
        c.rotation + 180.0
    } else {
        -c.rotation
    }) + 0.0;
    let value = c
        .properties
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case("value"))
        .map_or_else(|| c.part.clone(), |(_, v)| v.clone());
    // System attributes start with a dot; the others are the user's own.
    let own = c.attributes.iter().filter(|(k, _)| !k.starts_with('.'));
    let mut properties: BTreeMap<String, String> = own
        .map(|(k, v)| (k.clone(), v.clone().unwrap_or_else(|| "true".to_owned())))
        .chain(c.properties)
        .collect();
    if !c.part.is_empty() {
        properties.insert("part_name".to_owned(), c.part.clone());
    }
    if let Some(d) = properties
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case("description"))
        .map(|(_, v)| v.clone())
    {
        properties.entry("description".to_owned()).or_insert(d);
    }
    // A Boolean attribute that is set has no value.
    let do_not_populate = c
        .attributes
        .iter()
        .any(|(k, v)| k == ".no_pop" && v.as_deref() != Some("0"));
    let height = c
        .attributes
        .iter()
        .find(|(k, _)| k == ".comp_height")
        .and_then(|(_, v)| v.as_deref()?.parse::<f64>().ok())
        .filter(|h| h.is_finite() && *h > 0.0)
        .map(|h| units.coord(h));
    let component = Component {
        designator: c.name,
        value,
        footprint: package
            .and_then(|p| symbols.job.quota.copy(&p.name))
            .unwrap_or_default(),
        position: c.at,
        rotation,
        side,
        properties,
        height,
        do_not_populate,
        id: c.id.clone(),
        uid: c.id,
        ..Component::default()
    };
    let id = board.components.len();
    if let Some(p) = package
        && !p.outline.is_empty()
        && symbols.charge_segments(p.outline.iter().map(|c| c.segments.len() + 1).sum())
    {
        for contour in &p.outline {
            let shape = Shape::Polygon(Polygon::simple(if top_view {
                contour.mapped(|q| component.local_to_board(Point::new(q.x, -q.y)), false)
            } else {
                contour.mapped(|q| component.local_to_board(q), bottom)
            }));
            board.graphics.push(Graphic {
                layer: Layer::Fabrication(side),
                shape,
                stroke: Stroke::default(),
                filled: false,
                component: Some(id),
                net: None,
                clear: false,
                keepout: None,
                id: None,
            });
        }
        if !board
            .layers
            .iter()
            .any(|l| l.layer == Layer::Fabrication(side))
        {
            let name = format!(
                "package outlines ({})",
                if bottom { "bottom" } else { "top" }
            );
            let layer = Layer::Fabrication(side);
            board.layers.push(LayerInfo::new(layer, name));
        }
    }
    board.components.push(component);
}

/// What `eda/data` needs of a placed component to name its pins.
struct ComponentPins {
    /// Package index in `eda/data`.
    package: Option<usize>,
    /// The `TOP` records in file order: `SNT TOP` refers to them by this position.
    toeprints: Vec<parse::Toeprint>,
}

/// A pin of a component, as its pads need it.
struct PinOf {
    component: usize,
    number: String,
    mount: Option<Mount>,
}

impl PinOf {
    /// Toeprint `toeprint` of a component. `SNT TOP` counts the component's `TOP` records, which need
    /// not follow the package's pin order: the record names its pin and gives its package pin index.
    /// Without the record, the package pin at that position.
    fn find(component: usize, toeprint: usize, eda: &Eda, comp_pins: &[ComponentPins]) -> Self {
        let comp = comp_pins.get(component);
        let record = comp.and_then(|c| c.toeprints.get(toeprint));
        let package_pin = comp
            .and_then(|c| c.package)
            .and_then(|i| eda.packages.get(i))
            .and_then(|p| p.pins.get(record.map_or(toeprint, |t| t.pin)));
        let own = record.map(|t| &t.name).filter(|n| !n.is_empty());
        let number = own.or(package_pin.map(|p| &p.name));
        Self {
            component,
            number: match number {
                Some(n) if !n.is_empty() => n.clone(),
                _ => toeprint.saturating_add(1).to_string(),
            },
            mount: package_pin.and_then(|p| p.mount),
        }
    }

    /// What its land is for, where the features do not say.
    fn land(&self, hole: Option<&Drilled>) -> Option<LandFunction> {
        match self.mount {
            Some(Mount::Surface) => Some(LandFunction::SurfaceMount),
            Some(Mount::Through | Mount::PressFit) => Some(LandFunction::ThroughHole),
            Some(Mount::Hole) => Some(LandFunction::Mechanical),
            None => hole
                .filter(|h| h.is_known_plated())
                .map(|_| LandFunction::ThroughHole),
        }
    }

    /// What its hole is for, where the features do not say.
    fn hole(&self, hole: &Drilled) -> Option<HoleFunction> {
        match self.mount {
            Some(Mount::PressFit) => Some(HoleFunction::PressFit),
            Some(Mount::Hole) => Some(HoleFunction::Mechanical),
            Some(Mount::Surface | Mount::Through) | None => {
                hole.is_known_plated().then_some(HoleFunction::Component)
            }
        }
    }
}

/// How far apart lands of one pin may lie to be one pad: 1 um.
const SAME_PLACE: Coord = 1_000;

/// The pads of one pin: lands at the same place on several layers make one pad, with the
/// drill found at that place.
fn add_pads(
    board: &mut Board,
    pin: &PinOf,
    net: Option<NetId>,
    lands: Vec<Land>,
    holes: &[Drilled],
    quota: &Quota,
) {
    // Cluster the lands by position: within 1 um of the first land of the cluster, which is in
    // the same 1 um cell or in one next to it.
    let key = |p: Point| (p.x.div_euclid(SAME_PLACE), p.y.div_euclid(SAME_PLACE));
    let mut cells: HashMap<(Coord, Coord), Vec<usize>> = HashMap::new();
    let mut clusters: Vec<Vec<Land>> = Vec::new();
    for land in lands {
        let (x, y) = key(land.at);
        let found = (-1..=1)
            .flat_map(|dx| (-1..=1).map(move |dy| (x + dx, y + dy)))
            .filter_map(|k| cells.get(&k))
            .flatten()
            .copied()
            .filter(|&c| clusters[c][0].at.distance(land.at) <= SAME_PLACE as f64)
            .min();
        if let Some(c) = found {
            clusters[c].push(land);
        } else {
            cells.entry((x, y)).or_default().push(clusters.len());
            clusters.push(vec![land]);
        }
    }
    let grid = Grid::new(holes.iter().map(Drilled::center));
    let mut taken = vec![false; holes.len()];
    for mut group in clusters {
        // Copper indices are in stack order, with u8::MAX on the bottom.
        group.sort_by_key(|l| l.layer);
        let at = group[0].at;
        // The nearest hole within the land.
        let reach = group
            .iter()
            .map(|l| l.size.width.max(l.size.height))
            .max()
            .unwrap_or(0)
            / 2
            + 1_000;
        let hole = grid
            .near(at, reach, quota)
            .into_iter()
            .filter(|&i| !taken[i])
            .map(|i| (i, holes[i].center().distance(at)))
            .filter(|(_, d)| *d <= reach as f64)
            .min_by(|a, b| a.1.total_cmp(&b.1))
            .map(|(i, _)| i);
        if let Some(i) = hole {
            taken[i] = true;
        }
        push_pad(board, pin, net, &group, hole.map(|i| &holes[i]));
    }
    let (mut done, rest): (Vec<_>, Vec<_>) = holes.iter().zip(taken).partition(|(_, taken)| *taken);
    for (h, _) in rest {
        // The job can have a hole twice. The pin has one pad all the same.
        if done.iter().any(|(other, _)| other.is_at(h)) {
            let function = h.facts.function.or_else(|| pin.hole(h));
            push_hole(board, h, function);
        } else {
            push_pad(board, pin, net, &[], Some(h));
            done.push((h, true));
        }
    }
}

/// Adds a hole that belongs to no pad and no via.
fn push_hole(board: &mut Board, hole: &Drilled, function: Option<HoleFunction>) {
    let owner = Owner::Hole(board.holes.len());
    let record = hole.facts.record(owner, function);
    board.fabrication.holes.push(record);
    board.holes.push(hole_of(hole));
}

/// Pad overrides share the pad's rotation. Convert each layer's lands into
/// that frame, preserving coincident pieces as well as rotated outlines.
fn layer_copper(lands: &[Land], position: Point, rotation: f64) -> PadCopper {
    let offset = |l: &Land| (l.at - position).rotated(Point::ZERO, -rotation);
    if let [l] = lands
        && (matches!(l.shape, PadShape::Circle) || (l.rotation - rotation).abs() < 1e-9)
    {
        return PadCopper {
            shape: l.shape.clone(),
            size: l.size,
            offset: offset(l),
        };
    }
    let mut polygons = Vec::new();
    let mut bounds = BBox::EMPTY;
    for l in lands {
        let local = PadCopper {
            shape: l.shape.clone(),
            size: l.size,
            offset: Point::ZERO,
        };
        let shift = offset(l);
        let place = |p: Point| p.rotated(Point::ZERO, l.rotation - rotation) + shift;
        for mut polygon in local.polygons() {
            for c in std::iter::once(&mut polygon.outline).chain(&mut polygon.holes) {
                *c = c.mapped(place, false);
            }
            bounds.union(&polygon.outline.bbox());
            polygons.push(polygon);
        }
    }
    PadCopper {
        shape: PadShape::Custom { polygons },
        size: Size::new(bounds.width(), bounds.height()),
        offset: Point::ZERO,
    }
}

fn push_pad(
    board: &mut Board,
    pin: &PinOf,
    net: Option<NetId>,
    group: &[Land],
    hole: Option<&Drilled>,
) {
    let (position, rotation) = match (group.first(), &hole) {
        (Some(l), _) => (l.at, l.rotation),
        (None, Some(h)) => (h.center(), 0.0),
        (None, None) => return,
    };
    let drill = hole.map(|h| drill_of(h, position, rotation));
    let copper_span = match (&hole, group.first(), group.last()) {
        (Some(h), _, _) if h.plated => Some(h.span.unwrap_or(LayerSpan::THROUGH)),
        (_, Some(a), Some(b)) => Some(LayerSpan {
            from: a.layer,
            to: b.layer,
        }),
        _ => None,
    };
    let kind = match &hole {
        Some(h) if h.plated => PadKind::ThroughHole,
        Some(_) => PadKind::NonPlated,
        None => PadKind::Smd,
    };
    let (shape, size) = if let Some(l) = group.first() {
        (l.shape.clone(), l.size)
    } else {
        let d = hole.as_ref().map_or(0, |h| h.diameter);
        (PadShape::Circle, Size::new(d, d))
    };
    let mut overrides = Vec::new();
    if let Some(span) = copper_span {
        for layer in board.copper_layers() {
            if !span.contains(layer) {
                continue;
            }
            let start = group.partition_point(|l| l.layer < layer);
            let end = group.partition_point(|l| l.layer <= layer);
            match &group[start..end] {
                [] if !group.is_empty() => overrides.push((
                    layer,
                    PadCopper {
                        shape: PadShape::Circle,
                        size: Size::new(0, 0),
                        offset: Point::ZERO,
                    },
                )),
                [] => {}
                [l] if l.shape == shape
                    && l.size == size
                    && l.at == position
                    && (matches!(shape, PadShape::Circle)
                        || (l.rotation - rotation).abs() < 1e-9) => {}
                lands => overrides.push((layer, layer_copper(lands, position, rotation))),
            }
        }
    }
    let owner = Owner::Pad(board.pads.len());
    if !group.is_empty() {
        let stated = group.iter().find_map(|l| l.function);
        if let Some(function) = stated.or_else(|| pin.land(hole)) {
            board.fabrication.lands.push(LandRecord {
                function: Some(function),
                ..LandRecord::new(owner)
            });
        }
    }
    if let Some(h) = hole {
        let function = h.facts.function.or_else(|| pin.hole(h));
        board
            .fabrication
            .holes
            .push(h.facts.record(owner, function));
    }
    board.pads.push(Pad {
        id: match (group.first(), hole) {
            (Some(land), _) => land.id.clone(),
            (None, Some(hole)) => hole.id.clone(),
            (None, None) => None,
        },
        function: None,
        component: Some(pin.component),
        number: pin.number.clone(),
        kind,
        position,
        rotation,
        shape,
        size,
        layer_overrides: overrides,
        copper: if group.is_empty() && kind == PadKind::NonPlated {
            None
        } else {
            copper_span
        },
        mask: [false; 2],
        paste: [false; 2],
        mask_margin: None,
        paste_margin: None,
        paste_margin_ratio: None,
        drill,
        net,
        die: None,
    });
}

/// The drill of a pad at `rotation`, with a slot turned into the pad frame.
fn drill_of(h: &Drilled, position: Point, rotation: f64) -> Drill {
    let (dx, dy) = ((h.end.x - h.at.x) as f64, (h.end.y - h.at.y) as f64);
    let length = dx.hypot(dy);
    Drill {
        diameter: h.diameter,
        slot_length: (length > 0.0).then(|| length.round() as Coord + h.diameter),
        slot_rotation: if length > 0.0 {
            normalize_degrees(dy.atan2(dx).to_degrees() - rotation)
        } else {
            0.0
        },
        offset: (h.center() - position).rotated(Point::ZERO, -rotation),
        plated: h.plated,
    }
}

/// A copy of the `ID` of a feature.
fn feature_id(item: &Feature, quota: &Quota) -> Option<String> {
    quota.copy(item.attrs.id.as_deref()?)
}

fn hole_of(h: &Drilled) -> Hole {
    let position = h.center();
    Hole {
        position,
        drill: drill_of(h, position, 0.0),
        span: h.span,
        id: h.id.clone(),
        ..Hole::default()
    }
}

/// The vias of one EDA via subnet: one per hole, with the lands on its layers. Returns how
/// many lands were not round.
fn add_vias(
    board: &mut Board,
    net: Option<NetId>,
    holes: &[Drilled],
    lands: &[Land],
    quota: &Quota,
) -> usize {
    let mut odd = 0;
    let mut used = vec![false; lands.len()];
    let grid = Grid::new(lands.iter().map(|l| l.at));
    for h in holes {
        let span = h.span.unwrap_or(LayerSpan::THROUGH);
        let mut diameters: Vec<(Layer, Coord)> = Vec::new();
        let mut function = None;
        for i in grid.near(h.at, h.diameter, quota) {
            let l = &lands[i];
            if span.contains(l.layer) && l.at.distance(h.at) <= h.diameter as f64 {
                used[i] = true;
                function = function.or(l.function);
                if !matches!(l.shape, PadShape::Circle) {
                    odd += 1;
                }
                diameters.push((l.layer, l.size.width.max(l.size.height)));
            }
        }
        let diameter = diameters.iter().map(|d| d.1).max().unwrap_or(h.diameter);
        let mut layer_diameters: Vec<(Layer, Coord)> = Vec::new();
        for layer in board.copper_layers() {
            if !span.contains(layer) {
                continue;
            }
            let d = diameters.iter().find(|d| d.0 == layer).map_or(0, |d| d.1);
            if d != diameter {
                layer_diameters.push((layer, d));
            }
        }
        // The net list says that it is a via.
        let owner = Owner::Via(board.vias.len());
        let is_micro = h.facts.function == Some(HoleFunction::Microvia);
        let use_of_hole = if is_micro {
            HoleFunction::Microvia
        } else {
            HoleFunction::Via
        };
        let record = h.facts.record(owner, Some(use_of_hole));
        board.fabrication.holes.push(record);
        board.fabrication.lands.push(LandRecord {
            function: function.or(Some(LandFunction::Via)),
            ..LandRecord::new(owner)
        });
        board.vias.push(Via {
            position: h.at,
            diameter,
            drill: h.diameter,
            span,
            net,
            mask: [ViaMask::Covered; 2],
            layer_diameters,
            protection: ViaProtection::default(),
            component: None,
            id: h.id.clone(),
        });
    }
    for (i, l) in lands.iter().enumerate() {
        if !used[i] {
            land_graphic(board, l, net);
        }
    }
    odd
}

/// How far the centre of a mask opening may lie from that of its via: 3 um, as files round
/// differently.
const CENTRED: f64 = 3_000.0;

/// Sets the mask over the vias from the openings that the mask layers draw, in their order.
fn open_vias(board: &mut Board, quota: &Quota) {
    let grid = Grid::new(board.vias.iter().map(|v| v.position));
    for g in board.graphics.iter().filter(|g| g.filled) {
        let Layer::SolderMask(side) = g.layer else {
            continue;
        };
        let outer = match side {
            Side::Top => Layer::TOP_COPPER,
            Side::Bottom => Layer::BOTTOM_COPPER,
        };
        let b = g.shape.bbox();
        let near = grid.near(b.center(), b.width().max(b.height()) / 2 + 1, quota);
        let mut contours = Vec::new();
        for i in near {
            let via = &mut board.vias[i];
            if !via.span.contains(outer) {
                continue;
            }
            let land = via
                .diameter_on(outer)
                .filter(|&d| d > 0)
                .unwrap_or(via.drill);
            let diameter = if let Shape::Circle { center, radius } = &g.shape {
                let distance = center.distance(via.position);
                if distance > *radius as f64 {
                    continue;
                }
                if distance <= CENTRED {
                    radius.saturating_mul(2)
                } else {
                    land
                }
            } else {
                let Shape::Polygon(p) = &g.shape else {
                    continue;
                };
                if contours.is_empty() {
                    contours.extend(
                        std::iter::once(&p.outline)
                            .chain(&p.holes)
                            .map(|c| c.flatten(1_000.0)),
                    );
                }
                if !quota.work(contours.iter().map(Vec::len).sum()) {
                    return;
                }
                let inside =
                    |c: &Vec<Point>| ecad_model::outline::point_in_polygon(via.position, c);
                if !contours.first().is_some_and(inside) || contours[1..].iter().any(inside) {
                    continue;
                }
                land
            };
            let mask = &mut via.mask[side as usize];
            *mask = match *mask {
                _ if g.clear => ViaMask::Covered,
                ViaMask::Open { diameter: before } => ViaMask::Open {
                    diameter: diameter.max(before),
                },
                ViaMask::Covered => ViaMask::Open { diameter },
            };
        }
    }
}

/// Whether the two ends of a contour are apart.
pub(crate) fn is_open(contour: &Contour) -> bool {
    let end = contour
        .segments
        .last()
        .map_or(contour.start, PathSegment::end);
    end.distance(contour.start) > DEFAULT_TOLERANCE as f64
}

/// Whether a contour encloses no area.
pub(crate) fn is_flat(contour: &Contour) -> bool {
    let size = contour.bbox();
    size.width() == 0 || size.height() == 0 || contour.signed_area() == 0.0
}

/// The board outline from the step profile.
fn read_profile(
    job: &Job<'_>,
    sdir: &str,
    units: Units,
    board: &mut Board,
    design: &mut Design,
) -> ProfileReport {
    let Some(text) = job.text(&format!("{sdir}/profile")) else {
        diag(
            design,
            "odb.profile.missing",
            "the step has no profile: no board outline".to_owned(),
        );
        return ProfileReport::default();
    };
    let mut w = Warnings::default();
    let f = parse::features(&text, units, &job.quota, &mut w);
    crate::report(design, "profile", &w.into_vec());
    for item in &f.items {
        if let Kind::Surface(polys) = &item.kind {
            for p in polys {
                board.outlines.push(p.outline.clone());
                board.cutouts.extend(p.holes.iter().cloned());
            }
        }
    }
    if board.outlines.is_empty() {
        diag(
            design,
            "odb.profile.empty",
            "the step profile holds no outline".to_owned(),
        );
    } else {
        for c in board.outlines.iter().chain(&board.cutouts) {
            board.graphics.push(Graphic {
                layer: Layer::BoardOutline,
                shape: Shape::Polygon(Polygon::simple(c.clone())),
                stroke: Stroke::default(),
                filled: false,
                component: None,
                net: None,
                clear: false,
                keepout: None,
                id: None,
            });
        }
        if !board.layers.iter().any(|l| l.layer == Layer::BoardOutline) {
            board
                .layers
                .push(LayerInfo::new(Layer::BoardOutline, "profile"));
        }
    }
    let contours = || board.outlines.iter().chain(&board.cutouts);
    ProfileReport {
        source: Some(ProfileSource::Profile),
        open: contours().filter(|c| is_open(c)).count(),
        flat: contours().filter(|c| !is_open(c) && is_flat(c)).count(),
        ..ProfileReport::default()
    }
}

/// Gives each negative copper layer with one plane net a zone of that net over the board. Its
/// features are the gaps of the plane, so there is no copper that could hold the net.
fn name_negative_planes(
    layers: &[MLayer],
    tags: &HashMap<&str, HashMap<usize, Tag>>,
    board: &mut Board,
    design: &mut Design,
) {
    let mut unnamed = Vec::new();
    for l in layers {
        let Some(layer) = l
            .layer
            .filter(|_| l.negative && l.class == Class::Copper && l.board)
        else {
            continue;
        };
        let nets: BTreeSet<NetId> = tags
            .get(l.key.as_str())
            .into_iter()
            .flat_map(HashMap::values)
            .filter(|t| t.role == Role::Plane)
            .filter_map(|t| t.net)
            .collect();
        let (Some(&net), 1) = (nets.first(), nets.len()) else {
            unnamed.push((l.name.as_str(), nets.len()));
            continue;
        };
        for outline in &board.outlines {
            board.zones.push(Zone {
                settings: None,
                layer,
                net: Some(net),
                outline: outline.clone(),
                holes: board.cutouts.clone(),
                fill: Vec::new(),
                priority: 0,
                keepout: None,
                component: None,
                name: None,
                id: None,
            });
        }
    }
    if !unnamed.is_empty() {
        let list = |&(name, n): &(&str, usize)| format!("{name} ({n})");
        let note = Diagnostic::info(
            "odb.layers.negative-plane-net",
            format!(
                "negative planes get no net unless eda/data names exactly one; layers with the \
                 number of nets named: {}",
                unnamed.iter().map(list).collect::<Vec<_>>().join(", ")
            ),
        );
        let names = unnamed.iter().map(|(name, _)| *name);
        design.diagnostics.push(naming(note, names));
    }
}

/// The thickness a `.copper_weight` gives: ounces per square foot, or micrometres in a metric
/// file (see [`MIN_FOIL_UM`]).
fn copper_thickness(weight: f64, units: Units, layer: &str, warnings: &mut Warnings) -> Coord {
    let ounces = units == Units::Inch || weight < MIN_FOIL_UM;
    if units == Units::Mm && weight <= MAX_WEIGHT_OZ {
        warnings.note(
            "odb.stackup.copper-weight",
            format!(
                "the metric copper weight {weight} of {layer} can be ounces or micrometres; read \
                 as {}",
                if ounces { "ounces" } else { "micrometres" }
            ),
        ).on_layer(layer);
    }
    crate::warning::to_coord(weight * if ounces { COPPER_OZ } else { 1_000.0 })
}

/// The stack-up from the layer attributes: dielectric thickness (`.layer_dielectric`),
/// copper thickness (KiCad's `.layer_dielectric`, else `.copper_weight`), permittivity and
/// loss tangent. Returns the thickness of the board that the job states.
fn stackup(
    job: &Job<'_>,
    sdir: &str,
    layers: &[MLayer],
    units: Units,
    kicad: bool,
    board: &mut Board,
    warnings: &mut Warnings,
) -> Option<Coord> {
    let mut entries = Vec::new();
    let mut assumed = Vec::new();
    for l in layers.iter().filter(|l| l.board) {
        let material = match l.class {
            Class::Copper => StackMaterial::Copper,
            Class::Dielectric => StackMaterial::Dielectric,
            Class::Mask if l.add_type == "COVERLAY" => StackMaterial::Coverlay,
            Class::Mask => StackMaterial::SolderMask,
            Class::Silk => StackMaterial::Silkscreen,
            Class::Other if l.add_type == "STIFFENER" => continue,
            _ => continue,
        };
        let text = job
            .optional_text(&format!("{sdir}/layers/{}/attrlist", l.key))
            .unwrap_or_default();
        let (fields, _) = parse::structured(&text, &job.quota);
        let au = parse::get(&fields, "UNITS")
            .and_then(Units::parse)
            .unwrap_or(units);
        let value = |k: &str| {
            parse::get(&fields, k)
                .and_then(|v| v.parse::<f64>().ok())
                .filter(|v| v.is_finite() && *v > 0.0)
        };
        let layer_thickness = || value(".layer_dielectric").map(|t| au.coord(t));
        let thickness = match material {
            // KiCad 11 writes 35 for 35 µm copper in metric jobs, but 1 for the
            // same foil in inch jobs. The explicit thickness uses UNITS in both,
            // so it comes before any reading of the weight.
            StackMaterial::Copper => layer_thickness()
                .filter(|&t| kicad && t > 0)
                .or_else(|| {
                    value(".copper_weight").map(|w| copper_thickness(w, au, &l.name, warnings))
                })
                .filter(|&t| t > 0),
            StackMaterial::Silkscreen => None,
            _ => layer_thickness(),
        };
        let thickness = thickness.unwrap_or_else(|| {
            if material == StackMaterial::Copper {
                assumed.push(entries.len());
                COPPER_OZ.round() as Coord
            } else {
                0
            }
        });
        entries.push(StackEntry {
            layer: match material {
                StackMaterial::Copper | StackMaterial::SolderMask | StackMaterial::Silkscreen => {
                    l.layer
                }
                _ => None,
            },
            material,
            thickness,
            name: l.name.clone(),
            kind: l.kind.filter(|_| material == StackMaterial::Dielectric),
            substance: l.substance.clone(),
            dielectric_constant: (material != StackMaterial::Copper)
                .then(|| value(".dielectric_constant").filter(|&e| e > 1.0))
                .flatten(),
            loss_tangent: (material != StackMaterial::Copper)
                .then(|| value(".loss_tangent"))
                .flatten(),
            ..StackEntry::default()
        });
    }
    // Mask thickness alone says nothing about the missing core. Do not let
    // coatings or a partially specified dielectric stack collapse the board.
    let mut dielectrics = entries
        .iter()
        .filter(|e| e.material == StackMaterial::Dielectric)
        .peekable();
    let known = dielectrics.peek().is_some() && dielectrics.all(|e| e.thickness > 0);
    // Two coppers without a dielectric between them: the matrix may miss the core.
    let touching = entries
        .iter()
        .filter(|e| {
            matches!(
                e.material,
                StackMaterial::Copper | StackMaterial::Dielectric
            )
        })
        .map(|e| e.material == StackMaterial::Copper)
        .collect::<Vec<_>>()
        .windows(2)
        .any(|w| w[0] && w[1]);
    // Only full-depth tool tables describe the entire board. Ignore
    // backdrills and explicit blind/buried pairs, in either direction.
    let outer = |name: &str| {
        layers
            .iter()
            .find(|l| l.key == name && l.class == Class::Copper)
            .and_then(|l| l.layer)
            .and_then(Layer::side)
    };
    let drilled = layers
        .iter()
        .filter(|l| l.board && l.class == Class::Drill && l.add_type != "BACKDRILL")
        .filter(|l| match (l.start.as_deref(), l.end.as_deref()) {
            (Some(a), Some(b)) => matches!((outer(a), outer(b)), (Some(a), Some(b)) if a != b),
            _ => true,
        })
        .find_map(|l| {
            let text = job.shared_text(&format!("{sdir}/layers/{}/tools", l.key))?;
            let (top, _) = parse::structured(&text, &job.quota);
            let u = parse::get(&top, "UNITS")
                .and_then(Units::parse)
                .unwrap_or(units);
            let t: f64 = parse::get(&top, "THICKNESS")?.parse().ok()?;
            (t.is_finite() && t > 0.0)
                .then(|| u.size(t))
                .filter(|&t| t > 0)
        });
    let stated = drilled.or_else(|| stated_thickness(job, sdir, units));
    board.fabrication.thickness = stated;
    if known {
        let sum: Coord = entries
            .iter()
            .filter(|e| e.material.structural() || e.material == StackMaterial::SolderMask)
            .map(|e| e.thickness)
            .sum();
        // Coppers that touch are fine when the tool table agrees on the board's thickness.
        let whole = drilled.is_some_and(|t| (t - sum).abs() <= t / 10);
        if !touching || whole {
            board.thickness = sum;
            board.stackup = entries;
            board.fabrication.assumed_layers = assumed;
            return stated;
        }
        warnings.info(
            "odb.stackup.partial",
            "copper layers without a dielectric between them: the stack-up is not complete and \
             is left out",
        );
    }
    board.thickness = stated.unwrap_or(ecad_model::layer::DEFAULT_BOARD_THICKNESS);
    stated
}

/// `.board_thickness` of the step, else of the job: mils or micrometres. Some writers keep inches or millimetres; no
/// board is as thin as such a value would be otherwise.
fn stated_thickness(job: &Job<'_>, sdir: &str, units: Units) -> Option<Coord> {
    /// 20 um.
    const THINNEST: Coord = 20_000;
    let read = |path: &str| {
        let (fields, _) = parse::structured(&job.optional_text(path)?, &job.quota);
        let units = parse::get(&fields, "UNITS")
            .and_then(Units::parse)
            .unwrap_or(units);
        let value: f64 = parse::get(&fields, ".board_thickness")?.parse().ok()?;
        let thickness = units.size(value);
        let thickness = if thickness < THINNEST {
            units.coord(value)
        } else {
            thickness
        };
        (value.is_finite() && thickness > 0).then_some(thickness)
    };
    read(&format!("{sdir}/attrlist")).or_else(|| read("misc/attrlist"))
}
