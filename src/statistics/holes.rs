//! How complete the hole data of the files is: what each file has, which holes are there twice, and how much of it the
//! files state.

use std::collections::{BTreeMap, HashMap};

use ecad_model::board::{Drill, Hole, ViaProtection};
use ecad_model::fabrication::{DiameterBasis, Evidence, HoleFunction, HoleRecord};
use ecad_model::geometry::Coord;
use ecad_model::layer::{Layer, LayerSpan};
use ecad_model::statistics::Share;
use ecad_model::{Board, Design, Diagnostic, Owner, Point, SourceFormat};

use crate::SetRead;
#[cfg(feature = "serde")]
use serde::{Deserialize, Serialize};

/// Largest distance between the ends of holes at one place: 3 um. Files round their coordinates apart.
pub(crate) const SAME_PLACE: Coord = 3_000;
/// Largest difference between the diameters of a hole that two files have: 4 um.
pub(crate) const SAME_DIAMETER: Coord = 4_000;
/// Edge of a cell of the index of places.
const CELL: Coord = 10_000;
/// Most shapes of one cell that a hole is compared with. Only slots of one centre and length can be so many.
const MAX_SHAPES: usize = 64;

/// A number of round holes and of slots.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
pub struct HoleCount {
    /// Round holes.
    pub holes: usize,
    /// Slots, also routed ones.
    pub slots: usize,
}

impl HoleCount {
    /// Both.
    pub fn total(self) -> usize {
        self.holes + self.slots
    }

    fn add(&mut self, is_slot: bool) {
        if is_slot {
            self.slots += 1;
        } else {
            self.holes += 1;
        }
    }
}

/// The holes of one file.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
#[non_exhaustive]
pub struct FileHoles {
    /// The drill file, or the drill layer of an ODB++ job.
    pub file: String,
    /// How many it has. 0 for a file without any.
    pub count: HoleCount,
}

/// The holes of one file with the same diameter, plating and layers.
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
#[non_exhaustive]
pub struct HoleGroup {
    /// The file, as an index into [`HoleStatistics::files`]. `None` when the design does not say.
    pub file: Option<usize>,
    /// The diameter in the file, or the width of a slot.
    pub diameter_mm: f64,
    /// Whether they are plated. `None` when nothing says so.
    pub plated: Option<bool>,
    /// How the plating is known.
    pub plating: Evidence,
    /// The copper layers they join. `None` when nothing says so.
    pub span: Option<LayerSpan>,
    /// How the layers are known.
    pub span_evidence: Evidence,
    /// How many there are.
    pub count: HoleCount,
}

/// Places where holes contradict each other. One place can count in several fields.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
#[cfg_attr(feature = "serde", serde(default))]
#[non_exhaustive]
pub struct HoleConflicts {
    /// Places with a contradiction of any kind.
    pub places: usize,
    /// Places with different diameters.
    pub diameter: usize,
    /// Places with a hole that is plated and one that is not.
    pub plating: usize,
    /// Places with holes that join different layers.
    pub span: usize,
    /// Places with vias that are closed in different ways.
    pub protection: usize,
}

/// How something is known of the holes.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
pub struct EvidenceShares {
    /// The file states it.
    pub stated: Share,
    /// The reader concluded it, from the name of the file for example.
    pub inferred: Share,
    /// Nothing says it.
    pub unknown: Share,
    /// Stated or inferred.
    pub known: Share,
}

/// What the diameters of the holes are.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
pub struct BasisShares {
    /// The file states that its diameter is the finished one.
    pub finished: Share,
    /// The file states that its diameter is that of the tool.
    pub drilled: Share,
    /// The file does not say which it is.
    pub unspecified: Share,
    /// The finished diameter is stated, as the diameter of the hole or beside it.
    pub finished_known: Share,
}

/// How complete the hole data of the files is.
///
/// A routed cut of a drill file is one slot, whatever the number of its pieces.
///
/// [`DrillingStatistics`](ecad_model::statistics::drilling::DrillingStatistics) counts the holes of the board. It finds
/// `unique` with one hole for each of the places of `conflicts`, unless files contradict each other in the layers: there
/// each pair of layers is a hole of its own. A back drill is a hole of its own in both.
#[derive(Debug, Clone, PartialEq, Default)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
#[cfg_attr(feature = "serde", serde(default))]
#[non_exhaustive]
pub struct HoleStatistics {
    /// The drill files, in the order they were read.
    pub files: Vec<FileHoles>,
    /// Their holes by file, diameter, plating and layers, in this order.
    pub groups: Vec<HoleGroup>,
    /// All holes of all files: the sum of the next three.
    pub all: HoleCount,
    /// The different holes: one for each place whose holes do not contradict each other.
    pub unique: HoleCount,
    /// What the files have a second time or more often: the other holes at those places.
    pub duplicates: HoleCount,
    /// All holes at the places where they contradict each other.
    pub conflicting: HoleCount,
    /// Those places by what differs.
    pub conflicts: HoleConflicts,
    /// How the plating is known.
    pub plating: EvidenceShares,
    /// How the layers are known.
    pub span: EvidenceShares,
    /// What the diameters are.
    pub diameter: BasisShares,
    /// What is missing from the numbers.
    pub notes: Vec<Diagnostic>,
}

/// A hole as one file has it.
pub(crate) struct SourceHole {
    pub(crate) file: Option<usize>,
    /// The centre of a round hole twice, or the ends of a slot.
    pub(crate) ends: [Point; 2],
    /// The corners of a routed cut of several pieces.
    pub(crate) cut: Option<[Point; 2]>,
    pub(crate) diameter: Coord,
    pub(crate) plated: bool,
    pub(crate) plating: Evidence,
    /// `None` goes through the board.
    pub(crate) layers: Option<LayerSpan>,
    pub(crate) span: Evidence,
    pub(crate) protection: ViaProtection,
    pub(crate) basis: DiameterBasis,
    pub(crate) has_finished: bool,
    /// The source calls it a back drill.
    pub(crate) is_back_drill: bool,
}

/// The rank of a layer from the top; the bottom is the last one.
fn depth(layer: Layer) -> u8 {
    match layer {
        Layer::Copper(n) => n,
        _ => u8::MAX,
    }
}

impl SourceHole {
    fn is_slot(&self) -> bool {
        self.cut.is_some() || self.ends[0] != self.ends[1]
    }

    fn known_plating(&self) -> Option<bool> {
        (self.plating != Evidence::Unknown).then_some(self.plated)
    }

    /// The layers from the top down, or the usual ones where the source gives none.
    fn usual_span(&self) -> LayerSpan {
        let LayerSpan { from, to } = self.layers.unwrap_or_default();
        if depth(from) <= depth(to) {
            LayerSpan { from, to }
        } else {
            LayerSpan { from: to, to: from }
        }
    }

    /// The layers from the top down, where the source gives them.
    fn known_span(&self) -> Option<LayerSpan> {
        (self.span != Evidence::Unknown).then(|| self.usual_span())
    }

    /// Whether it is unplated and wider than a plated one of this diameter.
    fn is_wider_than(&self, plated: Option<Coord>) -> bool {
        self.known_plating() == Some(false)
            && plated.is_some_and(|p| self.diameter.saturating_sub(p) > SAME_DIAMETER)
    }

    /// The ranks of the first and the last layer.
    fn ranks(&self) -> (u8, u8) {
        let LayerSpan { from, to } = self.usual_span();
        (depth(from), depth(to))
    }

    /// Two coordinates of the centre and the length of a slot. They differ by less than a cell for one place.
    fn key(&self) -> [Coord; 3] {
        let [a, b] = self.cut.unwrap_or(self.ends);
        [
            i64::midpoint(a.x, b.x),
            i64::midpoint(a.y, b.y),
            a.distance(b).round() as Coord,
        ]
    }

    /// Whether `other` has the same shape at the same place, whatever its diameter and the direction of the cut.
    fn is_at(&self, other: &Self) -> bool {
        let near = |a: [Point; 2], b: [Point; 2]| {
            a.iter()
                .zip(b)
                .all(|(a, b)| a.x.abs_diff(b.x).max(a.y.abs_diff(b.y)) <= SAME_PLACE.unsigned_abs())
        };
        let [from, to] = other.ends;
        let same_cut = match (self.cut, other.cut) {
            (Some(a), Some(b)) => near(a, b),
            (None, None) => self.is_slot() == other.is_slot(),
            (Some(_), None) | (None, Some(_)) => false,
        };
        same_cut && (near(self.ends, [from, to]) || near(self.ends, [to, from]))
    }
}

/// The holes that have one shape at one place, as lists of indices. Each is with every one near it, so their order does not
/// matter.
fn by_place(holes: &[SourceHole]) -> Vec<Vec<usize>> {
    // Equal ones first, so that many at one place are not compared with each other.
    let mut exact: Vec<Vec<usize>> = Vec::new();
    let mut known: HashMap<([Point; 2], Option<[Point; 2]>), usize> = HashMap::new();
    for (i, hole) in holes.iter().enumerate() {
        let mut ends = hole.ends;
        ends.sort_unstable();
        let place = *known.entry((ends, hole.cut)).or_insert(exact.len());
        match exact.get_mut(place) {
            Some(place) => place.push(i),
            None => exact.push(vec![i]),
        }
    }
    let first = |place: usize| exact.get(place)?.first().and_then(|&i| holes.get(i));
    // The place that each one is a part of; its own for the first of them.
    let mut whole: Vec<usize> = (0..exact.len()).collect();
    let root = |whole: &mut [usize], mut place: usize| {
        while whole[place] != place {
            whole[place] = whole[whole[place]];
            place = whole[place];
        }
        place
    };
    let mut cells: HashMap<[Coord; 3], Vec<usize>> = HashMap::new();
    for place in 0..exact.len() {
        let Some(hole) = first(place) else {
            continue;
        };
        let key = hole.key();
        // A length differs by up to that of the diagonal of both ends.
        let slack = [SAME_PLACE, SAME_PLACE, 3 * SAME_PLACE];
        let low: [Coord; 3] =
            std::array::from_fn(|k| key[k].saturating_sub(slack[k]).div_euclid(CELL));
        let high: [Coord; 3] =
            std::array::from_fn(|k| key[k].saturating_add(slack[k]).div_euclid(CELL));
        let near = (low[0]..=high[0])
            .flat_map(|x| (low[1]..=high[1]).map(move |y| (x, y)))
            .flat_map(|(x, y)| (low[2]..=high[2]).map(move |length| [x, y, length]))
            .filter_map(|cell| cells.get(&cell))
            .flatten();
        for &other in near {
            if first(other).is_some_and(|o| o.is_at(hole)) {
                let (a, b) = (root(&mut whole, other), root(&mut whole, place));
                whole[a.max(b)] = a.min(b);
            }
        }
        let cell = cells.entry(key.map(|v| v.div_euclid(CELL))).or_default();
        if cell.len() < MAX_SHAPES {
            cell.push(place);
        }
    }
    let mut places: Vec<Vec<usize>> = vec![Vec::new(); exact.len()];
    for (place, own) in exact.into_iter().enumerate() {
        places[root(&mut whole, place)].extend(own);
    }
    places.retain(|place| !place.is_empty());
    places
}

/// The holes of one place that are one hole of the board or contradict each other in the layers. `are_layers_known` is set
/// for a board of two copper layers, where every hole goes through both.
fn openings<'a>(
    place: impl Iterator<Item = &'a SourceHole> + Clone,
    are_layers_known: bool,
) -> Vec<Vec<&'a SourceHole>> {
    let named = place.clone().filter(|h| h.is_back_drill);
    let named: Vec<_> = named.map(|h| (h.ranks(), h.diameter)).collect();
    // Another file can have the same back drill without the word.
    let is_named = |h: &SourceHole| {
        let is_same = |&(ranks, diameter): &((u8, u8), Coord)| {
            ranks == h.ranks() && h.diameter.abs_diff(diameter) <= SAME_DIAMETER.unsigned_abs()
        };
        h.is_back_drill || h.known_plating() != Some(true) && named.iter().any(is_same)
    };
    let is_known = |h: &SourceHole| are_layers_known || h.known_span().is_some();
    // The holes on the same layers: back drills, holes of known layers, and those that the files give none.
    let [mut back, mut known, mut silent] = [const { BTreeMap::<_, Vec<_>>::new() }; 3];
    for hole in place {
        let part = if is_named(hole) {
            &mut back
        } else if is_known(hole) {
            &mut known
        } else {
            &mut silent
        };
        part.entry(hole.ranks()).or_default().push(hole);
    }
    // One without known layers is the only other hole at its place, if there is one.
    if known.len() == 1
        && let Some(only) = known.values_mut().next()
    {
        only.extend(std::mem::take(&mut silent).into_values().flatten());
    }
    let mut out: Vec<Vec<&SourceHole>> = back.into_values().collect();
    // An unplated one that is wider than a plated one may be a back drill when the layers of either are not known.
    for holes in known.values_mut().chain(silent.values_mut()) {
        let plated = widest_plated(holes.iter());
        let mut sure = holes.iter().filter(|h| is_known(h));
        let is_plated_known = sure.any(|h| h.known_plating() == Some(true));
        let is_drill =
            |h: &mut &SourceHole| !(is_known(h) && is_plated_known) && h.is_wider_than(plated);
        out.push(holes.extract_if(.., is_drill).collect());
    }
    out.extend(silent.into_values());
    let plated = widest_plated(known.values().flatten());
    // Blind vias in one axis are holes of their own when they only meet at a layer.
    let mut stack = Vec::new();
    let mut end = 0;
    for ((from, to), holes) in known {
        // One that is wider than the plated ones, all on other layers then, takes a part of them away.
        let is_plated = widest_plated(holes.iter()).is_some();
        if !is_plated && holes.iter().any(|h| h.is_wider_than(plated)) {
            out.push(holes);
            continue;
        }
        if from >= end {
            out.push(std::mem::take(&mut stack));
        }
        end = end.max(to.max(from.saturating_add(1)));
        stack.extend(holes);
    }
    out.push(stack);
    out
}

/// The largest diameter of the holes that are known to be plated.
fn widest_plated<'a>(holes: impl Iterator<Item = &'a &'a SourceHole>) -> Option<Coord> {
    let plated = holes.filter(|h| h.known_plating() == Some(true));
    plated.map(|h| h.diameter).max()
}

/// Whether two of `values` differ. The ones that the files do not give differ from none.
fn differ<T: PartialEq>(values: impl Iterator<Item = Option<T>>) -> bool {
    let mut values = values.flatten();
    values
        .next()
        .is_some_and(|first| values.any(|other| other != first))
}

impl SetRead {
    /// The hole data of the drill files, before the holes that several of them have became one of the board. Marks of
    /// protected vias on layers of their own count for the board only.
    pub fn hole_statistics(&self) -> HoleStatistics {
        let mut found = self.holes.clone();
        found.note_lost(&self.design.diagnostics);
        found
    }
}

impl HoleStatistics {
    /// Counts the holes of `files` for a board of so many copper layers.
    pub(crate) fn count(files: Vec<String>, holes: &[SourceHole], copper_layers: usize) -> Self {
        let mut found = Self {
            files: files
                .into_iter()
                .map(|file| FileHoles {
                    file,
                    count: HoleCount::default(),
                })
                .collect(),
            ..Self::default()
        };
        for hole in holes {
            found.all.add(hole.is_slot());
            if let Some(file) = hole.file.and_then(|f| found.files.get_mut(f)) {
                file.count.add(hole.is_slot());
            }
        }
        found.groups = groups(holes);
        for place in by_place(holes) {
            for holes in openings(place.iter().map(|&i| &holes[i]), copper_layers <= 2) {
                found.add_place(&holes);
            }
        }
        let share = |test: &dyn Fn(&SourceHole) -> bool| {
            Share::of(holes.iter().filter(|h| test(h)).count(), holes.len())
        };
        let evidence = |of: fn(&SourceHole) -> Evidence| EvidenceShares {
            stated: share(&|h| of(h) == Evidence::Stated),
            inferred: share(&|h| of(h) == Evidence::Inferred),
            unknown: share(&|h| of(h) == Evidence::Unknown),
            known: share(&|h| of(h) != Evidence::Unknown),
        };
        found.plating = evidence(|h| h.plating);
        found.span = evidence(|h| h.span);
        found.diameter = BasisShares {
            finished: share(&|h| h.basis == DiameterBasis::Finished),
            drilled: share(&|h| h.basis == DiameterBasis::Drilled),
            unspecified: share(&|h| h.basis == DiameterBasis::Unspecified),
            finished_known: share(&|h| h.basis == DiameterBasis::Finished || h.has_finished),
        };
        found
    }

    /// Adds what the reader said about holes that it left out.
    fn note_lost(&mut self, diagnostics: &[Diagnostic]) {
        let lost = diagnostics.iter().filter(|d| match &*d.code {
            "odb.drill.backdrill" | "gerber.drill.limit" => true,
            // The same limit cuts artwork short.
            "gerber.gerber.limit" => self.files.iter().any(|f| d.file.as_ref() == Some(&f.file)),
            _ => false,
        });
        let lost: Vec<Diagnostic> = lost.cloned().collect();
        self.notes.extend(lost);
    }

    /// Counts the holes that are one hole of the board.
    fn add_place(&mut self, holes: &[&SourceHole]) {
        let Some((first, others)) = holes.split_first() else {
            return;
        };
        let diameters = holes.iter().map(|h| h.diameter);
        let widest = diameters.clone().max().unwrap_or_default();
        let diameter = widest.saturating_sub(diameters.min().unwrap_or_default()) > SAME_DIAMETER;
        let plating = differ(holes.iter().map(|h| h.known_plating()));
        let span = differ(holes.iter().map(|h| h.known_span()));
        let closed = |h: &&SourceHole| (!h.protection.is_none()).then_some(h.protection);
        let protection = differ(holes.iter().map(closed));
        if diameter || plating || span || protection {
            self.conflicts.places += 1;
            self.conflicts.diameter += usize::from(diameter);
            self.conflicts.plating += usize::from(plating);
            self.conflicts.span += usize::from(span);
            self.conflicts.protection += usize::from(protection);
            for hole in holes {
                self.conflicting.add(hole.is_slot());
            }
        } else {
            self.unique.add(first.is_slot());
            for hole in others {
                self.duplicates.add(hole.is_slot());
            }
        }
    }
}

/// The holes by file, diameter, plating and layers.
fn groups(holes: &[SourceHole]) -> Vec<HoleGroup> {
    let rank = |evidence| match evidence {
        Evidence::Stated => 0_u8,
        Evidence::Inferred => 1,
        Evidence::Unknown => 2,
    };
    let mut counts = HashMap::new();
    for hole in holes {
        let span = hole.known_span();
        let key = (
            // Holes without a file come last.
            (hole.file.is_none(), hole.file),
            hole.diameter,
            (rank(hole.plating), hole.known_plating()),
            (rank(hole.span), span.map(|s| (depth(s.from), depth(s.to)))),
        );
        let (_, count) = counts
            .entry(key)
            .or_insert_with(|| (hole, HoleCount::default()));
        count.add(hole.is_slot());
    }
    let mut counts: Vec<_> = counts.into_iter().collect();
    counts.sort_unstable_by_key(|(key, _)| *key);
    counts
        .into_iter()
        .map(|(_, (hole, count))| HoleGroup {
            file: hole.file,
            diameter_mm: ecad_model::geometry::to_mm(hole.diameter),
            plated: hole.known_plating(),
            plating: hole.plating,
            span: hole.known_span(),
            span_evidence: hole.span,
            count,
        })
        .collect()
}

/// The hole data of a design that this crate read. `None` without a board.
///
/// The drill layers of an ODB++ job are complete in a design. The board of a Gerber set has a hole only once when an
/// Excellon and a Gerber drill file both have it, and the pieces of a routed cut one by one;
/// [`SetRead::hole_statistics`] has the counts of the files.
pub fn of(design: &Design) -> Option<HoleStatistics> {
    let board = design.board.as_ref()?;
    let mut found = HoleStatistics::count(
        board.fabrication.hole_sources.clone(),
        &holes_of(board),
        board.copper_layers().len(),
    );
    found.note_lost(&design.diagnostics);
    if design.source.format == SourceFormat::Gerber && !board.holes.is_empty() {
        found.notes.push(Diagnostic::info(
            "gerber.statistics.merged-holes",
            "holes that a Gerber and an Excellon drill file both have count once, and a routed cut counts by its pieces",
        ));
    }
    Some(found)
}

/// The holes of a board with what its reader recorded of them.
fn holes_of(board: &Board) -> Vec<SourceHole> {
    let records: HashMap<Owner, &HoleRecord> = board
        .fabrication
        .holes
        .iter()
        .map(|r| (r.owner, r))
        .collect();
    let hole = |owner: Owner, drill: &Drill, at: Point, rotation: f64| {
        let silent = HoleRecord::new(owner);
        let record = records.get(&owner).map_or(&silent, |r| r);
        let centre = drill.center(at, rotation);
        let length = drill.slot_length.unwrap_or(drill.diameter);
        let half = Point::new(length.saturating_sub(drill.diameter).max(0) / 2, 0)
            .rotated(Point::ZERO, rotation + drill.slot_rotation);
        SourceHole {
            file: record.source,
            ends: [centre - half, centre + half],
            cut: None,
            diameter: drill.diameter,
            plated: drill.plated,
            plating: record.plating,
            layers: None,
            span: record.span,
            protection: ViaProtection::default(),
            basis: record.basis,
            has_finished: record.finished.is_some(),
            is_back_drill: record.function == Some(HoleFunction::BackDrill),
        }
    };
    let pads = board.pads.iter().enumerate().filter_map(|(i, pad)| {
        let drill = pad.drill.as_ref()?;
        Some(SourceHole {
            layers: pad.copper.filter(|_| drill.plated),
            ..hole(Owner::Pad(i), drill, pad.position, pad.rotation)
        })
    });
    let vias = board.vias.iter().enumerate().map(|(i, via)| {
        let drill = Drill {
            diameter: via.drill,
            plated: true,
            ..Drill::default()
        };
        SourceHole {
            layers: Some(via.span),
            protection: via.protection,
            ..hole(Owner::Via(i), &drill, via.position, 0.0)
        }
    });
    let free = board
        .holes
        .iter()
        .enumerate()
        .map(|(i, h): (usize, &Hole)| SourceHole {
            layers: h.span,
            protection: h.protection,
            ..hole(Owner::Hole(i), &h.drill, h.position, 0.0)
        });
    pads.chain(vias).chain(free).collect()
}
