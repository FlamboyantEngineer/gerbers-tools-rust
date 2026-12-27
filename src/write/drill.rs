//! The holes of a board as Excellon files.

use std::collections::{BTreeMap, HashSet};
use std::fmt::Write as _;

use ecad_model::Board;
use ecad_model::board::{Drill, Ipc4761};
use ecad_model::geometry::{Coord, Point};
use ecad_model::layer::{Layer, LayerSpan};

use super::{Format, Options, Unit, WriteError, Written, copper_number, file_attributes};
#[cfg(feature = "serde")]
use serde::{Deserialize, Serialize};

/// Holes that go into one file: drilled at once, all plated or none.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
pub struct DrillSet {
    /// Whether the holes are plated.
    pub plated: bool,
    /// The copper layers they go through, the upper one first.
    pub span: LayerSpan,
}

/// The holes of one tool: its diameter, and its function for the attribute `AperFunction`.
type Tool = (Coord, String);

/// A hole or a slot, by the centres of its ends.
struct Bore {
    set: DrillSet,
    tool: Tool,
    ends: [Point; 2],
}

/// The drill files that a board needs, plated holes first, through holes before others.
pub fn drill_sets(board: &Board) -> Vec<DrillSet> {
    let mut sets: Vec<DrillSet> = bores(board).map(|b| b.set).collect();
    sets.sort_by_key(|set| {
        let through = set.span == LayerSpan::THROUGH;
        (!set.plated, !through, set.span.from, set.span.to)
    });
    sets.dedup();
    sets
}

/// Writes the holes of `set` as an Excellon file: those of pads, vias and [`Board::holes`]. Slots
/// are routed. A hole that the board has twice is drilled once.
///
/// The tools say what they drill, and the type of a closed via, in the attribute `AperFunction`.
///
/// # Errors
///
/// For a [`Format`] without a meaning.
pub fn drill(board: &Board, set: DrillSet, options: &Options) -> Result<Written, WriteError> {
    let format = options.format;
    format.check()?;
    let mut seen = HashSet::new();
    let mut tools: BTreeMap<Tool, Vec<[Point; 2]>> = BTreeMap::new();
    for bore in bores(board).filter(|b| b.set == set) {
        if seen.insert((bore.tool.0, bore.ends)) {
            tools.entry(bore.tool).or_default().push(bore.ends);
        }
    }
    let mut text = "M48\n".to_owned();
    let [first, last] = [set.span.from, set.span.to].map(|l| copper_number(board, l));
    let plating = if set.plated { "Plated" } else { "NonPlated" };
    let function = format!("TF.FileFunction,{plating},{first},{last},{}", depth(set));
    // Writing to a `String` cannot fail.
    for attribute in file_attributes(options).iter().chain([&function]) {
        let _ = writeln!(text, "; #@! {attribute}");
    }
    text.push_str("FMAT,2\n");
    text.push_str(match format.unit {
        Unit::Millimetres => "METRIC\n",
        Unit::Inches => "INCH\n",
    });
    for (k, (diameter, function)) in tools.keys().enumerate() {
        let tool = format!("T{}C{}", k + 1, format.size(*diameter));
        // Writing to a `String` cannot fail.
        let _ = if function.is_empty() {
            writeln!(text, "{tool}")
        } else {
            let attribute = format!("TA.AperFunction,{plating},{function}");
            writeln!(text, "; #@! {attribute}\n{tool}\n; #@! TD.AperFunction")
        };
    }
    text.push_str("%\nG90\nG05\n");
    for (k, holes) in tools.values_mut().enumerate() {
        holes.sort();
        let _ = writeln!(text, "T{}", k + 1);
        for &[a, b] in &*holes {
            let _ = if a == b {
                writeln!(text, "{}", position(a, format))
            } else {
                let (a, b) = (position(a, format), position(b, format));
                writeln!(text, "G00{a}\nM15\nG01{b}\nM16\nG05")
            };
        }
    }
    text.push_str("M30\n");
    Ok(Written {
        objects: seen.len(),
        text,
        diagnostics: Vec::new(),
    })
}

fn position(p: Point, format: Format) -> String {
    format!("X{}Y{}", format.decimal(p.x), format.decimal(p.y))
}

/// How far the holes of a set go, in the words of the attributes.
fn depth(set: DrillSet) -> &'static str {
    let outer = |l: Layer| l == Layer::TOP_COPPER || l == Layer::BOTTOM_COPPER;
    match (outer(set.span.from), outer(set.span.to)) {
        (true, true) if set.plated => "PTH",
        (true, true) => "NPTH",
        (false, false) => "Buried",
        _ => "Blind",
    }
}

/// Every hole of the board with a size.
fn bores(board: &Board) -> impl Iterator<Item = Bore> {
    let pads = board.pads.iter().filter_map(|p| {
        let drill = p.drill?;
        let plated = p.has_plated_hole();
        let function = if plated {
            "ComponentDrill"
        } else {
            "MechanicalDrill"
        };
        let ends = ends(&drill, p.position, p.rotation);
        Some((
            plated,
            LayerSpan::THROUGH,
            drill.diameter,
            function.to_owned(),
            ends,
        ))
    });
    let vias = board.vias.iter().map(|v| {
        let ends = [v.position; 2];
        (true, v.span, v.drill, via_function(v.ipc4761()), ends)
    });
    let holes = board.holes.iter().map(|h| {
        let function = match h.protection.ipc4761([false; 2]) {
            Some(kind) => via_function(Some(kind)),
            None if h.drill.plated => String::new(),
            None => "MechanicalDrill".to_owned(),
        };
        let ends = ends(&h.drill, h.position, 0.0);
        let span = h.span.unwrap_or(LayerSpan::THROUGH);
        (h.drill.plated, span, h.drill.diameter, function, ends)
    });
    let count = board.copper_layer_count;
    pads.chain(vias)
        .chain(holes)
        .filter(|(_, _, diameter, ..)| *diameter > 0)
        .map(move |(plated, span, diameter, function, ends)| {
            let set = DrillSet {
                plated,
                span: ordered(span, count),
            };
            let function = if function.is_empty() {
                function
            } else {
                format!("{},{function}", depth(set))
            };
            Bore {
                set,
                tool: (diameter, function),
                ends,
            }
        })
}

fn via_function(kind: Option<Ipc4761>) -> String {
    kind.map_or_else(
        || "ViaDrill".to_owned(),
        |kind| format!("ViaDrill,{}", kind.name()),
    )
}

/// The span with its upper layer first and the last layer by its own name.
fn ordered(span: LayerSpan, copper_layers: u8) -> LayerSpan {
    let name = |layer: Layer| match layer {
        Layer::Copper(n) if n > 0 && n.checked_add(1) == Some(copper_layers) => {
            Layer::BOTTOM_COPPER
        }
        other => other,
    };
    let (a, b) = (name(span.from), name(span.to));
    LayerSpan {
        from: a.min(b),
        to: a.max(b),
    }
}

/// The centres of the ends of a slot, the same point twice for a round hole.
fn ends(drill: &Drill, position: Point, rotation: f64) -> [Point; 2] {
    let center = drill.center(position, rotation);
    let length = drill.slot_length.unwrap_or(0).max(drill.diameter);
    let half = Point::new((length - drill.diameter) / 2, 0);
    let finite = |angle: f64| if angle.is_finite() { angle } else { 0.0 };
    let half = half.rotated(Point::ZERO, finite(rotation) + finite(drill.slot_rotation));
    let mut ends = [center - half, center + half];
    ends.sort();
    ends
}
