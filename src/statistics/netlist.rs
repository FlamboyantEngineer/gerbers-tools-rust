//! What the comparison with a reference netlist covers: points, nets and copper.

use std::collections::{BTreeSet, HashSet};

use ecad_model::board::{Board, Drill, Hole, NetId, Pad};
use ecad_model::layer::{Layer, LayerSpan, Side};
use ecad_model::{Diagnostic, statistics::percent};
#[cfg(feature = "serde")]
use serde::{Deserialize, Serialize};

use super::{BoardStatistics, Measurements, Prepared, Share, note};
use crate::ipc356::TestPoint;
use crate::netlist::{access_side, electrical, has_physical_access};
use crate::{CheckCoverage, CheckedNetlist, NetlistFormat, NetlistReport};

/// What a comparison with reference netlists covers.
#[derive(Debug, Clone, PartialEq, Default)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
#[cfg_attr(feature = "serde", serde(default))]
#[non_exhaustive]
pub struct NetlistCoverage {
    /// The reference netlists, in the order of the files.
    pub sources: Vec<ReferenceSource>,
    /// All points with a net.
    pub points: Option<PointMatch>,
    /// Those that can be touched from the top only, and from the bottom only.
    pub side_points: Option<[PointMatch; 2]>,
    /// Those that can be touched from both sides.
    pub both_side_points: Option<PointMatch>,
    /// Those of an inner layer, and those whose record does not say.
    pub other_points: Option<PointMatch>,
    /// Points with a net that are on no copper.
    pub unplaced_points: Option<usize>,
    /// Pieces of joined copper with more than one net.
    pub shorts: Option<usize>,
    /// Nets on copper that nothing joins.
    pub open_nets: Option<usize>,
    /// Copper objects that clearances cut into parts on different nets.
    pub split_objects: Option<usize>,
    /// The nets of the netlists, as far as the copper was searched for shorts.
    pub short_check: Option<NetCheck>,
    /// The nets of the netlists, as far as the copper was searched for interruptions.
    pub open_check: Option<NetCheck>,
    /// The copper layers from the top.
    pub copper: Vec<NetCopper>,
    /// What is not known, and why.
    pub notes: Vec<Diagnostic>,
}

/// One reference netlist.
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
#[non_exhaustive]
pub struct ReferenceSource {
    /// The name of its file.
    pub name: String,
    /// What it was read from.
    pub format: NetlistFormat,
    /// How many nets it names.
    pub nets: usize,
    /// How many component pins it names. `None` for a format that names none.
    pub pins: Option<usize>,
    /// How many test points it has, those without a net and tooling holes too.
    pub test_points: usize,
    /// How its points with a net lie on the board.
    pub points: Option<PointMatch>,
    /// How far it was moved in X to lie on the board. `None` when nothing could be compared, or when it fits nowhere.
    pub shift_x_mm: Option<f64>,
    /// The same in Y.
    pub shift_y_mm: Option<f64>,
    /// Whether it was mirrored in X and in Y before that.
    pub mirrored: [bool; 2],
    /// How far the pads and holes still are from its points in X: the median.
    pub residual_x_mm: Option<f64>,
    /// The same in Y.
    pub residual_y_mm: Option<f64>,
}

/// How reference points lie on the copper.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
#[non_exhaustive]
pub struct PointMatch {
    /// How many there are.
    pub points: usize,
    /// On one piece of copper that has their net and no other.
    pub matched: Share,
    /// On no copper, or in an ODB++ job on copper that has only another net or none.
    pub unmatched: Share,
    /// On copper that has another net too, or on several pieces that nothing joins.
    pub ambiguous: Share,
}

/// How far the nets of the netlists were checked for one kind of fault.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
#[non_exhaustive]
pub struct NetCheck {
    /// How many nets the netlists name.
    pub nets: usize,
    /// Those with an answer, the failed ones too.
    pub checked: Share,
    /// Those with the fault.
    pub failed: Share,
    /// Those without a fault that may have one unnoticed.
    pub unchecked: Share,
}

/// The copper of one layer by whether its net is known.
#[derive(Debug, Clone, Copy, PartialEq)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
#[non_exhaustive]
pub struct NetCopper {
    /// The layer.
    pub layer: Layer,
    /// Copper with a net, square millimetres. `None` when it cannot be told.
    pub known_mm2: Option<f64>,
    /// The other copper.
    pub unknown_mm2: Option<f64>,
    /// The share of the copper with a net. `None` also for a layer without copper.
    pub known_percent: Option<f64>,
}

/// What `report` covers of a board, and how much copper of the board has a net. `measurements` are those of `prepared`,
/// so that areas which the caller needs too are worked out once.
///
/// ```
/// use gerber_tools::statistics::{StatisticsOptions, netlist};
/// use gerber_tools::{SetOptions, SourceBytes, read_set_with};
///
/// let copper = b"%FSLAX46Y46*%%MOMM*%%ADD10R,4X2*%D10*X5000000Y5000000D03*X15000000D03*M02*";
/// let points = b"P  UNITS CUST 1\n327GND              J1    -1          A01X+005000Y+005000\n999\n";
/// let files = [("b-F_Cu.gbr", &copper[..]), ("b.ipc", &points[..])];
/// let files = files.map(|(name, data)| SourceBytes { name, data });
/// let set = read_set_with(&files, &SetOptions::default());
/// let prepared = set.prepare(&StatisticsOptions::default()).unwrap();
/// let found = netlist::coverage(set.netlist.as_ref(), &prepared, &prepared.measurements());
/// assert_eq!(found.points.unwrap().matched.count, 1);
/// assert_eq!(found.copper[0].known_percent, Some(50.0));
/// ```
pub fn coverage(
    report: Option<&NetlistReport>,
    prepared: &Prepared<'_>,
    measurements: &Measurements<'_>,
) -> NetlistCoverage {
    let board = prepared.board();
    let mut notes = Vec::new();
    let copper = net_copper(prepared, measurements, &mut notes);
    let mut found = if let Some(report) = report {
        compared(report, board, &mut notes)
    } else {
        notes.push(note(
            "no-netlist",
            "There is no reference netlist to compare the copper with.",
        ));
        NetlistCoverage::default()
    };
    found.copper = copper;
    found.notes = notes;
    found
}

/// How a point lies on the copper.
#[derive(Clone, Copy, PartialEq)]
enum Fit {
    Matched,
    Unmatched,
    Ambiguous,
}

/// The sides from which a point can be touched.
#[derive(Clone, Copy, PartialEq)]
enum Access {
    One(Side),
    Both,
    Other,
}

fn access(p: &TestPoint, physical: bool, count: u8) -> Access {
    match access_side(p, physical, count) {
        Some(side) => Access::One(side),
        // A hole goes through; a record of a pad without a side does not say.
        None if p.access == Some(0) || p.access.is_none() && p.hole.is_some() => Access::Both,
        None => Access::Other,
    }
}

impl PointMatch {
    fn of(fits: &[Fit]) -> Self {
        let points = fits.len();
        let share = |fit| Share::of(fits.iter().filter(|f| **f == fit).count(), points);
        Self {
            points,
            matched: share(Fit::Matched),
            unmatched: share(Fit::Unmatched),
            ambiguous: share(Fit::Ambiguous),
        }
    }
}

/// A point with a net: its netlist, how it can be touched and how it fits.
type Judged = (usize, Access, Fit);

fn judge(report: &NetlistReport, coverage: &CheckCoverage, board: &Board) -> Vec<Judged> {
    let keys = |points: &[crate::NetlistPoint]| -> HashSet<(usize, usize)> {
        points.iter().map(|p| (p.netlist, p.point)).collect()
    };
    let unplaced = keys(&report.unplaced);
    let mismatched = keys(&coverage.mismatched);
    let ambiguous = keys(&coverage.ambiguous);
    let count = board.copper_layer_count.max(1);
    let mut out = Vec::new();
    for (i, file) in report.netlists.iter().enumerate() {
        let physical = has_physical_access(&file.netlist, count);
        let points = file.netlist.points.iter().enumerate();
        for (k, p) in points.filter(|(_, p)| p.net.is_some() && electrical(p)) {
            let key = (i, k);
            let fit = if unplaced.contains(&key) || mismatched.contains(&key) {
                Fit::Unmatched
            } else if ambiguous.contains(&key) {
                Fit::Ambiguous
            } else {
                Fit::Matched
            };
            out.push((i, access(p, physical, count), fit));
        }
    }
    out
}

fn source(file: &CheckedNetlist, points: Option<PointMatch>) -> ReferenceSource {
    let records = &file.netlist.points;
    let pins = records.iter().filter(|p| {
        !p.refdes.is_empty() && !p.pin.is_empty() && !p.refdes.eq_ignore_ascii_case("VIA")
    });
    let pins: HashSet<(&str, &str)> = pins.map(|p| (&*p.refdes, &*p.pin)).collect();
    let placement = &file.placement;
    // Below one half it fits nowhere (GT-NET-2.2) and was left as it is.
    let fits = placement.matched.is_some_and(|share| share >= 0.5);
    let shift = |value: i64| fits.then_some(value as f64 / 1e6);
    let residual = placement.residual;
    ReferenceSource {
        name: file.name.clone(),
        format: file.format,
        nets: file.netlist.nets().len(),
        pins: (file.format == NetlistFormat::Ipc356).then_some(pins.len()),
        test_points: records.len(),
        points,
        shift_x_mm: shift(placement.shift.x),
        shift_y_mm: shift(placement.shift.y),
        mirrored: [placement.mirror_x, placement.mirror_y],
        residual_x_mm: residual.map(|r| r.x as f64 / 1e6),
        residual_y_mm: residual.map(|r| r.y as f64 / 1e6),
    }
}

fn compared(report: &NetlistReport, board: &Board, notes: &mut Vec<Diagnostic>) -> NetlistCoverage {
    let mut found = NetlistCoverage::default();
    let judged = report.coverage.as_ref().map(|c| judge(report, c, board));
    if report
        .netlists
        .iter()
        .any(|n| n.format != NetlistFormat::Ipc356)
    {
        notes.push(note(
            "no-pins",
            "The netlist of an ODB++ job names no component pins, so their number is unknown.",
        ));
    }
    let points = |which: &dyn Fn(&Judged) -> bool| {
        let judged = judged.as_ref()?;
        let fits: Vec<Fit> = judged.iter().filter(|j| which(j)).map(|j| j.2).collect();
        Some(PointMatch::of(&fits))
    };
    let files = report.netlists.iter().enumerate();
    found.sources = files
        .map(|(i, file)| source(file, points(&|j| j.0 == i)))
        .collect();
    found.points = points(&|_| true);
    let one = |side| points(&|j| j.1 == Access::One(side));
    found.side_points = one(Side::Top).zip(one(Side::Bottom)).map(Into::into);
    found.both_side_points = points(&|j| j.1 == Access::Both);
    found.other_points = points(&|j| j.1 == Access::Other);
    found.unplaced_points = Some(report.unplaced.len());
    let Some(coverage) = &report.coverage else {
        notes.push(note(
            "old-report",
            "The report was stored by a version of this crate that did not keep what it could not check.",
        ));
        return found;
    };
    let names = report.netlists.iter().flat_map(|n| n.netlist.nets());
    let names: HashSet<&str> = names.collect();
    let check = |failed: &BTreeSet<NetId>, unchecked: &[String]| {
        let failed = failed.iter().filter_map(|&id| board.nets.get(id));
        let failed = failed.filter(|net| names.contains(&*net.name)).count();
        NetCheck {
            nets: names.len(),
            checked: Share::of(names.len().saturating_sub(unchecked.len()), names.len()),
            failed: Share::of(failed, names.len()),
            unchecked: Share::of(unchecked.len(), names.len()),
        }
    };
    let places = report.shorts.iter().flat_map(|s| &s.places);
    let shorts = check(&places.map(|p| p.net).collect(), &coverage.unchecked_shorts);
    let opens = check(
        &report.opens.iter().map(|o| o.net).collect(),
        &coverage.unchecked_opens,
    );
    // With no net checked, none found says nothing.
    let known =
        |count: usize, check: &NetCheck| (count > 0 || check.checked.count > 0).then_some(count);
    found.shorts = known(report.shorts.len(), &shorts);
    found.split_objects = known(report.split.len(), &shorts);
    found.open_nets = known(report.opens.len(), &opens);
    let is_odb = |n: &CheckedNetlist| n.format == NetlistFormat::OdbPlusPlus;
    if report.netlists.iter().any(is_odb) {
        notes.push(note(
            "copper-not-followed",
            "The netlist of a job is compared with its lands only, not searched for shorts and open nets.",
        ));
    } else {
        for (check, code, message) in [
            (
                &shorts,
                "unchecked-shorts",
                "Nets have a point on no copper, or a hole through copper that is not followed, and may be in a short.",
            ),
            (
                &opens,
                "unchecked-opens",
                "Nets have a point on no copper, or copper on layers that are not followed, and may be open.",
            ),
        ] {
            let count = check.unchecked.count;
            if count > 0 {
                notes.push(note(code, message).times(crate::counted(count)));
            }
        }
    }
    found.short_check = Some(shorts);
    found.open_check = Some(opens);
    found
}

/// Whether the objects that draw copper on a layer have a net.
#[derive(Clone, Copy, Default)]
struct Named {
    some: bool,
    others: bool,
}

fn named_on(board: &Board, layer: Layer) -> Named {
    let zones = board.zones.iter();
    let zones = zones.filter(|z| z.layer == layer && z.keepout.is_none());
    let zones = zones.map(|z| z.net);
    let mut nets: Vec<Option<NetId>> = zones.collect();
    if !board.negative_planes.contains(&layer) {
        let graphics = board.graphics.iter();
        let graphics = graphics.filter(|g| g.layer == layer && !g.clear && g.keepout.is_none());
        nets.extend(graphics.map(|g| g.net));
        let tracks = board.tracks.iter().filter(|t| t.layer == layer);
        nets.extend(tracks.map(|t| t.net));
        let pads = board.pads.iter().filter(|p| p.copper_on(layer).is_some());
        nets.extend(pads.map(|p| p.net));
        let vias = board.vias.iter().filter(|v| v.land_on(layer).is_some());
        nets.extend(vias.map(|v| v.net));
    }
    Named {
        some: nets.iter().any(Option::is_some),
        others: nets.iter().any(Option::is_none),
    }
}

/// The board with only the copper that has a net, on the layers `mixed`. All holes stay.
fn only_named(board: &Board, mixed: &[Layer]) -> Board {
    let mut out = Board {
        layers: board.layers.clone(),
        outlines: board.outlines.clone(),
        cutouts: board.cutouts.clone(),
        stack_regions: board.stack_regions.clone(),
        copper_layer_count: board.copper_layer_count,
        nets: board.nets.clone(),
        holes: board.holes.clone(),
        ..Board::default()
    };
    // A clear object erases copper whatever its net.
    let graphics = board.graphics.iter();
    let graphics = graphics.filter(|g| mixed.contains(&g.layer) && (g.clear || g.net.is_some()));
    out.graphics = graphics.cloned().collect();
    let tracks = board.tracks.iter().filter(|t| mixed.contains(&t.layer));
    out.tracks = tracks.filter(|t| t.net.is_some()).cloned().collect();
    let zones = board.zones.iter().filter(|z| mixed.contains(&z.layer));
    out.zones = zones.filter(|z| z.net.is_some()).cloned().collect();
    for pad in &board.pads {
        if pad.net.is_some() {
            out.pads.push(pad.clone());
        } else if pad.drill.is_some() {
            out.pads.push(Pad {
                copper: None,
                ..pad.clone()
            });
        }
    }
    for via in &board.vias {
        if via.net.is_some() {
            out.vias.push(via.clone());
        } else {
            out.holes.push(Hole {
                span: (via.span != LayerSpan::THROUGH).then_some(via.span),
                protection: via.protection,
                position: via.position,
                drill: Drill {
                    diameter: via.drill,
                    plated: true,
                    ..Drill::default()
                },
                component: None,
                id: None,
            });
        }
    }
    out
}

/// The copper of each layer by whether it has a net. Copper with a net counts as known where other copper lies on it.
fn net_copper(
    prepared: &Prepared<'_>,
    measurements: &Measurements<'_>,
    notes: &mut Vec<Diagnostic>,
) -> Vec<NetCopper> {
    let board = prepared.board();
    let summary = measurements.summary();
    let layers: Vec<(Layer, Named)> = summary
        .copper
        .iter()
        .map(|c| (c.layer, named_on(board, c.layer)))
        .collect();
    let is_plane = |layer| board.negative_planes.contains(&layer);
    let is_mixed = |(layer, on): &&(Layer, Named)| on.some && on.others && !is_plane(*layer);
    let mixed: Vec<Layer> = layers.iter().filter(is_mixed).map(|l| l.0).collect();
    let part = (!mixed.is_empty())
        .then(|| Measurements::new(&only_named(board, &mixed), prepared.options()).summary());
    let covered = |of: &BoardStatistics, layer| {
        let on_layer = of.copper.iter().find(|c| c.layer == layer);
        on_layer.and_then(|c| c.surface).map(|s| s.covered_mm2)
    };
    let mut split_planes = 0;
    let copper = layers.iter().map(|&(layer, on)| {
        let total = covered(&summary, layer);
        let known = match on {
            Named { some: false, .. } => total.map(|_| 0.0),
            Named { others: false, .. } => total,
            Named { .. } if is_plane(layer) => {
                split_planes += 1;
                None
            }
            Named { .. } => {
                let named = part.as_ref().and_then(|p| covered(p, layer));
                total.zip(named).map(|(total, named)| named.min(total))
            }
        };
        NetCopper {
            layer,
            known_mm2: known,
            unknown_mm2: total.zip(known).map(|(total, known)| total - known),
            known_percent: known.zip(total).and_then(|(k, t)| percent(k, t)),
        }
    });
    let copper = copper.collect();
    if split_planes > 0 {
        notes.push(
            note(
                "plane-nets",
                "Only some areas of a negative plane have a net, and it is not known how much copper that is.",
            )
            .times(crate::counted(split_planes)),
        );
    }
    copper
}
