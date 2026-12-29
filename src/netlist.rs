//! Gives the copper artwork of a Gerber set the nets of an IPC-D-356 netlist.
//!
//! Gerber artwork has no connectivity, and only X2 files carry net names. A netlist names the
//! net at each pad and via position, so the reader:
//!
//! 1. Checks that each netlist lines up with the artwork (pad and via positions against flash
//!    centres and drill holes). When it does not, it looks for the shift, and a mirror in X or
//!    Y, that makes them line up, and says so.
//! 2. Rasterises each positive copper layer, in file order (clear items erase), at a pitch fine
//!    enough for usual clearances, and joins items that overlap or touch into islands.
//! 3. Joins islands on different layers through plated holes.
//! 4. Seeds the islands with the net at each test point (on its access side, or on every layer
//!    of a plated hole, there with the reach of the hole itself), at each vertex of a conductor record, and with the X2 net of
//!    items that already have one.
//! 5. Gives each copper item without a net the net of its island, when the island has one net.
//!    An island with more than one net is reported as a short and left without a net; a net
//!    found on islands that nothing joins is reported as open.
//!
//! Negative planes are left as they are: their items are removed copper.
//!
//! [`check`] returns what it found as a [`NetlistReport`]; the diagnostics are sentences about it.

use std::cell::Cell;
use std::collections::{BTreeSet, HashMap, HashSet};

use ecad_model::board::{self, Board, Graphic, NetId, NetInterner};
use ecad_model::geometry::{BBox, Contour, Coord, PathSegment, Shape};
use ecad_model::layer::{Layer, LayerSpan, Side};
use ecad_model::{Diagnostic, Point, outline};

use crate::ipc356::{Netlist, TestPoint};
#[cfg(feature = "serde")]
use serde::{Deserialize, Serialize};

/// The most pixels one copper layer is rasterised into (64 MiB of owners).
const MAX_PIXELS: f64 = 16.0e6;
/// The finest pitch used, in nanometres.
const MIN_PITCH: f64 = 10_000.0;
/// Coarser than this, clearances of about 0.1 mm can close up: say so.
const COARSE_PITCH: f64 = 40_000.0;
/// How far a test point may lie from a flash centre or hole and still match it.
const MATCH_TOLERANCE: Coord = 50_000;

/// How far from a test point copper is looked for, whatever the size its record gives. A larger
/// land has copper at its centre, and a hole's radius is smaller.
const MAX_SEARCH: Coord = 5_000_000;
/// Most pixels looked at around test points and holes on one layer (about 0.2 s). Past it only
/// the pixels next to a point are looked at.
const MAX_SEARCH_PIXELS: usize = 200_000_000;

/// Most work spent on painting the copper of a set, in pixels visited (about 6 s, and far more
/// than real artwork needs, whose objects hardly overlap).
pub(crate) const MAX_PAINT: f64 = 4.0e9;
/// What the outline of one stroke segment costs, in pixels.
const STROKE_COST: f64 = 1_000.0;
/// What one object costs whatever its size, in pixels.
const OBJECT_COST: f64 = 300.0;
/// What one edge costs on each pixel row it crosses, in pixels.
const EDGE_COST: f64 = 8.0;
/// The coarsest pitch that [`MAX_PAINT`] may lead to. Coarser than this, separate pads run
/// together and the layer is left out instead.
const MAX_RAISED_PITCH: f64 = 200_000.0;
/// Most parts of copper objects remembered for a set (16 bytes each): each object counts once for
/// each island it is on.
const MAX_PARTS: usize = 10_000_000;

/// Most examples a message gives.
const MAX_EXAMPLES: usize = 5;
/// Most nets of one example.
const MAX_EXAMPLE_NETS: usize = 4;

/// How many different pads or holes must agree before a netlist is shifted. Any one or two
/// points can be laid on some pads.
const MIN_AGREEING: usize = 3;
/// The same for a mirrored netlist, which has more ways to fit by chance.
const MIN_AGREEING_MIRRORED: usize = 4;
/// Most artwork positions kept for one 0.1 mm cell of a [`PointSet`]. Only stacked copies have
/// more.
const MAX_PER_CELL: usize = 64;
/// Artwork positions tried for the shift of one netlist, and the number of netlists that may
/// try so many. With more netlists each tries fewer.
const MAX_ANCHORS: usize = 50_000;
const FULL_SEARCHES: usize = 8;

/// A place where a netlist names a net.
struct Seed<'a> {
    layer: Layer,
    at: Point,
    /// Copper this near belongs to the point.
    near: Coord,
    /// Copper this near is used when the point has none within `near` on any layer.
    far: Coord,
    net: &'a str,
}

/// A plated hole.
struct Plated {
    at: Point,
    radius: Coord,
    span: LayerSpan,
}

/// Whether a record names copper. A tooling hole does not. An unplated hole does when it has a
/// land, which then has a net of its own; the hole joins no layers.
pub(crate) fn electrical(p: &TestPoint) -> bool {
    p.kind % 100 != 67
        && p.hole
            .is_none_or(|h| h.plated != Some(false) || p.size.0.max(p.size.1) > h.diameter)
}

fn unplated(p: &TestPoint) -> bool {
    p.hole.is_some_and(|h| h.plated == Some(false))
}

/// The copper and holes that test points are laid on.
struct Stack<'b> {
    count: u8,
    positive: &'b [Layer],
    holes: &'b [Plated],
    hole_set: PointSet,
}

impl Stack<'_> {
    /// Adds the seeds of one test point that lies at `at` on the board. `physical_access` says that
    /// the netlist counts layers through the stack.
    fn seed_point<'a>(
        &self,
        p: &TestPoint,
        net: &'a str,
        at: Point,
        physical_access: bool,
        seeds: &mut Vec<Seed<'a>>,
    ) {
        let count = self.count;
        // A round land is written with Y size 0 (KiCad's rule), so the X size is its diameter.
        let (sx, sy) = p.size;
        let land = if sy == 0 { sx } else { sx.min(sy) }.max(0) / 2;
        let mut add = |layer, near, far| {
            seeds.push(Seed {
                layer,
                at,
                near,
                far,
                net,
            });
        };
        let hole = p.hole.map_or(0, |h| h.diameter.max(0) / 2);
        let ends = [Layer::TOP_COPPER, Layer::BOTTOM_COPPER];
        if unplated(p) && p.access.is_none_or(|a| a == 0) {
            // The land may be on one side only, so the other must not reach for copper around it.
            for layer in ends {
                add(layer, hole, land.max(hole));
            }
            return;
        }
        // Layers the access code can mean.
        let access: Vec<Layer> = match p.access {
            None | Some(0 | 1) => vec![Layer::TOP_COPPER],
            // Some writers use 2 for the back of any stack.
            Some(2) if !physical_access => {
                let mut layers = vec![Layer::BOTTOM_COPPER];
                if p.kind % 100 != 27 && !unplated(p) && count > 2 {
                    layers.push(crate::copper_number(2, count));
                }
                layers
            }
            Some(n) if n <= count => vec![crate::copper_number(n, count)],
            Some(_) => Vec::new(),
        };
        if unplated(p) || p.hole.is_none() && p.kind % 100 == 27 {
            for layer in access {
                add(layer, land, land);
            }
            return;
        }
        // A plated hole. On the layers inside the board it can touch copper with its wall only: its
        // land may have been left out there, and the copper around it is then another net's.
        let mut here: Vec<&Plated> = self.hole_set.within(at).map(|k| &self.holes[k]).collect();
        let hole = if hole > 0 {
            hole
        } else {
            here.iter().map(|h| h.radius).max().unwrap_or(0)
        };
        let spans: Vec<LayerSpan> = if let Some((from, to)) = p.span {
            if from > count {
                return;
            }
            vec![LayerSpan {
                from: crate::copper_number(from, count),
                to: crate::copper_number(to, count),
            }]
        } else if p.is_through() {
            vec![LayerSpan::THROUGH]
        } else {
            // The access code says where a probe can touch. The drilled hole says where it goes.
            here.retain(|h| access.iter().any(|&l| h.span.contains(l)));
            here.iter().map(|h| h.span).collect()
        };
        if spans.is_empty() {
            for &layer in &access {
                let end = ends.contains(&layer) || access.len() == 1;
                add(layer, hole, if end { land.max(hole) } else { hole });
            }
            return;
        }
        for &layer in self.positive {
            if spans.iter().any(|s| s.contains(layer)) {
                let end = spans.iter().any(|s| s.from == layer || s.to == layer);
                add(layer, hole, if end { land.max(hole) } else { hole });
            }
        }
    }
}

/// How the copper of a set compares with its IPC-D-356 netlists. The diagnostics
/// `gerber.netlist.*` say the same with a few examples; everything is here.
///
/// Nets are indices into [`Board::nets`], places are on the board.
#[derive(Debug, Clone, PartialEq, Default)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
#[cfg_attr(feature = "serde", serde(default))]
#[non_exhaustive]
pub struct NetlistReport {
    /// The netlists, in the order of the files.
    pub netlists: Vec<CheckedNetlist>,
    /// Joined copper that has more than one net.
    pub shorts: Vec<Short>,
    /// Nets on copper that nothing joins, by net. Not looked for, and so empty, on a board with
    /// negative planes, whose copper is not followed.
    pub opens: Vec<Open>,
    /// Copper objects that clearances cut into parts on different nets, by graphic.
    pub split: Vec<SplitObject>,
    /// Points with a net that are on no copper. For the netlist of an ODB++ job, those on no land.
    pub unplaced: Vec<NetlistPoint>,
    /// What the check could not decide or did not look at. `None` in a report that an older version of this crate stored.
    pub coverage: Option<CheckCoverage>,
}

/// What the check of a [`NetlistReport`] leaves open.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
#[cfg_attr(feature = "serde", serde(default))]
#[non_exhaustive]
pub struct CheckCoverage {
    /// Points with a net on copper that also has another one, or on several pieces of copper that nothing joins.
    pub ambiguous: Vec<NetlistPoint>,
    /// Points with a net on copper that has only another one, or none. Only in an ODB++ job, whose copper has the nets of
    /// `eda/data`: the copper of a Gerber set takes its nets from the points.
    pub mismatched: Vec<NetlistPoint>,
    /// The nets that are in no short, but may be in one that was not looked for, in alphabetical order.
    pub unchecked_shorts: Vec<String>,
    /// The nets that are not open, but may be so unnoticed, in alphabetical order.
    pub unchecked_opens: Vec<String>,
}

/// What a netlist was read from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
#[cfg_attr(feature = "serde", serde(rename_all = "snake_case"))]
#[non_exhaustive]
pub enum NetlistFormat {
    /// An IPC-D-356 file.
    #[default]
    Ipc356,
    /// The netlist of a step of an ODB++ job. It names no pins.
    OdbPlusPlus,
}

/// A netlist of a [`NetlistReport`].
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
#[non_exhaustive]
pub struct CheckedNetlist {
    /// The name of its file, as the caller gave it.
    pub name: String,
    /// What it was read from.
    #[cfg_attr(feature = "serde", serde(default))]
    pub format: NetlistFormat,
    /// Its records, at the positions of the file. The names of nets are those of
    /// [`Board::nets`]: a name that the file has shortened is the full one.
    pub netlist: Netlist,
    /// Where it lies on the board.
    pub placement: Placement,
}

/// How the coordinates of a netlist become those of the board: mirrored first, then shifted.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
#[cfg_attr(feature = "serde", serde(default))]
#[non_exhaustive]
pub struct Placement {
    /// X changes its sign.
    pub mirror_x: bool,
    /// Y changes its sign.
    pub mirror_y: bool,
    /// Added after that.
    pub shift: Point,
    /// The share of the points looked at that are on a pad or hole, from 0 to 1. Below one half
    /// the netlist fits nowhere and lies as its file has it. `None` when there was nothing to
    /// compare.
    pub matched: Option<f64>,
    /// How far the pads and holes still are from the points looked at, the median in X and in Y. `None` when none is at a
    /// pad or hole.
    pub residual: Option<Point>,
}

impl Placement {
    /// A position of the netlist on the board.
    pub fn apply(&self, p: Point) -> Point {
        let x = if self.mirror_x { -p.x } else { p.x };
        let y = if self.mirror_y { -p.y } else { p.y };
        Point::new(x + self.shift.x, y + self.shift.y)
    }
}

/// A place where copper is known to have a net: a point of a netlist, or an object of a file that
/// names its nets.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
#[non_exhaustive]
pub struct NetPlace {
    /// The net.
    pub net: NetId,
    /// The copper layer.
    pub layer: Layer,
    /// The position on the board.
    pub at: Point,
}

impl NetPlace {
    fn key(&self) -> (NetId, Layer, Coord, Coord) {
        (self.net, self.layer, self.at.x, self.at.y)
    }
}

/// Joined copper that has more than one net.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
#[non_exhaustive]
pub struct Short {
    /// One place for each net on the copper, by net.
    pub places: Vec<NetPlace>,
}

/// A net on copper that nothing joins.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
#[non_exhaustive]
pub struct Open {
    /// The net.
    pub net: NetId,
    /// One place on each separate part of its copper.
    pub places: Vec<NetPlace>,
}

/// A copper object whose parts are on different nets, and which therefore has none.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
#[non_exhaustive]
pub struct SplitObject {
    /// Its index in [`Board::graphics`].
    pub graphic: usize,
    /// The nets of its parts.
    pub nets: Vec<NetId>,
}

/// A point of one of the netlists of a [`NetlistReport`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
#[non_exhaustive]
pub struct NetlistPoint {
    /// Index in [`NetlistReport::netlists`].
    pub netlist: usize,
    /// Index in [`Netlist::points`].
    pub point: usize,
}

impl NetlistPoint {
    pub(crate) fn new(netlist: usize, point: usize) -> Self {
        Self { netlist, point }
    }
}

impl NetlistReport {
    /// The component pins of the netlists: one for each net of a pin, where its first point is.
    /// Vias, which writers call `VIA`, are not pins.
    pub(crate) fn test_points(&self, board: &Board) -> Vec<board::TestPoint> {
        let nets = NetInterner::new(board);
        let count = board.copper_layer_count.max(1);
        let mut seen = HashSet::new();
        let mut pins = Vec::new();
        for file in &self.netlists {
            let physical = has_physical_access(&file.netlist, count);
            for p in &file.netlist.points {
                if p.refdes.is_empty() || p.pin.is_empty() || p.refdes.eq_ignore_ascii_case("VIA") {
                    continue;
                }
                let net = p.net.as_deref().and_then(|name| nets.get(name));
                if !seen.insert((p.refdes.as_str(), p.pin.as_str(), net)) {
                    continue;
                }
                pins.push(board::TestPoint {
                    designator: p.refdes.clone(),
                    pin: p.pin.clone(),
                    net,
                    position: file.placement.apply(p.position),
                    side: access_side(p, physical, count),
                });
            }
        }
        pins
    }
}

/// The one side of a board with `count` copper layers from which a point can be touched. `physical` is
/// [`has_physical_access`] of its netlist.
pub(crate) fn access_side(p: &TestPoint, physical: bool, count: u8) -> Option<Side> {
    match p.access {
        Some(1) => Some(Side::Top),
        Some(2) if !physical => Some(Side::Bottom),
        Some(n) if n == count => Some(Side::Bottom),
        _ => None,
    }
}

/// Whether a netlist counts layers through the stack. Some writers use A02 for the back
/// regardless of stack size. Only in-range surface accesses establish physical numbering: a
/// buried via or tooling hole is not evidence about SMD numbering.
pub(crate) fn has_physical_access(netlist: &Netlist, count: u8) -> bool {
    netlist.points.iter().any(|p| {
        p.kind % 100 == 27 && !unplated(p) && p.access.is_some_and(|a| a > 2 && a <= count)
    })
}

/// Assigns the nets of `netlists` to the copper graphics of `board`, adds the netlist's
/// diagnostics and returns all that they are about; `None` without a netlist. `paint` is the most
/// pixels to visit, up to [`MAX_PAINT`].
pub(crate) fn check(
    board: &mut Board,
    netlists: Vec<(&str, Netlist)>,
    kicad: bool,
    paint: f64,
    diagnostics: &mut Vec<Diagnostic>,
) -> Option<NetlistReport> {
    if netlists.is_empty() {
        return None;
    }
    let mut report = NetlistReport::default();
    let file = netlists
        .iter()
        .map(|(n, _)| *n)
        .collect::<Vec<_>>()
        .join(", ");
    if netlists.len() > 1 {
        let note = Diagnostic::warning(
            "gerber.netlist.several",
            format!("{file}: more than one netlist; all are used"),
        );
        let note = netlists
            .iter()
            .fold(note, |note, (name, _)| note.about(*name));
        diagnostics.push(note);
    }
    let count = board.copper_layer_count.max(1);
    // Plated holes join the layers they cross.
    let holes: Vec<Plated> = board
        .holes
        .iter()
        // A plated slot also connects the lands at its centre.
        .filter(|h| h.drill.plated)
        .map(|h| Plated {
            at: h.position,
            radius: h.drill.diameter / 2,
            span: h.span.unwrap_or(LayerSpan::THROUGH),
        })
        .collect();

    // 1. Alignment, of each file by itself.
    let anchors = anchors(board);
    let anchor_set = PointSet::new(anchors.iter().copied());
    let tried = (MAX_ANCHORS * FULL_SEARCHES / netlists.len().max(FULL_SEARCHES)).max(1);
    let placements: Vec<Placement> = netlists
        .iter()
        .map(|(name, n)| {
            let points: Vec<&TestPoint> = n.points.iter().filter(|p| electrical(p)).collect();
            let placed = align(&anchors, &anchor_set, tried, &points, name, diagnostics);
            let sampled = sampled(&points).map(|p| anchor_set.nearest_offset(placed.apply(p)));
            Placement {
                residual: median(sampled.flatten()),
                ..placed
            }
        })
        .collect();

    let mut seeds: Vec<Seed<'_>> = Vec::new();
    let positive: Vec<Layer> = copper_layers(board);
    let stack = Stack {
        count,
        positive: &positive,
        holes: &holes,
        hole_set: PointSet::new(holes.iter().map(|h| h.at)),
    };
    // Each point with its seeds.
    let mut ranges = Vec::new();
    for (file, ((_, netlist), placement)) in netlists.iter().zip(&placements).enumerate() {
        let physical_access = has_physical_access(netlist, count);
        for (k, p) in netlist.points.iter().enumerate() {
            let Some(net) = p.net.as_deref().filter(|_| electrical(p)) else {
                continue;
            };
            let at = placement.apply(p.position);
            let first = seeds.len();
            stack.seed_point(p, net, at, physical_access, &mut seeds);
            let point = NetlistPoint {
                netlist: file,
                point: k,
            };
            ranges.push((point, first..seeds.len()));
        }
    }
    let mut without_layer = 0;
    for ((_, netlist), placement) in netlists.iter().zip(&placements) {
        for c in &netlist.conductors {
            let Some(net) = c.net.as_deref() else {
                continue;
            };
            if c.layer > count {
                continue;
            }
            // Only a board of one layer says which one it is.
            if c.layer == 0 && count > 1 {
                without_layer += 1;
                continue;
            }
            let layer = crate::copper_number(c.layer.max(1), count);
            for path in &c.paths {
                seeds.extend(path.iter().map(|&p| Seed {
                    layer,
                    at: placement.apply(p),
                    near: c.width / 2,
                    far: c.width / 2,
                    net,
                }));
            }
        }
    }
    if without_layer > 0 {
        diagnostics.push(Diagnostic::warning(
            "gerber.netlist.bad-record",
            format!("{file}: {without_layer} conductor record(s) without a layer give no net"),
        ));
    }

    // 2. Rasterise each layer and answer the seed and hole queries on it.
    let mut islands = UnionFind::default();
    // Contiguous entries for each graphic, one per surviving copper island.
    let mut coverage = Vec::new();
    let mut seed_owner: Vec<Option<Found>> = vec![None; seeds.len()];
    let mut hole_owners = vec![None; holes.len()];
    // Copper that is not followed: negative planes, and layers that are left out or have no file.
    let is_listed = |l: &Layer| board.layers.iter().any(|i| i.layer == *l);
    let mut unfollowed: Vec<Layer> = board.copper_layers();
    unfollowed.retain(|l| !positive.contains(l));
    unfollowed.retain(|l| board.negative_planes.contains(l) || !is_listed(l));
    let pitches = pitches(board, &positive, paint);
    let base = pitch(board, &positive);
    let used = || pitches.iter().flatten().copied();
    let pitch = used().fold(MIN_PITCH, f64::max);
    if pitch > COARSE_PITCH {
        diagnostics.push(Diagnostic::info(
            "gerber.netlist.coarse",
            format!(
                "{file}: copper is compared at a {:.0} µm grid; gaps narrower than that may \
                 join nets",
                pitch / 1000.0
            ),
        ));
    }
    let raised = used().filter(|&p| p > base).count();
    if raised > 0 {
        diagnostics.push(Diagnostic::info(
            "gerber.netlist.limit",
            format!(
                "{file}: {raised} copper layer(s) have so many large overlapping objects that \
                 they are compared at a grid of up to {:.0} µm",
                pitch / 1000.0
            ),
        ));
    }
    let skipped = pitches.iter().filter(|p| p.is_none()).count();
    if skipped > 0 {
        diagnostics.push(Diagnostic::warning(
            "gerber.netlist.limit",
            format!(
                "{file}: {skipped} copper layer(s) have too many overlapping objects to compare \
                 and get no nets"
            ),
        ));
    }
    let mut parts_limited = false;
    let mut search_limited = false;
    for (&layer, &pitch) in positive.iter().zip(&pitches) {
        if pitch.is_none() {
            unfollowed.push(layer);
        }
        let Some(grid) = pitch.and_then(|p| Grid::paint(board, layer, p, &mut islands)) else {
            continue;
        };
        for (k, s) in seeds.iter().enumerate() {
            if s.layer == layer {
                seed_owner[k] = grid.find(s.at, s.near, s.far);
            }
        }
        // 3. Join each plated hole to its first contact as we go, without
        // retaining a list of all contacts on all layers.
        for (k, h) in holes.iter().enumerate() {
            if h.span.contains(layer)
                && let Some(o) = grid.owner_near(h.at, h.radius)
            {
                if let Some(first) = hole_owners[k] {
                    islands.union(first, o);
                } else {
                    hole_owners[k] = Some(o);
                }
            }
        }
        search_limited |= grid.search_left.get() == 0;
        parts_limited |= !grid.record_coverage(board, layer, &mut islands, &mut coverage);
    }
    // Copper that a point only comes near counts when the point has none of its own.
    let seed_owner: Vec<Option<usize>> = {
        for (_, range) in &ranges {
            let found = &mut seed_owner[range.start..range.end];
            if found.iter().flatten().any(|o| o.near) {
                for o in found {
                    *o = o.filter(|o| o.near);
                }
            }
        }
        seed_owner.iter().map(|o| o.map(|o| o.island)).collect()
    };
    if parts_limited {
        diagnostics.push(Diagnostic::warning(
            "gerber.netlist.limit",
            format!(
                "{file}: the copper is cut into too many pieces to follow; some objects get no \
                 net"
            ),
        ));
    }
    if search_limited {
        diagnostics.push(Diagnostic::info(
            "gerber.netlist.limit",
            format!(
                "{file}: too many points are away from copper to search around each; some are \
                 only matched to copper they touch"
            ),
        ));
    }

    // 4. Seeds per island.
    let mut nets_of: IslandNets = HashMap::new();
    for &(i, island) in &coverage {
        let g = &board.graphics[i];
        if let Some(net) = g.net {
            let place = NetPlace {
                net,
                layer: g.layer,
                at: point_of(&g.shape),
            };
            add_net(&mut nets_of, islands.find(island), place);
        }
    }
    let placed: Vec<_> = seeds
        .iter()
        .zip(&seed_owner)
        .filter_map(|(s, &owner)| Some((islands.find(owner?), s)))
        .collect();
    let mut interner = NetInterner::new(board);
    let aliases = if kicad && !nets_of.is_empty() {
        kicad_aliases(board, &placed, &nets_of, &interner)
    } else {
        HashMap::new()
    };
    // List every IPC net, including unplaced ones, but don't duplicate X2 nets
    // under the abbreviated names written to the IPC file.
    for (_, n) in &netlists {
        for name in n.nets() {
            if !aliases.contains_key(name) {
                interner.intern(board, name);
            }
        }
    }
    for (root, seed) in placed {
        if let Some(net) = aliases
            .get(seed.net)
            .copied()
            .or_else(|| interner.get(seed.net))
        {
            let place = NetPlace {
                net,
                layer: seed.layer,
                at: seed.at,
            };
            add_net(&mut nets_of, root, place);
        }
    }
    let mut coverage_of = NetCoverage::default();
    for (hole, owner) in holes.iter().zip(&hole_owners) {
        if unfollowed.iter().any(|&l| hole.span.contains(l)) {
            coverage_of.partial.extend(owner.map(|o| islands.find(o)));
        }
    }
    for (seed, owner) in seeds.iter().zip(&seed_owner) {
        if let Some(owner) = owner {
            let roots = coverage_of.roots.entry(seed.net).or_default();
            roots.insert(islands.find(*owner));
        }
    }
    let mut ambiguous = Vec::new();
    for (point, range) in &ranges {
        let owners = seed_owner[range.start..range.end].iter().flatten();
        let roots: BTreeSet<usize> = owners.map(|&o| islands.find(o)).collect();
        let record = &netlists[point.netlist].1.points[point.point];
        if roots.is_empty() {
            coverage_of.lost.extend(record.net.as_deref());
        }
        let is_shared = |root| nets_of.get(root).is_some_and(|nets| nets.len() > 1);
        // An unplated hole may have a land of the net on each side.
        if roots.iter().any(is_shared) || roots.len() > 1 && !unplated(record) {
            ambiguous.push(*point);
        }
    }
    report.unplaced = ranges
        .iter()
        .filter(|(_, range)| {
            seed_owner[range.start..range.end]
                .iter()
                .all(Option::is_none)
        })
        .map(|(point, _)| *point)
        .collect();
    if !report.unplaced.is_empty() {
        diagnostics.push(
            Diagnostic::warning(
                "gerber.netlist.unplaced",
                format!(
                    "{file}: {} of {} netlist points are not on copper",
                    report.unplaced.len(),
                    ranges.len()
                ),
            )
            .times(crate::counted(report.unplaced.len())),
        );
    }

    // 5. Assign. The islands come in hash order: sort them for the same report on every read.
    report.shorts = nets_of
        .values()
        .filter(|places| places.len() > 1)
        .map(|places| {
            let mut places = places.clone();
            places.sort_unstable_by_key(NetPlace::key);
            Short { places }
        })
        .collect();
    report.shorts.sort_unstable_by(|a, b| {
        let keys = |s: &Short| s.places.iter().map(NetPlace::key).collect::<Vec<_>>();
        keys(a).cmp(&keys(b))
    });
    // Whether more than one object is on an island.
    let mut shared: HashMap<usize, (usize, bool)> = HashMap::new();
    for &(i, island) in &coverage {
        let seen = shared.entry(islands.find(island)).or_insert((i, false));
        seen.1 |= seen.0 != i;
    }
    // Objects with a part that no point names.
    let (mut guessed, mut unsure) = (0, 0);
    for parts in coverage.chunk_by(|a, b| a.0 == b.0) {
        let g = &mut board.graphics[parts[0].0];
        if g.net.is_some() {
            continue;
        }
        // A clearance can cut a single drawing in two. The model has one net
        // per graphic, so only assign it when all named parts agree.
        let mut nets: Vec<NetId> = Vec::new();
        let (mut shorted, mut unnamed) = (false, false);
        for &(_, island) in parts {
            let root = islands.find(island);
            match nets_of.get(&root).map(Vec::as_slice) {
                Some([place]) => nets.push(place.net),
                Some(_) => shorted = true,
                // A speck that is left of this object alone, such as the inside of a clear
                // letter, says nothing. Other copper on it may be of any net.
                None => unnamed |= shared.get(&root).is_some_and(|s| s.1),
            }
        }
        nets.sort_unstable();
        nets.dedup();
        let Some(&net) = nets.first() else { continue };
        if nets.len() > 1 {
            report.split.push(SplitObject {
                graphic: parts[0].0,
                nets,
            });
        } else if shorted {
            // Reported as a short.
        } else if unnamed && !g.filled {
            unsure += 1;
        } else {
            guessed += usize::from(unnamed);
            g.net = Some(net);
        }
    }
    report.split.sort_unstable_by_key(|s| s.graphic);
    if !report.split.is_empty() {
        let mut nets: Vec<&[NetId]> = report.split.iter().map(|s| s.nets.as_slice()).collect();
        nets.sort_unstable();
        nets.dedup();
        let examples = nets
            .into_iter()
            .map(|nets| net_names(board, nets.iter().copied(), " | "));
        let named = report.split.iter().flat_map(|s| s.nets.iter().copied());
        diagnostics.push(about_nets(
            board,
            named,
            Diagnostic::warning(
                "gerber.netlist.split",
                format!(
                    "{file}: {} copper object(s) are cut into parts on different nets and are \
                     left without a net: {}",
                    report.split.len(),
                    first_names(examples.collect()).join("; ")
                ),
            )
            .times(crate::counted(report.split.len())),
        ));
    }
    if guessed + unsure > 0 {
        diagnostics.push(Diagnostic::info(
            "gerber.netlist.split",
            format!(
                "{file}: {} copper object(s) have a part with other copper that no point names; \
                 {guessed} area(s) keep the net of the other parts, {unsure} line(s) get none",
                guessed + unsure
            ),
        ));
    }
    if let Some(short) = report.shorts.first() {
        let examples = report
            .shorts
            .iter()
            .map(|s| net_names(board, s.places.iter().map(|p| p.net), " + "));
        let places = report.shorts.iter().flat_map(|s| &s.places);
        diagnostics.push(about_nets(
            board,
            places.map(|p| p.net),
            Diagnostic::warning(
                "gerber.netlist.short",
                format!(
                    "{file}: {} copper island(s) touch more than one net and are left without a \
                     net: {}",
                    report.shorts.len(),
                    first_names(examples.collect()).join("; ")
                ),
            )
            .at(short.places[0].at)
            .times(crate::counted(report.shorts.len())),
        ));
    }
    if board.negative_planes.is_empty() {
        let mut parts: HashMap<NetId, Vec<NetPlace>> = HashMap::new();
        for place in nets_of.values().flatten() {
            parts.entry(place.net).or_default().push(*place);
        }
        report.opens = parts
            .into_iter()
            .filter(|(_, places)| places.len() > 1)
            .map(|(net, mut places)| {
                places.sort_unstable_by_key(NetPlace::key);
                Open { net, places }
            })
            .collect();
        report.opens.sort_unstable_by_key(|o| o.net);
        if !report.opens.is_empty() {
            let open = &report.opens;
            let names = open.iter().map(|o| board.nets[o.net].name.clone());
            let mut list = first_names(names.collect()).join(", ");
            let more = open.len().saturating_sub(MAX_EXAMPLES);
            if more > 0 {
                list = format!("{list} and {more} more");
            }
            diagnostics.push(about_nets(
                board,
                open.iter().map(|o| o.net),
                Diagnostic::info(
                    "gerber.netlist.open",
                    format!(
                        "{file}: {} net(s) are on copper islands that the artwork does not join: \
                         {list}",
                        open.len()
                    ),
                )
                .times(crate::counted(open.len())),
            ));
        }
    } else {
        diagnostics.push(Diagnostic::info(
            "gerber.netlist.negative-planes",
            format!(
                "{file}: negative plane layers get no nets; their copper is the plane minus \
                 the drawn items"
            ),
        ));
    }
    outline_from_netlist(board, &netlists, &placements, &file, diagnostics);
    let of_net = |name: &str| aliases.get(name).copied().or_else(|| interner.get(name));
    let names = |failed: &BTreeSet<NetId>, all: bool| -> Vec<String> {
        let nets = netlists.iter().flat_map(|(_, n)| n.nets());
        let open = nets.filter(|net| all || !coverage_of.is_whole(net));
        let open = open.filter_map(of_net).filter(|id| !failed.contains(id));
        let names: BTreeSet<&str> = open.map(|id| board.nets[id].name.as_str()).collect();
        names.into_iter().map(str::to_owned).collect()
    };
    let places = report.shorts.iter().flat_map(|s| &s.places);
    let shorted: BTreeSet<NetId> = places.map(|p| p.net).collect();
    let opened: BTreeSet<NetId> = report.opens.iter().map(|o| o.net).collect();
    report.coverage = Some(CheckCoverage {
        ambiguous,
        mismatched: Vec::new(),
        unchecked_shorts: names(&shorted, false),
        unchecked_opens: names(&opened, !board.negative_planes.is_empty()),
    });
    let full_names: HashMap<String, &str> = aliases
        .into_iter()
        .map(|(short, id)| (short.to_owned(), board.nets[id].name.as_str()))
        .collect();
    report.netlists = netlists
        .into_iter()
        .zip(placements)
        .map(|((name, mut netlist), placement)| {
            let points = netlist.points.iter_mut().map(|p| &mut p.net);
            let conductors = netlist.conductors.iter_mut().map(|c| &mut c.net);
            for net in points.chain(conductors).flatten() {
                if let Some(&full) = full_names.get(net) {
                    full.clone_into(net);
                }
            }
            CheckedNetlist {
                name: name.to_owned(),
                format: NetlistFormat::Ipc356,
                netlist,
                placement,
            }
        })
        .collect();
    Some(report)
}

/// How much of the copper of each net of the netlists was followed.
#[derive(Default)]
struct NetCoverage<'a> {
    /// The islands that the points of a net are on, by its name in the netlist.
    roots: HashMap<&'a str, BTreeSet<usize>>,
    /// Islands with a plated hole that goes through copper which is not followed.
    partial: HashSet<usize>,
    /// Nets with a point on no copper.
    lost: HashSet<&'a str>,
}

impl NetCoverage<'_> {
    /// Whether all points of a net are on copper that is followed as far as it goes.
    fn is_whole(&self, net: &str) -> bool {
        let is_followed = |roots: &BTreeSet<usize>| !roots.iter().any(|r| self.partial.contains(r));
        !self.lost.contains(net) && self.roots.get(net).is_some_and(is_followed)
    }
}

/// The nets of each island, with the first place that names each.
type IslandNets = HashMap<usize, Vec<NetPlace>>;

fn add_net(nets: &mut IslandNets, root: usize, place: NetPlace) {
    let places = nets.entry(root).or_default();
    if !places.iter().any(|p| p.net == place.net) {
        places.push(place);
    }
}

/// A point of the copper that a shape draws.
fn point_of(shape: &Shape) -> Point {
    match shape {
        Shape::Line { start, .. } => *start,
        Shape::Polyline { points } => points.first().copied().unwrap_or_default(),
        Shape::Polygon(p) => p.outline.start,
        Shape::Arc {
            center,
            radius,
            start_angle,
            ..
        } => {
            let angle = start_angle.to_radians();
            let radius = *radius as f64;
            *center + Point::from_f64(radius * angle.cos(), radius * angle.sin())
        }
        other => other.bbox().center(),
    }
}

/// Names all the nets that a note is about, each once.
fn about_nets(board: &Board, nets: impl Iterator<Item = NetId>, note: Diagnostic) -> Diagnostic {
    let nets: BTreeSet<NetId> = nets.collect();
    nets.into_iter()
        .fold(note, |note, net| note.about(&board.nets[net].name))
}

/// The names of the nets of one example, in alphabetical order.
fn net_names(board: &Board, nets: impl Iterator<Item = NetId>, separator: &str) -> String {
    let mut names: Vec<&str> = nets.map(|n| board.nets[n].name.as_str()).collect();
    names.sort_unstable();
    let more = names.len().saturating_sub(MAX_EXAMPLE_NETS);
    names.truncate(MAX_EXAMPLE_NETS);
    let text = names.join(separator);
    if more > 0 {
        format!("{text}{separator}{more} more")
    } else {
        text
    }
}

/// The first examples in alphabetical order.
fn first_names(mut examples: Vec<String>) -> Vec<String> {
    examples.sort_unstable();
    examples.truncate(MAX_EXAMPLES);
    examples
}

/// KiCad 10 uppercases names and keeps the last 14 bytes. On collisions it
/// uses the last ten plus `#1`, `#2`, etc. KiCad 11 can also truncate an `NNAME`
/// value to its last 58 bytes. Only reconcile names backed by a one-to-one
/// pairing on the actual copper. An exact name always keeps its identity.
fn kicad_aliases<'a>(
    board: &Board,
    placed: &[(usize, &Seed<'a>)],
    x2: &IslandNets,
    interner: &NetInterner,
) -> HashMap<&'a str, usize> {
    fn record<K: std::hash::Hash + Eq, V: Copy + Eq>(
        map: &mut HashMap<K, Option<V>>,
        key: K,
        value: V,
    ) {
        let slot = map.entry(key).or_insert(Some(value));
        if *slot != Some(value) {
            *slot = None;
        }
    }
    let mut candidates = HashMap::new();
    let mut reverse = HashMap::new();
    for &(root, seed) in placed {
        if let Some(places) = x2.get(&root) {
            for place in places {
                record(&mut candidates, seed.net, place.net);
                record(&mut reverse, place.net, seed.net);
            }
        }
    }
    candidates
        .into_iter()
        .filter_map(|(name, id)| {
            let id = id?;
            if reverse[&id] != Some(name) || interner.get(name).is_some() {
                return None;
            }
            let full = &board.nets[id].name;
            let upper = full.to_ascii_uppercase();
            let alias = upper == name
                || name.len() == 14 && upper.ends_with(name)
                || name.len() == 58 && full.ends_with(name)
                || name.rsplit_once('#').is_some_and(|(tail, number)| {
                    tail.len() == 10
                        && !number.starts_with('0')
                        && number.bytes().all(|b| b.is_ascii_digit())
                        && number.parse::<u32>().is_ok()
                        && upper.ends_with(tail)
                });
            alias.then_some((name, id))
        })
        .collect()
}

/// Positive copper layers that have artwork, top to bottom.
fn copper_layers(board: &Board) -> Vec<Layer> {
    let mut layers: Vec<Layer> = board
        .graphics
        .iter()
        .map(|g| g.layer)
        .filter(|l| l.is_copper() && !board.negative_planes.contains(l))
        .collect();
    layers.sort_unstable_by_key(|l| match l {
        Layer::Copper(n) => *n,
        _ => 0,
    });
    layers.dedup();
    layers
}

/// The raster pitch: fine, but with at most [`MAX_PIXELS`] on the largest layer.
fn pitch(board: &Board, layers: &[Layer]) -> f64 {
    let mut pitch = MIN_PITCH;
    for &l in layers {
        let b = layer_bbox(board, l);
        if !b.is_empty() {
            // Each axis needs two margin pixels on each side, one endpoint
            // and at most one more pixel from rounding. Include all six even
            // on long, narrow layers where margins dominate the area.
            // Solve (w / p + 6) * (h / p + 6) <= MAX_PIXELS for p.
            let (w, h) = (b.width() as f64, b.height() as f64);
            let a = MAX_PIXELS - 36.0;
            let b = 3.0 * (w + h);
            pitch = pitch.max((b + (b * b + a * w * h).sqrt()) / a);
        }
    }
    pitch
}

/// The pitch of each layer: the common one, or a coarser one where painting all would pass
/// `paint`. `None` for a layer that cannot be painted within it.
fn pitches(board: &Board, layers: &[Layer], paint: f64) -> Vec<Option<f64>> {
    let base = pitch(board, layers);
    let work: Vec<Work> = layers.iter().map(|&l| Work::of(board, l)).collect();
    // Layers that need little leave their share to the others.
    let mut order: Vec<(f64, usize)> = work.iter().map(|w| w.at(base)).zip(0..).collect();
    order.sort_unstable_by(|a, b| a.0.total_cmp(&b.0));
    let mut out = vec![None; layers.len()];
    let mut left = paint;
    for (done, &(cost, k)) in order.iter().enumerate() {
        let share = left / (order.len() - done) as f64;
        out[k] = if cost <= share {
            Some(base)
        } else {
            work[k].pitch_within(share, base)
        };
        left -= out[k].map_or(0.0, |p| work[k].at(p));
    }
    out
}

/// An estimate of the pixels that painting a layer visits, as a function of the pitch.
#[derive(Debug, Default)]
struct Work {
    /// Square nanometres covered, overlaps counted each time.
    area: f64,
    /// Nanometres of edges.
    edges: f64,
    /// Chords of the arcs at a pitch of 1, times what each costs.
    arcs: f64,
    /// Chords of the stroked arcs at a pitch of 1, times the area of the round ends.
    arc_ends: f64,
    /// Work that does not depend on the pitch.
    fixed: f64,
}

/// Chords of an arc at a pitch of 1 nm, when it is flattened within a quarter of the pitch. They
/// go down with the square root of the pitch.
fn chords(radius: f64, sweep: f64) -> f64 {
    let sweep = if sweep.is_finite() {
        sweep.abs().to_radians()
    } else {
        0.0
    };
    sweep * (radius.max(0.0) / 2.0).sqrt()
}

impl Work {
    fn of(board: &Board, layer: Layer) -> Self {
        let bounds = layer_bbox(board, layer);
        let mut work = Self::default();
        if bounds.is_empty() {
            return work;
        }
        let graphics = board.graphics.iter().filter(|g| g.layer == layer);
        for g in graphics {
            work.fixed += OBJECT_COST;
            if g.filled {
                work.add_area(&g.shape, &bounds);
            } else if g.stroke.width > 0 {
                work.add_path(&g.shape, g.stroke.width as f64, &bounds);
            }
        }
        work
    }

    fn add_arc(&mut self, radius: f64, sweep: f64, cost: f64) {
        self.arcs += cost * chords(radius, sweep);
        self.fixed += cost;
    }

    fn add_contour(&mut self, c: &Contour, height: f64) {
        let mut from = c.start;
        for s in &c.segments {
            let (to, length) = match *s {
                PathSegment::Line { to } => (to, (to.y - from.y).abs() as f64),
                PathSegment::Arc { center, to, sweep } => {
                    let radius = center.distance(to);
                    self.add_arc(radius, sweep, EDGE_COST);
                    (to, (2.0 * radius).min(radius * sweep.abs().to_radians()))
                }
            };
            self.edges += length.min(height);
            self.fixed += EDGE_COST;
            from = to;
        }
        self.edges += ((c.start.y - from.y).abs() as f64).min(height);
    }

    fn add_area(&mut self, shape: &Shape, bounds: &BBox) {
        let b = shape.bbox();
        let side = |a: Coord, b: Coord| (b - a).max(0) as f64;
        let width = side(b.min.x.max(bounds.min.x), b.max.x.min(bounds.max.x));
        let height = side(b.min.y.max(bounds.min.y), b.max.y.min(bounds.max.y));
        self.area += width * height;
        match shape {
            Shape::Polygon(p) => {
                for c in std::iter::once(&p.outline).chain(&p.holes) {
                    self.add_contour(c, height);
                }
            }
            Shape::Circle { radius, .. } => {
                self.add_arc(*radius as f64, 360.0, EDGE_COST);
                self.edges += 2.0 * height;
            }
            _ => self.edges += 2.0 * height,
        }
    }

    fn add_path(&mut self, shape: &Shape, width: f64, bounds: &BBox) {
        let (w, h) = (bounds.width() as f64, bounds.height() as f64);
        // A segment covers its length and its two round ends, and is at least 1.5 pixels wide.
        let mut stroke = |length: f64| {
            self.area += (width * (length + width)).min(w * h);
            self.edges += (1.5 / EDGE_COST * (length + 2.0 * width) + 2.0 * (length + width))
                .min(2.0 * (w + h));
        };
        let mut segments = 1.0;
        match shape {
            Shape::Line { start, end } => stroke(start.distance(*end)),
            Shape::Polyline { points } => {
                segments = points.len() as f64;
                for p in points.windows(2) {
                    stroke(p[0].distance(p[1]));
                }
            }
            Shape::Polygon(p) => {
                segments = p.outline.segments.len() as f64 + 1.0;
                let mut from = p.outline.start;
                for s in &p.outline.segments {
                    match *s {
                        PathSegment::Line { to } => {
                            stroke(from.distance(to));
                            from = to;
                        }
                        PathSegment::Arc { to, .. } => from = to,
                    }
                }
                for s in &p.outline.segments {
                    if let PathSegment::Arc { center, to, sweep } = *s {
                        self.add_stroked_arc(center.distance(to), sweep, width);
                    }
                }
            }
            Shape::Arc { radius, sweep, .. } => {
                self.add_stroked_arc(*radius as f64, *sweep, width);
            }
            Shape::Circle { radius, .. } => self.add_stroked_arc(*radius as f64, 360.0, width),
            other => {
                let b = other.bbox();
                stroke(b.min.distance(b.max));
            }
        }
        self.fixed += segments * STROKE_COST;
    }

    /// Each chord of a stroked arc is a stroke with two round ends.
    fn add_stroked_arc(&mut self, radius: f64, sweep: f64, width: f64) {
        self.area += width * (radius * sweep.abs().to_radians() + width);
        self.arc_ends += chords(radius, sweep) * width * width;
        self.add_arc(radius, sweep, STROKE_COST);
    }

    fn at(&self, pitch: f64) -> f64 {
        self.area / (pitch * pitch)
            + EDGE_COST * self.edges / pitch
            + (self.arcs + self.arc_ends / (pitch * pitch)) / pitch.sqrt()
            + self.fixed
    }

    /// The pitch above `base` that keeps the work within `most`.
    fn pitch_within(&self, most: f64, base: f64) -> Option<f64> {
        let mut high = base.max(MAX_RAISED_PITCH);
        if self.at(high) > most {
            return None;
        }
        let mut low = base;
        for _ in 0..20 {
            let mid = low.midpoint(high);
            if self.at(mid) > most {
                low = mid;
            } else {
                high = mid;
            }
        }
        Some(high)
    }
}

fn layer_bbox(board: &Board, layer: Layer) -> BBox {
    let mut b = BBox::EMPTY;
    for g in board
        .graphics
        .iter()
        .filter(|g| g.layer == layer && !g.clear && (g.filled || g.stroke.width > 0))
    {
        let mut s = g.shape.bbox();
        if !g.filled && g.stroke.width > 0 {
            let w = g.stroke.width / 2;
            s.min = Point::new(s.min.x - w, s.min.y - w);
            s.max = Point::new(s.max.x + w, s.max.y + w);
        }
        b.union(&s);
    }
    b
}

/// Where netlist points can match the artwork: plated hole centres and the centres of
/// flashed copper (filled circles and small filled polygons).
fn anchors(board: &Board) -> Vec<Point> {
    let holes = board.holes.iter().filter(|h| h.drill.plated);
    holes
        .map(|h| h.position)
        .chain(board.graphics.iter().filter_map(flash_center))
        .collect()
}

/// The centre of a copper graphic that may be a flash.
pub(crate) fn flash_center(g: &Graphic) -> Option<Point> {
    if !g.layer.is_copper() || g.clear || !g.filled {
        return None;
    }
    match &g.shape {
        Shape::Circle { center, .. } => Some(*center),
        Shape::Polygon(p) => {
            let b = p.outline.bbox();
            (b.width() < 10_000_000 && b.height() < 10_000_000).then(|| b.center())
        }
        _ => None,
    }
}

/// Positions with their index, by cell.
pub(crate) struct PointSet {
    cells: HashMap<(i64, i64), Vec<(Point, usize)>>,
}

impl PointSet {
    const CELL: i64 = MATCH_TOLERANCE * 2;

    pub(crate) fn new(points: impl IntoIterator<Item = Point>) -> Self {
        let mut cells: HashMap<(i64, i64), Vec<(Point, usize)>> = HashMap::new();
        for (k, p) in points.into_iter().enumerate() {
            let cell = cells
                .entry((p.x.div_euclid(Self::CELL), p.y.div_euclid(Self::CELL)))
                .or_default();
            if cell.len() < MAX_PER_CELL {
                cell.push((p, k));
            }
        }
        Self { cells }
    }

    /// Offsets and indices of the positions within the tolerance of `p`.
    pub(crate) fn offsets(&self, p: Point) -> impl Iterator<Item = (Point, usize)> {
        let (cx, cy) = (p.x.div_euclid(Self::CELL), p.y.div_euclid(Self::CELL));
        (-1..=1)
            .flat_map(|dx| (-1..=1).map(move |dy| (dx, dy)))
            .filter_map(move |(dx, dy)| self.cells.get(&(cx + dx, cy + dy)))
            .flatten()
            .map(move |&(q, k)| (Point::new(q.x - p.x, q.y - p.y), k))
            .filter(|(d, _)| d.x.abs() <= MATCH_TOLERANCE && d.y.abs() <= MATCH_TOLERANCE)
    }

    /// Indices of the positions within the tolerance of `p`.
    fn within(&self, p: Point) -> impl Iterator<Item = usize> {
        self.offsets(p).map(|(_, k)| k)
    }

    fn nearest_offset(&self, p: Point) -> Option<Point> {
        self.offsets(p)
            .map(|(d, _)| d)
            .min_by_key(|d| d.x * d.x + d.y * d.y)
    }
}

/// Up to 400 points, spread over the file.
fn sampled(points: &[&TestPoint]) -> impl Iterator<Item = Point> {
    let step = points.len().div_ceil(400).max(1);
    points.iter().step_by(step).map(|p| p.position)
}

/// The median of offsets, in X and in Y by themselves.
pub(crate) fn median(offsets: impl Iterator<Item = Point>) -> Option<Point> {
    let (mut xs, mut ys): (Vec<_>, Vec<_>) = offsets.map(|d| (d.x, d.y)).unzip();
    if xs.is_empty() {
        return None;
    }
    let mid = xs.len() / 2;
    Some(Point::new(
        *xs.select_nth_unstable(mid).1,
        *ys.select_nth_unstable(mid).1,
    ))
}

/// Finds how one netlist lines up with `anchors`, as [`align`] does.
pub(crate) fn align_one(
    anchors: &[Point],
    set: &PointSet,
    points: &[&TestPoint],
    file: &str,
    diagnostics: &mut Vec<Diagnostic>,
) -> Placement {
    align(anchors, set, MAX_ANCHORS, points, file, diagnostics)
}

/// Finds how the netlist lines up with the artwork. Keeps the identity when most points
/// already match (or nothing can be compared), and when too few points agree on a shift.
fn align(
    anchors: &[Point],
    set: &PointSet,
    tried: usize,
    points: &[&TestPoint],
    file: &str,
    diagnostics: &mut Vec<Diagnostic>,
) -> Placement {
    if anchors.is_empty() || points.is_empty() {
        return Placement::default();
    }
    let sample: Vec<Point> = sampled(points).collect();
    let score = |t: Placement| {
        sample
            .iter()
            .filter(|&&p| set.nearest_offset(t.apply(p)).is_some())
            .count() as f64
            / sample.len() as f64
    };
    // Different pads and holes that the points are on.
    let agreeing = |t: Placement| {
        sample
            .iter()
            .filter_map(|&p| {
                let p = t.apply(p);
                let d = set.nearest_offset(p)?;
                Some((p.x + d.x, p.y + d.y))
            })
            .collect::<HashSet<_>>()
            .len()
    };
    let identity = score(Placement::default());
    let unmoved = Placement {
        matched: Some(identity),
        ..Placement::default()
    };
    if identity >= 0.5 {
        return unmoved;
    }
    // Vote for shifts: a few points against every anchor, binned at the match tolerance.
    let mut best = (identity, Placement::default());
    let mut too_few = false;
    let voters: Vec<Point> = sample
        .iter()
        .step_by(sample.len().div_ceil(24).max(1))
        .copied()
        .collect();
    let anchor_step = anchors.len().div_ceil(tried).max(1);
    for (mirror_x, mirror_y) in [(false, false), (false, true), (true, false), (true, true)] {
        let base = Placement {
            mirror_x,
            mirror_y,
            ..Placement::default()
        };
        let mut votes: HashMap<(i64, i64), u32> = HashMap::new();
        for &v in &voters {
            let m = base.apply(v);
            for a in anchors.iter().step_by(anchor_step) {
                let d = (a.x - m.x, a.y - m.y);
                *votes
                    .entry((
                        d.0.div_euclid(MATCH_TOLERANCE),
                        d.1.div_euclid(MATCH_TOLERANCE),
                    ))
                    .or_default() += 1;
            }
        }
        let mut top: Vec<((i64, i64), u32)> = votes.into_iter().collect();
        // Only score eight candidates. Keep tie breaks stable without
        // sorting the potentially million-entry vote table.
        let by_votes =
            |a: &((i64, i64), u32), b: &((i64, i64), u32)| b.1.cmp(&a.1).then(a.0.cmp(&b.0));
        if top.len() > 8 {
            top.select_nth_unstable_by(8, by_votes);
            top.truncate(8);
        }
        top.sort_unstable_by(by_votes);
        for ((bx, by), _) in top {
            let t = Placement {
                shift: Point::new(
                    bx * MATCH_TOLERANCE + MATCH_TOLERANCE / 2,
                    by * MATCH_TOLERANCE + MATCH_TOLERANCE / 2,
                ),
                ..base
            };
            let s = score(t);
            if s > best.0 + 1e-9 {
                let least = if mirror_x || mirror_y {
                    MIN_AGREEING_MIRRORED
                } else {
                    MIN_AGREEING
                };
                if agreeing(t) >= least {
                    best = (s, t);
                } else {
                    too_few |= s >= 0.5 && s >= identity + 0.2;
                }
            }
        }
    }
    let (mut s, mut t) = best;
    if s >= 0.5 && s >= identity + 0.2 {
        // The vote finds a bin, not the origin. Refine its centre using the
        // median residual so IPC rounding and non-centred pads don't bias it.
        let near = sample
            .iter()
            .filter_map(|&p| set.nearest_offset(t.apply(p)));
        let refined = Placement {
            shift: t.shift + median(near).unwrap_or_default(),
            ..t
        };
        let refined_score = score(refined);
        if refined_score >= s {
            t = refined;
            s = refined_score;
        }
        let mut how = Vec::new();
        if t.mirror_x {
            how.push("mirrored in X".to_owned());
        }
        if t.mirror_y {
            how.push("mirrored in Y".to_owned());
        }
        how.push(format!(
            "shifted by ({:.3}, {:.3}) mm",
            t.shift.x as f64 / 1e6,
            t.shift.y as f64 / 1e6
        ));
        diagnostics.push(Diagnostic::info(
            "gerber.netlist.aligned",
            format!(
                "{file}: the netlist is {} to line up with the artwork ({:.0}% of points match, \
                 on {} pads or holes)",
                how.join(" and "),
                s * 100.0,
                agreeing(t)
            ),
        ));
        Placement {
            matched: Some(s),
            ..t
        }
    } else {
        diagnostics.push(Diagnostic::warning(
            "gerber.netlist.misaligned",
            format!(
                "{file}: only {:.0}% of netlist points match a pad or hole{}; nets may be \
                 missing or wrong",
                identity * 100.0,
                if too_few {
                    format!(
                        ", and too few agree on a shift ({MIN_AGREEING} must, \
                         {MIN_AGREEING_MIRRORED} when mirrored)"
                    )
                } else {
                    String::new()
                }
            ),
        ));
        unmoved
    }
}

/// When the artwork has no board outline, takes it from the netlist's `BOARD_EDGE` records.
fn outline_from_netlist(
    board: &mut Board,
    netlists: &[(&str, Netlist)],
    placements: &[Placement],
    file: &str,
    diagnostics: &mut Vec<Diagnostic>,
) {
    if !board.outlines.is_empty() {
        return;
    }
    let shapes: Vec<Shape> = netlists
        .iter()
        .zip(placements)
        .flat_map(|((_, n), t)| n.outlines.iter().map(move |o| (o, t)))
        .filter(|(o, _)| o.kind.eq_ignore_ascii_case("BOARD_EDGE"))
        .flat_map(|(o, t)| o.paths.iter().map(move |p| (p, t)))
        .flat_map(|(p, t)| {
            p.windows(2).map(|w| Shape::Line {
                start: t.apply(w[0]),
                end: t.apply(w[1]),
            })
        })
        .collect();
    if shapes.is_empty() {
        return;
    }
    let o = outline::assemble(&shapes, outline::DEFAULT_TOLERANCE);
    if !o.outlines.is_empty() {
        board.outlines = o.outlines;
        board.cutouts = o.cutouts;
        diagnostics.push(Diagnostic::info(
            "gerber.netlist.outline",
            format!("{file}: no profile layer; the board outline is the netlist's BOARD_EDGE"),
        ));
    }
    if o.open_segments > 0 {
        diagnostics.push(Diagnostic::warning(
            "gerber.netlist.outline",
            format!(
                "{file}: {} segment(s) of the netlist's BOARD_EDGE do not close and are left out",
                o.open_segments
            ),
        ));
    }
}

#[derive(Default)]
struct UnionFind {
    parent: Vec<usize>,
}

impl UnionFind {
    fn add(&mut self) -> usize {
        let id = self.parent.len();
        self.parent.push(id);
        id
    }

    fn find(&mut self, mut i: usize) -> usize {
        while self.parent[i] != i {
            self.parent[i] = self.parent[self.parent[i]];
            i = self.parent[i];
        }
        i
    }

    fn union(&mut self, a: usize, b: usize) {
        let (a, b) = (self.find(a), self.find(b));
        if a != b {
            self.parent[a.max(b)] = a.min(b);
        }
    }
}

/// Copper found around a point.
#[derive(Debug, Clone, Copy)]
struct Found {
    island: usize,
    /// Within the distance that is the point's own.
    near: bool,
}

/// One copper layer as pixels. Zero is empty. The remaining values are
/// one-based labels local to this layer, small enough for a single u32.
struct Grid {
    origin: (f64, f64),
    pitch: f64,
    width: usize,
    height: usize,
    owner: Vec<u32>,
    base: usize,
    /// Pixels that searches may still look at (see [`MAX_SEARCH_PIXELS`]).
    search_left: Cell<usize>,
}

impl Grid {
    /// Paint before joining. A later clear can erase an overlap, or even
    /// split one graphic into multiple disconnected pieces.
    fn paint(board: &Board, layer: Layer, pitch: f64, islands: &mut UnionFind) -> Option<Self> {
        let b = layer_bbox(board, layer);
        if b.is_empty() {
            return None;
        }
        let margin = 2.0 * pitch;
        let origin = (b.min.x as f64 - margin, b.min.y as f64 - margin);
        let width = (b.width() as f64 / pitch).ceil() as usize + 5;
        let height = (b.height() as f64 / pitch).ceil() as usize + 5;
        let mut grid = Self {
            origin,
            pitch,
            width,
            height,
            owner: vec![0; width * height],
            base: islands.parent.len(),
            search_left: Cell::new(MAX_SEARCH_PIXELS),
        };
        for g in board.graphics.iter().filter(|g| g.layer == layer) {
            grid.visit(g, |run| run.fill(u32::from(!g.clear)));
        }
        // Label the final copper using four-neighbour adjacency. Only a
        // pixel with neither a left nor an upper neighbour needs a new label.
        for y in 0..height {
            for x in 0..width {
                let k = y * width + x;
                if grid.owner[k] == 0 {
                    continue;
                }
                let left = if x == 0 { 0 } else { grid.owner[k - 1] };
                let up = if y == 0 { 0 } else { grid.owner[k - width] };
                grid.owner[k] = match (left, up) {
                    (0, 0) => (islands.add() - grid.base + 1) as u32,
                    (0, id) | (id, 0) => id,
                    (a, b) => {
                        if a != b {
                            islands.union(grid.index(a), grid.index(b));
                        }
                        a
                    }
                };
            }
        }
        Some(grid)
    }

    fn index(&self, label: u32) -> usize {
        self.base + label as usize - 1
    }

    fn visit(&mut self, g: &Graphic, mut f: impl FnMut(&mut [u32])) {
        let polys = polygons_of(
            &g.shape,
            g.filled,
            g.stroke.width,
            self.pitch,
            self.pitch / 4.0,
        );
        for contours in polys {
            let pts: Vec<Vec<(f64, f64)>> = contours
                .iter()
                .map(|c| c.iter().map(|p| self.to_px(*p)).collect())
                .collect();
            scan_fill(&pts, self.width, self.height, |run| {
                f(&mut self.owner[run]);
            });
        }
    }

    /// Walk backwards to find all the surviving contributors to each
    /// island, including overlapping dark graphics. A clear hides the
    /// earlier graphics under it, even where later draws restored copper.
    /// `false` when [`MAX_PARTS`] is reached and the earlier graphics are left out.
    fn record_coverage(
        mut self,
        board: &Board,
        layer: Layer,
        islands: &mut UnionFind,
        coverage: &mut Vec<(usize, usize)>,
    ) -> bool {
        let base = self.base;
        // For each label the last graphic seen on it, from 1.
        let mut seen: Vec<usize> = vec![0; islands.parent.len() - base + 1];
        let mut labels: Vec<u32> = Vec::new();
        let mut roots = HashSet::new();
        for (i, g) in board.graphics.iter().enumerate().rev() {
            if g.layer != layer {
                continue;
            }
            if g.clear {
                self.visit(g, |run| run.fill(0));
                continue;
            }
            let mut last = 0;
            let room = MAX_PARTS.saturating_sub(coverage.len());
            self.visit(g, |run| {
                for &label in run.iter() {
                    if label != 0 && label != last {
                        last = label;
                        if seen[label as usize] != i + 1 && labels.len() <= room {
                            seen[label as usize] = i + 1;
                            labels.push(label);
                        }
                    }
                }
            });
            if labels.len() > room {
                return false;
            }
            roots.extend(
                labels
                    .drain(..)
                    .map(|label| islands.find(base + label as usize - 1)),
            );
            coverage.extend(roots.drain().map(|root| (i, root)));
        }
        true
    }

    fn to_px(&self, p: Point) -> (f64, f64) {
        (
            (p.x as f64 - self.origin.0) / self.pitch,
            (p.y as f64 - self.origin.1) / self.pitch,
        )
    }

    /// The island at `at`, or the nearest one within `radius` (at least one pixel, at most
    /// [`MAX_SEARCH`]).
    fn owner_near(&self, at: Point, radius: Coord) -> Option<usize> {
        self.find(at, radius, radius).map(|f| f.island)
    }

    /// Like [`Grid::owner_near`] within the larger of `near` and `far`, and says whether it is
    /// within `near`.
    fn find(&self, at: Point, near: Coord, far: Coord) -> Option<Found> {
        let (fx, fy) = self.to_px(at);
        let (cx, cy) = (fx.floor() as i64, fy.floor() as i64);
        let (width, height) = (self.width as i64, self.height as i64);
        if (0..width).contains(&cx) && (0..height).contains(&cy) {
            let o = self.owner[cy as usize * self.width + cx as usize];
            if o != 0 {
                return Some(Found {
                    island: self.index(o),
                    near: true,
                });
            }
        }
        let pixels =
            |radius: Coord| (radius.min(MAX_SEARCH) as f64 / self.pitch).ceil().max(1.0) as i64;
        let near = pixels(near);
        let r = pixels(far).max(near);
        // The best pixel as (squared distance, dy, dx), so that ties do not depend on the order
        // of the search.
        let mut best: Option<((i64, i64, i64), u32)> = None;
        // Square rings around the centre, clipped to the raster. No pixel of ring `k` is closer
        // than `k`.
        for k in 1..=r {
            if best.is_some_and(|((d2, _, _), _)| k * k > d2) {
                break;
            }
            if k > 1 && self.search_left.get() == 0 {
                break;
            }
            let mut seen = 0;
            for dy in (-k).max(-cy)..=k.min(height - 1 - cy) {
                // The first and the last row of the ring are whole, the others have two ends.
                let step = if dy.abs() == k { 1 } else { 2 * k };
                let mut dx = -k;
                if step == 1 {
                    dx = dx.max(-cx);
                }
                while dx <= k.min(width - 1 - cx) {
                    let x = cx + dx;
                    if x >= 0 {
                        seen += 1;
                        let o = self.owner[(cy + dy) as usize * self.width + x as usize];
                        let key = (dx * dx + dy * dy, dy, dx);
                        if o != 0 && key.0 <= r * r && best.is_none_or(|(b, _)| key < b) {
                            best = Some((key, o));
                        }
                    }
                    dx += step;
                }
            }
            self.search_left
                .set(self.search_left.get().saturating_sub(seen));
        }
        best.map(|((d2, _, _), o)| Found {
            island: self.index(o),
            near: d2 <= near * near,
        })
    }
}

/// The filled areas a graphic covers, each a list of contours (outline and holes, even-odd).
fn polygons_of(
    shape: &Shape,
    filled: bool,
    width: Coord,
    pitch: f64,
    tolerance: f64,
) -> Vec<Vec<Vec<Point>>> {
    if filled {
        return match shape {
            Shape::Polygon(p) => vec![
                std::iter::once(&p.outline)
                    .chain(&p.holes)
                    .map(|c| c.flatten(tolerance))
                    .collect(),
            ],
            Shape::Circle { center, radius } => {
                vec![vec![outline::arc_points(
                    *center, *radius, 0.0, 360.0, tolerance,
                )]]
            }
            other => {
                let b = other.bbox();
                vec![vec![vec![
                    b.min,
                    Point::new(b.max.x, b.min.y),
                    b.max,
                    Point::new(b.min.x, b.max.y),
                ]]]
            }
        };
    }
    if width <= 0 {
        return Vec::new();
    }
    let path: Vec<Point> = match shape {
        Shape::Line { start, end } => vec![*start, *end],
        Shape::Arc {
            center,
            radius,
            start_angle,
            sweep,
        } => outline::arc_points(*center, *radius, *start_angle, *sweep, tolerance),
        Shape::Circle { center, radius } => {
            outline::arc_points(*center, *radius, 0.0, 360.0, tolerance)
        }
        Shape::Polyline { points } => points.clone(),
        Shape::Polygon(p) => {
            let mut v = p.outline.flatten(tolerance);
            if let Some(&f) = v.first() {
                v.push(f);
            }
            v
        }
        other => {
            let b = other.bbox();
            vec![b.min, b.max]
        }
    };
    if path.len() == 1 {
        return vec![vec![capsule(path[0], path[0], width, pitch)]];
    }
    path.windows(2)
        .map(|w| vec![capsule(w[0], w[1], width, pitch)])
        .collect()
}

/// A segment swept by a disc, as a polygon.
fn capsule(a: Point, b: Point, width: Coord, pitch: f64) -> Vec<Point> {
    const STEPS: usize = 12;
    let (dx, dy) = ((b.x - a.x) as f64, (b.y - a.y) as f64);
    let base = if dx == 0.0 && dy == 0.0 {
        0.0
    } else {
        dy.atan2(dx)
    };
    // Project the pixel square onto this stroke's normal. At 45 degrees a
    // one-pixel stroke would otherwise leave only diagonally adjacent dots.
    // Keep four-neighbour connectivity for unrelated graphics.
    let minimum = if dx == 0.0 || dy == 0.0 {
        pitch
    } else {
        let (s, c) = base.sin_cos();
        pitch * (s.abs() + c.abs()) + 2.0 // one nm per edge for vertex rounding
    };
    let half = (width as f64).max(minimum) / 2.0;
    let mut out = Vec::with_capacity(2 * STEPS + 2);
    for (c, from) in [
        (b, base - std::f64::consts::FRAC_PI_2),
        (a, base + std::f64::consts::FRAC_PI_2),
    ] {
        for k in 0..=STEPS {
            let t = from + std::f64::consts::PI * k as f64 / STEPS as f64;
            out.push(Point::from_f64(
                c.x as f64 + half * t.cos(),
                c.y as f64 + half * t.sin(),
            ));
        }
    }
    out
}

/// Even-odd scanline fill at pixel centres. Visits horizontal spans of
/// contiguous pixels so broad copper pours can be filled a row at a time.
fn scan_fill(
    contours: &[Vec<(f64, f64)>],
    width: usize,
    height: usize,
    mut f: impl FnMut(std::ops::Range<usize>),
) {
    let mut edges: Vec<((f64, f64), (f64, f64))> = Vec::new();
    let (mut ymin, mut ymax) = (f64::INFINITY, f64::NEG_INFINITY);
    for c in contours {
        if c.len() < 3 {
            continue;
        }
        for k in 0..c.len() {
            let (p, q) = (c[k], c[(k + 1) % c.len()]);
            if p.1.total_cmp(&q.1).is_ne() {
                edges.push((p, q));
            }
            ymin = ymin.min(p.1);
            ymax = ymax.max(p.1);
        }
    }
    if edges.is_empty() {
        return;
    }
    let y0 = ((ymin - 0.5).ceil().max(0.0)) as usize;
    let y1 = ((ymax - 0.5).floor().min(height as f64 - 1.0)) as i64;
    // Active edges: sorted by their lower end, added as the scan line reaches them.
    edges.sort_unstable_by(|a, b| a.0.1.min(a.1.1).total_cmp(&b.0.1.min(b.1.1)));
    let mut next = 0;
    let mut active: Vec<((f64, f64), (f64, f64))> = Vec::new();
    let mut xs: Vec<f64> = Vec::new();
    for y in y0 as i64..=y1 {
        let yc = y as f64 + 0.5;
        while next < edges.len() && edges[next].0.1.min(edges[next].1.1) <= yc {
            active.push(edges[next]);
            next += 1;
        }
        active.retain(|e| e.0.1.max(e.1.1) > yc);
        xs.clear();
        for &((ax, ay), (bx, by)) in &active {
            if (ay <= yc) != (by <= yc) {
                xs.push(ax + (yc - ay) * (bx - ax) / (by - ay));
            }
        }
        xs.sort_unstable_by(f64::total_cmp);
        for pair in xs.as_chunks::<2>().0 {
            let from = (pair[0] - 0.5).ceil().max(0.0) as usize;
            let to = (pair[1] - 0.5).ceil().min(width as f64) as usize;
            if from < to {
                let start = y as usize * width;
                f(start + from..start + to);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::fmt::Write as _;

    use super::*;

    #[test]
    fn long_narrow_rasters_fit_the_pixel_budget_including_margins() {
        for end in ["X90000", "Y90000", "X90Y90"] {
            let text = format!("%FSLAX50Y50*%%MOMM*%%ADD10C,0.00001*%D10*X0Y0D02*{end}D01*M02*");
            let board = crate::read_file("test.gtl", &text).board.unwrap();
            let b = layer_bbox(&board, Layer::TOP_COPPER);
            let p = pitch(&board, &[Layer::TOP_COPPER]);
            assert!(p > MIN_PITCH);
            let pixels = |size: Coord| (size as f64 / p).ceil() + 5.0;
            assert!(pixels(b.width()) * pixels(b.height()) <= MAX_PIXELS);
        }
    }

    fn top(body: &str) -> Board {
        let text = format!("%FSLAX46Y46*%%MOMM*%{body}M02*");
        crate::read_file("test.gtl", &text).board.unwrap()
    }

    /// GN8-4: the pitch goes up until painting fits, or the layer is left out.
    #[test]
    fn painting_stays_within_its_budget() {
        let layers = [Layer::TOP_COPPER];
        for copies in [100_u32, 1_000, 10_000, 1_000_000] {
            let (x, y) = (1_000.min(copies), copies.div_ceil(1_000));
            let board = top(&format!(
                "%ADD10R,40X40*%%SRX{x}Y{y}I0.00001J0.00001*%D10*X0Y0D03*%SR*%"
            ));
            let base = pitch(&board, &layers);
            let work = Work::of(&board, Layer::TOP_COPPER);
            let got = pitches(&board, &layers, MAX_PAINT)[0];
            match copies {
                100 => assert_eq!(got, Some(base)),
                1_000_000 => assert_eq!(got, None),
                _ => assert!(got.is_some_and(|p| p > base), "{got:?}"),
            }
            if let Some(p) = got {
                assert!(work.at(p) <= MAX_PAINT, "{copies}: {}", work.at(p));
            }
        }
        // A light layer keeps the fine pitch beside a heavy one.
        let mut board = top("%ADD10R,40X40*%%SRX1000Y1I0.00001J0.00001*%D10*X0Y0D03*%SR*%");
        let mut light = board.graphics[0].clone();
        light.layer = Layer::BOTTOM_COPPER;
        board.graphics.push(light);
        let layers = [Layer::TOP_COPPER, Layer::BOTTOM_COPPER];
        let got = pitches(&board, &layers, MAX_PAINT);
        let base = pitch(&board, &layers);
        assert!(got[0] > Some(base), "{got:?}");
        assert_eq!(got[1], Some(base));
    }

    /// The estimate is not far below what is painted, whatever the shape.
    #[test]
    fn the_paint_estimate_covers_the_pixels_painted() {
        for body in [
            "%ADD10C,5*%D10*X0Y0D03*",
            "%ADD10C,0.2*%D10*X0Y0D02*X20000000Y15000000D01*",
            "%ADD10C,4*%D10*G75*X5000000Y0D02*G03*X5000000Y0I-5000000J0D01*",
            "%ADD10C,0.01*%D10*G75*X5000000Y0D02*G03*X5000000Y0I-5000000J0D01*",
            "G75*G36*X5000000Y0D02*G03*X5000000Y0I-5000000J0D01*G37*",
            "G36*X0Y0D02*X9000000Y100000D01*X100000Y9000000D01*X0Y0D01*G37*",
        ] {
            let board = top(body);
            let mut islands = UnionFind::default();
            for pitch in [MIN_PITCH, 7.0 * MIN_PITCH] {
                let mut grid = Grid::paint(&board, Layer::TOP_COPPER, pitch, &mut islands).unwrap();
                let mut painted = 0;
                for g in &board.graphics {
                    grid.visit(g, |run| painted += run.len());
                }
                let work = Work::of(&board, Layer::TOP_COPPER).at(pitch);
                assert!(work >= 0.9 * painted as f64, "{body}: {work} for {painted}");
                assert!(
                    work <= 5.0 * painted as f64 + 1.0e6,
                    "{body}: {work} for {painted}"
                );
            }
        }
    }

    /// GT-NET-9.1 to 9.4: every short, open net, split object and missing point is in the report
    /// with its places, also when the netlist has another origin.
    #[test]
    fn the_report_lists_all_that_was_found_with_its_places() {
        const SHORTS: i64 = 20;
        let mut body = String::from("%ADD10C,0.5*%%ADD11C,0.2*%D10*");
        let mut ipc = String::from("P  UNITS CUST 1\n");
        let mut point = |net: &str, pin: i64, x: i64, y: i64| {
            writeln!(
                ipc,
                "327{net:<17}U1    -{pin:<4}       A01X{:+07}Y{:+07}",
                x + 10_000,
                y + 5_000
            )
            .unwrap();
        };
        for i in 0..SHORTS {
            // Uneven steps, so that only one shift fits.
            let y = 1_000 * i + 30 * i * i;
            let (from, to) = (format!("X0Y{y}000"), format!("X3000000Y{y}000"));
            write!(body, "D10*{from}D03*{to}D03*D11*{from}D02*{to}D01*").unwrap();
            point(&format!("A{i:02}"), 2 * i + 1, 0, y);
            point(&format!("B{i:02}"), 2 * i + 2, 3_000, y);
        }
        body.push_str("D10*X8000000Y0D03*X8000000Y3000000D03*");
        point("C", 90, 8_000, 0);
        point("C", 91, 8_000, 3_000);
        // One line that a clearance cuts in two, and a point on nothing.
        body.push_str("D11*X8000000Y5000000D02*X12000000Y5000000D01*");
        body.push_str("%LPC*%D10*X10000000Y5000000D03*%LPD*%");
        point("D", 92, 8_000, 5_000);
        point("E", 93, 12_000, 5_000);
        point("F", 94, 15_000, 9_000);
        ipc.push_str("999\n");

        let mut board = top(&body);
        let mut notes = Vec::new();
        let netlists = vec![("a.ipc", crate::ipc356::read(&ipc))];
        let report = check(&mut board, netlists, false, MAX_PAINT, &mut notes).unwrap();
        let named = |place: &NetPlace| {
            assert_eq!(place.layer, Layer::TOP_COPPER);
            (board.nets[place.net].name.clone(), place.at)
        };
        let mm = Point::from_mm;

        assert_eq!(report.shorts.len(), SHORTS as usize);
        let first: Vec<_> = report.shorts[0].places.iter().map(named).collect();
        assert_eq!(
            first,
            [("A00".into(), mm(0.0, 0.0)), ("B00".into(), mm(3.0, 0.0))]
        );
        let opens: Vec<_> = report
            .opens
            .iter()
            .map(|o| &board.nets[o.net].name)
            .collect();
        assert_eq!(opens, ["C"]);
        let parts: Vec<_> = report.opens[0].places.iter().map(named).collect();
        assert_eq!(
            parts,
            [("C".into(), mm(8.0, 0.0)), ("C".into(), mm(8.0, 3.0))]
        );
        let [split] = report.split.as_slice() else {
            panic!("{:?}", report.split);
        };
        assert!(matches!(
            board.graphics[split.graphic].shape,
            Shape::Line { start, .. } if start == mm(8.0, 5.0)
        ));
        let nets: Vec<_> = split.nets.iter().map(|&n| &board.nets[n].name).collect();
        assert_eq!(nets, ["D", "E"]);

        let file = &report.netlists[0];
        assert_eq!(file.name, "a.ipc");
        assert_eq!(file.placement.shift, mm(-10.0, -5.0));
        assert!(file.placement.matched.is_some_and(|m| m > 0.9), "{file:?}");
        let missing: Vec<_> = report
            .unplaced
            .iter()
            .map(|p| {
                let point = &report.netlists[p.netlist].netlist.points[p.point];
                (point.net.as_deref(), file.placement.apply(point.position))
            })
            .collect();
        assert_eq!(missing, [(Some("F"), mm(15.0, 9.0))]);

        let about = |code: &str| {
            let note = notes.iter().find(|d| d.code == code);
            note.map(|d| d.items.len())
        };
        assert_eq!(about("gerber.netlist.short"), Some(2 * SHORTS as usize));
        assert_eq!(about("gerber.netlist.split"), Some(2));
        assert_eq!(about("gerber.netlist.open"), Some(1));
        let short = notes.iter().find(|d| d.code == "gerber.netlist.short");
        let short = short.unwrap();
        assert_eq!((short.count, short.at), (Some(20), Some(mm(0.0, 0.0))));
        assert_eq!(
            short.message,
            "a.ipc: 20 copper island(s) touch more than one net and are left without a net: \
             A00 + B00; A01 + B01; A02 + B02; A03 + B03; A04 + B04"
        );
    }

    /// GT-NET-9.2: copper of an X2 file that no point is on gives a place of its own.
    #[test]
    fn nets_of_the_artwork_have_a_place_too() {
        let mut board = top("%ADD10C,0.5*%D10*%TO.N,X*%X1000000Y1000000D02*X4000000D01*%TD*%");
        let ipc =
            "P  UNITS CUST 1\n327Y                U1    -1          A01X+004000Y+001000\n999\n";
        let netlists = vec![("a.ipc", crate::ipc356::read(ipc))];
        let report = check(&mut board, netlists, false, MAX_PAINT, &mut Vec::new()).unwrap();
        let places: Vec<_> = report.shorts[0].places.iter().map(|p| p.at).collect();
        assert_eq!(places, [Point::from_mm(1.0, 1.0), Point::from_mm(4.0, 1.0)]);
        assert_eq!(
            check(&mut board, Vec::new(), false, MAX_PAINT, &mut Vec::new()),
            None
        );
    }

    #[test]
    fn a_large_search_radius_is_clipped_to_the_grid() {
        let grid = Grid {
            origin: (0.0, 0.0),
            pitch: MIN_PITCH,
            width: 2,
            height: 2,
            owner: vec![0, 0, 0, 1],
            base: 4,
            search_left: Cell::new(MAX_SEARCH_PIXELS),
        };
        let limit = crate::warning::COORD_LIMIT;
        assert_eq!(grid.owner_near(Point::ZERO, limit), Some(4));
        assert_eq!(grid.owner_near(Point::new(-limit, -limit), limit), None);
        // Copper past the longest search, across an empty raster.
        let mut grid = grid;
        grid.width = 1_000;
        grid.owner = vec![0; 2_000];
        grid.owner[999] = 1;
        assert_eq!(grid.owner_near(Point::ZERO, limit), None);
        let near = Point::new(499 * MIN_PITCH as Coord, 0);
        assert_eq!(grid.owner_near(near, limit), Some(4));
        assert_eq!(grid.owner_near(near, 4_000_000), None);
        // Without pixels left, only what touches the point counts.
        grid.search_left.set(0);
        assert_eq!(grid.owner_near(near, limit), None);
        let next = Point::new(998 * MIN_PITCH as Coord, 0);
        assert_eq!(grid.owner_near(next, limit), Some(4));
    }

    /// The nearest pixel by looking at all of them.
    fn nearest(grid: &Grid, cx: i64, cy: i64, r: i64) -> Option<usize> {
        (0..grid.height as i64)
            .flat_map(|y| (0..grid.width as i64).map(move |x| (x, y)))
            .filter_map(|(x, y)| {
                let o = grid.owner[y as usize * grid.width + x as usize];
                let (dx, dy) = (x - cx, y - cy);
                let d2 = dx * dx + dy * dy;
                (o != 0 && d2 <= r * r).then_some(((d2, dy, dx), o))
            })
            .min()
            .map(|(_, o)| grid.index(o))
    }

    #[test]
    fn ring_searches_find_the_nearest_pixel() {
        let (width, height) = (23_i64, 17_i64);
        let mut state = 7_u32;
        for _ in 0..20 {
            let owner = (0..width * height)
                .map(|k| {
                    state = state.wrapping_mul(1_103_515_245).wrapping_add(12_345);
                    if (state >> 16).is_multiple_of(32) {
                        k as u32 + 1
                    } else {
                        0
                    }
                })
                .collect();
            let grid = Grid {
                origin: (0.0, 0.0),
                pitch: MIN_PITCH,
                width: width as usize,
                height: height as usize,
                owner,
                base: 0,
                search_left: Cell::new(MAX_SEARCH_PIXELS),
            };
            for (cx, cy) in [(0, 0), (11, 8), (22, 3), (-4, 9), (30, 20), (5, -2)] {
                for r in [1, 3, 9, 40] {
                    let at = Point::new(cx * 10_000 + 5_000, cy * 10_000 + 5_000);
                    let got = grid.owner_near(at, r * 10_000);
                    assert_eq!(got, nearest(&grid, cx, cy, r), "{cx},{cy} within {r}");
                }
            }
        }
    }
}
