//! The netlist of a step (`netlists/cadnet/netlist`), compared with the lands of the board.
//!
//! `eda/data` gives the copper of a job its nets, and this file says again which net is at each pad and via. The copper
//! is not followed, so shorts and open nets are not looked for.

use std::collections::BTreeSet;

use ecad_model::board::{Board, NetId, NetInterner, Pad};
use ecad_model::geometry::{BBox, Coord};
use ecad_model::layer::Layer;
use ecad_model::outline::point_in_polygon;
use ecad_model::{Diagnostic, Point};

use super::parse::Units;
use super::{Job, Quota};
use crate::ipc356::{self, Netlist, TestHole, TestPoint};
use crate::netlist::{
    CheckCoverage, CheckedNetlist, NetlistFormat, NetlistPoint, NetlistReport, Placement, PointSet,
    align_one, electrical, flash_center, median,
};
use crate::warning::Warnings;

/// How far a chord may be from its arc, nanometres.
const FLATNESS: f64 = 1_000.0;

/// How the program that made a job writes its netlist.
#[derive(Clone, Copy)]
pub(super) struct Style {
    /// The units of a file that names none.
    pub units: Units,
    /// It is KiCad, which writes the diameter of a hole where the format has its radius.
    pub kicad: bool,
}

/// Reads the netlist of the step in the folder `sdir` and compares it; `None` without one.
pub(super) fn check(
    job: &Job<'_>,
    sdir: &str,
    style: Style,
    board: &Board,
    warnings: &mut Warnings,
    diagnostics: &mut Vec<Diagnostic>,
) -> Option<NetlistReport> {
    let name = format!("{sdir}/netlists/cadnet/netlist");
    let text = job.optional_text(&name)?;
    let netlist = read(&text, style, board.copper_layer_count, &job.quota, warnings);
    Some(compare(name, netlist, board, &job.quota, diagnostics))
}

/// Reads the records `<net> <radius> <x> <y> <side> [<width> <height>] <end> <cover> ... [v]`. Only a point that is
/// drilled has no size. `count` is the number of copper layers.
fn read(text: &str, style: Style, count: u8, quota: &Quota, warnings: &mut Warnings) -> Netlist {
    let mut style = style;
    let mut names: Vec<(u32, &str)> = Vec::new();
    let mut found = Netlist::default();
    let mut bad = 0;
    // The names come first, so they can be searched once the first point is read.
    let mut is_sorted = false;
    for line in text.lines().map(str::trim) {
        if line.is_empty() || line.starts_with(['#', 'H']) {
            continue;
        }
        if !quota.records(2) {
            break;
        }
        let declared = line.strip_prefix("UNITS=").or(line.strip_prefix("U "));
        if let Some(value) = declared {
            style.units = Units::parse(value).unwrap_or(style.units);
            continue;
        }
        if let Some(rest) = line.strip_prefix('$') {
            let (number, name) = rest.split_once(char::is_whitespace).unwrap_or((rest, ""));
            match number.parse() {
                Ok(number) => names.push((number, name.trim())),
                Err(_) => bad += 1,
            }
            is_sorted = false;
            continue;
        }
        if !is_sorted {
            names.sort_by_key(|n| n.0);
            is_sorted = true;
        }
        let net = |number: u32| {
            let at = names.binary_search_by_key(&number, |n| n.0).ok()?;
            names.get(at).map(|n| n.1)
        };
        match point(line, style, count, net) {
            Some(point) => found.points.push(point),
            None => bad += 1,
        }
    }
    warnings.warn_repeated(
        "odb.netlist.bad-record",
        "a record of the netlist could not be read or names no net",
        bad,
    );
    found
}

fn point<'a>(
    line: &str,
    Style { units, kicad }: Style,
    count: u8,
    net: impl Fn(u32) -> Option<&'a str>,
) -> Option<TestPoint> {
    let words: Vec<&str> = line.split_whitespace().take(32).collect();
    let number = |i: usize| words.get(i).and_then(|w| crate::warning::finite(w));
    let net = net(words.first()?.parse().ok()?)?;
    let size = number(5).zip(number(6));
    let codes = words.get(if size.is_some() { 7 } else { 5 }..)?;
    let is_via = codes.iter().skip(2).any(|w| w.eq_ignore_ascii_case("v"));
    let is_net = !net.is_empty() && !net.eq_ignore_ascii_case("$NONE$");
    Some(TestPoint {
        kind: if size.is_some() { 327 } else { 317 },
        net: (is_net && net != ipc356::NO_CONNECT).then(|| net.to_owned()),
        refdes: if is_via { "VIA" } else { "" }.to_owned(),
        pin: String::new(),
        midpoint: codes.first().is_some_and(|w| w.eq_ignore_ascii_case("m")),
        hole: match (size, number(1)?) {
            (None, radius) if radius > 0.0 => Some(TestHole {
                diameter: units.coord(if kicad { radius } else { 2.0 * radius }),
                plated: None,
            }),
            _ => None,
        },
        access: match words.get(4)?.to_ascii_uppercase().as_str() {
            "T" => Some(1),
            "D" => Some(count.max(2)),
            "B" => Some(0),
            "I" => None,
            _ => return None,
        },
        position: units.point(number(2)?, number(3)?),
        size: size.map_or((0, 0), |(w, h)| (units.coord(w), units.coord(h))),
        rotation: 0.0,
        mask: match codes.get(1).copied() {
            Some("e") => Some(0),
            Some("p") => Some(1),
            Some("s") => Some(2),
            Some("c") => Some(3),
            _ => None,
        },
        span: None,
    })
}

/// A land with its net, and whether it is on the top and on the bottom.
struct Land<'a> {
    at: Point,
    /// The place of its hole, where that is not its own.
    hole: Option<Point>,
    net: Option<NetId>,
    sides: [bool; 2],
    pad: Option<&'a Pad>,
}

const ENDS: [Layer; 2] = [Layer::TOP_COPPER, Layer::BOTTOM_COPPER];

fn lands(board: &Board) -> Vec<Land<'_>> {
    let pads = board.pads.iter().map(|p| {
        let hole = p.drill.map(|d| d.center(p.position, p.rotation));
        Land {
            at: p.position,
            hole: hole.filter(|h| *h != p.position),
            net: p.net,
            sides: ENDS.map(|l| p.copper_on(l).is_some()),
            pad: Some(p),
        }
    });
    let vias = board.vias.iter().map(|v| Land {
        at: v.position,
        hole: None,
        net: v.net,
        sides: ENDS.map(|l| v.land_on(l).is_some()),
        pad: None,
    });
    let flashes = board.graphics.iter().filter_map(|g| {
        Some(Land {
            at: flash_center(g)?,
            hole: None,
            net: g.net,
            sides: ENDS.map(|l| l == g.layer),
            pad: None,
        })
    });
    pads.chain(vias).chain(flashes).collect()
}

/// The outer copper of the pads, to find the pad that a place is on.
struct Copper {
    /// The box, outline and land of each piece, by the left side of the box.
    pieces: Vec<(BBox, usize, usize, Vec<Point>)>,
    widest: Coord,
}

impl Copper {
    fn of(lands: &[Land<'_>]) -> Self {
        let mut pieces = Vec::new();
        for (i, land) in lands.iter().enumerate() {
            for (side, layer) in ENDS.into_iter().enumerate() {
                let Some((pad, copper)) = land.pad.and_then(|p| Some((p, p.copper_on(layer)?)))
                else {
                    continue;
                };
                for piece in pad.placed_polygons(&copper, 0) {
                    let bounds = piece.outline.bbox();
                    pieces.push((bounds, side, i, piece.outline.flatten(FLATNESS)));
                }
            }
        }
        pieces.sort_by_key(|(b, ..)| b.min.x);
        let widest = pieces.iter().map(|(b, ..)| b.width()).max().unwrap_or(0);
        Self { pieces, widest }
    }

    /// The lands whose copper is around a place, on one of the outer layers or on any. `None` when the work of the job is
    /// used up.
    fn around(&self, at: Point, side: Option<usize>, quota: &Quota) -> Option<Vec<usize>> {
        let first = self
            .pieces
            .partition_point(|(b, ..)| b.min.x < at.x - self.widest);
        let end = self.pieces.partition_point(|(b, ..)| b.min.x <= at.x);
        let near = self.pieces.get(first..end)?;
        if !quota.work(near.len()) {
            return None;
        }
        let hit = near.iter().filter(|(bounds, on, _, outline)| {
            side.is_none_or(|s| s == *on)
                && (bounds.min.y..=bounds.max.y).contains(&at.y)
                && point_in_polygon(at, outline)
        });
        Some(hit.map(|(_, _, land, _)| *land).collect())
    }
}

/// Compares each point with the nets of the lands around the same place.
fn compare(
    name: String,
    netlist: Netlist,
    board: &Board,
    quota: &Quota,
    diagnostics: &mut Vec<Diagnostic>,
) -> NetlistReport {
    let lands = lands(board);
    let own = lands.iter().enumerate().map(|(i, l)| (l.at, i));
    let holes = lands.iter().enumerate();
    let holes = holes.filter_map(|(i, l)| Some((l.hole?, i)));
    let (anchors, owners): (Vec<Point>, Vec<usize>) = own.chain(holes).unzip();
    let places = PointSet::new(anchors.iter().copied());
    let compared: Vec<&TestPoint> = netlist.points.iter().filter(|p| electrical(p)).collect();
    let mut found = Vec::new();
    let placed = align_one(&anchors, &places, &compared, &name, &mut found);
    diagnostics.extend(found.into_iter().map(|mut note| {
        note.code = note.code.replacen("gerber.", "odb.", 1);
        note
    }));
    let nets = NetInterner::new(board);
    let count = board.copper_layer_count.max(2);
    let mut report = NetlistReport::default();
    let mut coverage = CheckCoverage::default();
    let mut offsets = Vec::new();
    let mut copper: Option<Copper> = None;
    let mut compared = 0_usize;
    for (k, p) in netlist.points.iter().enumerate() {
        let Some(net) = p.net.as_deref().filter(|_| electrical(p)) else {
            continue;
        };
        compared += 1;
        let is_reached = |land: &Land| match p.access {
            Some(1) => land.sides[0],
            Some(n) if n == count => land.sides[1],
            _ => true,
        };
        let at = placed.apply(p.position);
        let mut near: Vec<(Point, &Land)> = places
            .offsets(at)
            .filter_map(|(offset, i)| Some((offset, lands.get(*owners.get(i)?)?)))
            .filter(|(_, land)| is_reached(land))
            .collect();
        let point = NetlistPoint::new(0, k);
        if near.is_empty() {
            let side = match p.access {
                Some(1) => Some(0),
                Some(n) if n == count => Some(1),
                _ => None,
            };
            let copper = copper.get_or_insert_with(|| Copper::of(&lands));
            let on = copper.around(at, side, quota).unwrap_or_default();
            let on = on.into_iter().filter_map(|i| lands.get(i));
            near.extend(on.map(|land| (Point::ZERO, land)));
        }
        let closest = near.iter().map(|n| n.0);
        let Some(offset) = closest.min_by_key(|d| d.x * d.x + d.y * d.y) else {
            report.unplaced.push(point);
            continue;
        };
        offsets.push(offset);
        if !quota.work(near.len()) {
            coverage.ambiguous.push(point);
            continue;
        }
        let found: BTreeSet<NetId> = near.iter().filter_map(|(_, land)| land.net).collect();
        let is_own = nets.get(net).is_some_and(|own| found.contains(&own));
        if !is_own {
            coverage.mismatched.push(point);
        } else if found.len() > 1 {
            coverage.ambiguous.push(point);
        }
    }
    let names: BTreeSet<&str> = netlist.nets().into_iter().collect();
    coverage.unchecked_shorts = names.into_iter().map(str::to_owned).collect();
    coverage
        .unchecked_opens
        .clone_from(&coverage.unchecked_shorts);
    let placement = Placement {
        matched: (compared > 0 && !lands.is_empty())
            .then(|| offsets.len() as f64 / compared as f64),
        residual: median(offsets.into_iter()),
        ..placed
    };
    report.coverage = Some(coverage);
    report.netlists = vec![CheckedNetlist {
        name,
        format: NetlistFormat::OdbPlusPlus,
        netlist,
        placement,
    }];
    report
}
