//! Which layers of a board the files supply, and how its outline closes.

use std::collections::{BTreeMap, BTreeSet};

use ecad_model::board::Board;
use ecad_model::geometry::{BBox, Contour, Point, Size};
use ecad_model::layer::{Layer, Side};
use ecad_model::outline::DEFAULT_TOLERANCE;
use ecad_model::{Design, Diagnostic};
#[cfg(feature = "serde")]
use serde::{Deserialize, Serialize};

use super::note;
use crate::odb::{JobRead, is_flat, is_open};
use crate::{FileKind, ProfileReport, ProfileSource, SetRead};

/// How far a chord may be from its arc when contours are tested, nanometres.
const TOLERANCE: f64 = 1_000.0;
/// Most pairs of edges compared to find where the contours of a board cross themselves (about 0.1 s). Contours need a
/// few for each edge, unless many long edges lie beside each other.
const MAX_PAIRS: usize = 20_000_000;

/// What the files of a board supply of its layers and its profile.
#[derive(Debug, Clone, PartialEq, Default)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
#[cfg_attr(feature = "serde", serde(default))]
#[non_exhaustive]
pub struct LayerCoverage {
    /// The copper layers.
    pub copper: CopperCoverage,
    /// The files of the solder mask, on top and at the bottom.
    pub mask: [ArtworkCount; 2],
    /// Those of the legend.
    pub legend: [ArtworkCount; 2],
    /// Those of the paste.
    pub paste: [ArtworkCount; 2],
    /// The contours of the profile.
    pub profile: ProfileContours,
    /// The declared and the measured size.
    pub size: BoardSize,
    /// What the files do not tell, and why.
    pub notes: Vec<Diagnostic>,
}

/// Where a number of copper layers is declared.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
#[cfg_attr(feature = "serde", serde(rename_all = "snake_case"))]
#[non_exhaustive]
pub enum CountSource {
    /// The number of layers in the job file.
    JobFile,
    /// The copper layers in the stack-up of the job file, which gives no number.
    Stackup,
    /// The file function of the bottom copper, such as `Copper,L4,Bot`.
    Artwork,
    /// The matrix of an ODB++ job.
    Matrix,
}

/// Copper layers by their place from the top, counted from 1.
#[derive(Debug, Clone, PartialEq, Default)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
#[cfg_attr(feature = "serde", serde(default))]
#[non_exhaustive]
pub struct CopperCoverage {
    /// How many copper layers the files declare. `None` when nothing does.
    pub declared: Option<usize>,
    /// What declares them.
    pub declared_by: Option<CountSource>,
    /// How many are in the stack-up. `None` without one.
    pub stackup: Option<usize>,
    /// How many files draw copper.
    pub files: usize,
    /// How many places have a file.
    pub supplied: usize,
    /// How many places have a file with copper on it. A negative plane counts, since its copper is what it does not draw.
    pub nonempty: usize,
    /// The declared places without a file. `None` when no number is declared.
    pub missing: Option<Vec<usize>>,
    /// The places with more than one file.
    pub duplicates: Vec<DuplicatePosition>,
    /// The copper layers of the stack-up less the places with a file.
    pub stackup_difference: Option<i64>,
}

/// A copper layer that several files draw.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
pub struct DuplicatePosition {
    /// The place from the top, counted from 1.
    pub position: usize,
    /// How many files draw it.
    pub files: usize,
}

/// The files of one kind on one side.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
pub struct ArtworkCount {
    /// How many there are.
    pub supplied: usize,
    /// How many of them draw nothing. An empty mask file has no opening.
    pub empty: usize,
}

/// The contours of the profile.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
#[cfg_attr(feature = "serde", serde(default))]
#[non_exhaustive]
pub struct ProfileContours {
    /// What they were read from. `None` when the files have no profile.
    pub source: Option<ProfileSource>,
    /// Closed ones, cut-outs too.
    pub closed: usize,
    /// Drawings that do not close.
    pub open: usize,
    /// Closed drawings without an area. They are not among the closed ones.
    pub flat: usize,
    /// Contours of the board that cross or touch themselves. `None` when there are too many edges to compare.
    pub self_intersecting: Option<usize>,
}

/// Width and height, millimetres.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
pub struct Extent {
    /// Along X.
    pub width_mm: f64,
    /// Along Y.
    pub height_mm: f64,
}

impl From<Size> for Extent {
    fn from(size: Size) -> Self {
        Self {
            width_mm: size.width as f64 / 1e6,
            height_mm: size.height as f64 / 1e6,
        }
    }
}

/// The size of a board as declared and as drawn.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
#[cfg_attr(feature = "serde", serde(default))]
#[non_exhaustive]
pub struct BoardSize {
    /// That of the job file. `None` when it does not say.
    pub declared: Option<Extent>,
    /// That of the box around the closed contours, on the centre of the line. `None` without a closed one.
    pub measured: Option<Extent>,
    /// The measured size less the declared one.
    pub difference: Option<Extent>,
}

/// A file or matrix row that draws a layer.
struct Supplied {
    layer: Layer,
    /// The place of a copper layer from the top.
    position: Option<usize>,
    is_empty: bool,
}

/// What a set or a job says of itself.
struct Source<'a> {
    design: &'a Design,
    supplied: Vec<Supplied>,
    declared: Option<(usize, CountSource)>,
    stackup: Option<usize>,
    size: Option<Size>,
    profile: ProfileReport,
}

impl SetRead {
    /// How the layers and the profile that the files supply compare with what they declare. `None` without a board.
    ///
    /// ```
    /// use gerber_tools::{SetOptions, SourceBytes, read_set_with};
    ///
    /// let copper = b"%TF.FileFunction,Copper,L4,Bot*%%FSLAX46Y46*%%MOMM*%%ADD10C,1*%D10*X0Y0D03*M02*";
    /// let files = [SourceBytes { name: "bottom.gbr", data: copper }];
    /// let found = read_set_with(&files, &SetOptions::default()).layer_coverage().unwrap();
    /// assert_eq!((found.copper.declared, found.copper.supplied), (Some(4), 1));
    /// assert_eq!(found.copper.missing.unwrap(), [1, 2, 3]);
    /// ```
    pub fn layer_coverage(&self) -> Option<LayerCoverage> {
        let supplied = self.files.iter().filter_map(|file| {
            let FileKind::Gerber(layer) = file.kind else {
                return None;
            };
            Some(Supplied {
                layer: layer?,
                position: file.position.map(usize::from),
                is_empty: file.objects == 0 && !(file.negative && layer?.is_copper()),
            })
        });
        let bottom = self
            .files
            .iter()
            .filter(|file| matches!(file.kind, FileKind::Gerber(Some(Layer::BOTTOM_COPPER))));
        let level = |f: &str| crate::layers::copper_level(f).map(usize::from);
        let of_artwork = bottom.filter_map(|file| level(file.function.as_deref()?));
        let stackup = self.declared.stackup_copper;
        let declared = self.declared.layer_count.map(usize::from);
        let declared = declared
            .map(|n| (n, CountSource::JobFile))
            .or(stackup.map(|n| (n, CountSource::Stackup)))
            .or(of_artwork.max().map(|n| (n, CountSource::Artwork)));
        let source = Source {
            design: &self.design,
            supplied: supplied.collect(),
            declared,
            stackup,
            size: self.declared.size,
            profile: self.profile,
        };
        source.coverage()
    }
}

impl JobRead {
    /// How the layers of the step compare with those of the matrix. `None` without a board.
    pub fn layer_coverage(&self) -> Option<LayerCoverage> {
        let rows = || self.layers.iter().filter(|row| row.board);
        let supplied = rows().filter(|row| row.supplied).filter_map(|row| {
            Some(Supplied {
                layer: row.layer?,
                position: row.position,
                is_empty: row.objects == 0 && !(row.negative && row.position.is_some()),
            })
        });
        let copper = rows().filter(|row| row.position.is_some()).count();
        let source = Source {
            design: &self.design,
            supplied: supplied.collect(),
            declared: Some((copper, CountSource::Matrix)),
            stackup: Some(copper),
            size: None,
            profile: self.profile,
        };
        source.coverage()
    }
}

impl Source<'_> {
    fn coverage(&self) -> Option<LayerCoverage> {
        let board = self.design.board.as_ref()?;
        let mut notes = Vec::new();
        let sides = |layer: fn(Side) -> Layer| [Side::Top, Side::Bottom].map(|s| self.on(layer(s)));
        Some(LayerCoverage {
            copper: self.copper(&mut notes),
            mask: sides(Layer::SolderMask),
            legend: sides(Layer::Silkscreen),
            paste: sides(Layer::SolderPaste),
            profile: self.contours(board, &mut notes),
            size: self.size(board, &mut notes),
            notes,
        })
    }

    fn on(&self, layer: Layer) -> ArtworkCount {
        let files = || self.supplied.iter().filter(|s| s.layer == layer);
        ArtworkCount {
            supplied: files().count(),
            empty: files().filter(|s| s.is_empty).count(),
        }
    }

    fn copper(&self, notes: &mut Vec<Diagnostic>) -> CopperCoverage {
        // How many files each place has, and whether one of them draws something.
        let mut places: BTreeMap<usize, (usize, bool)> = BTreeMap::new();
        for file in &self.supplied {
            if let Some(position) = file.position {
                let place = places.entry(position).or_default();
                place.0 += 1;
                place.1 |= !file.is_empty;
            }
        }
        if self.declared.is_none() {
            notes.push(note(
                "layer-count",
                "No file declares the number of copper layers, so none can be missed.",
            ));
        }
        if self.stackup.is_none() {
            notes.push(note("no-stackup", "The files declare no stack-up."));
        }
        let supplied = places.len();
        let duplicates = places.iter().filter(|(_, (files, _))| *files > 1);
        let missing = |count| (1..=count).filter(|p| !places.contains_key(p)).collect();
        CopperCoverage {
            declared: self.declared.map(|(count, _)| count),
            declared_by: self.declared.map(|(_, source)| source),
            stackup: self.stackup,
            files: places.values().map(|(files, _)| files).sum(),
            supplied,
            nonempty: places.values().filter(|(_, draws)| *draws).count(),
            missing: self.declared.map(|(count, _)| missing(count)),
            duplicates: duplicates
                .map(|(&position, &(files, _))| DuplicatePosition { position, files })
                .collect(),
            stackup_difference: self.stackup.map(|n| n as i64 - supplied as i64),
        }
    }

    /// The closed contours of the board. The box that stands for an outline that does not close is none, and those of a
    /// job can be open or flat.
    fn read_contours<'b>(&self, board: &'b Board) -> impl Iterator<Item = &'b Contour> + Clone {
        let boxes = usize::from(self.profile.bounding_box);
        let all = board.outlines.iter().skip(boxes).chain(&board.cutouts);
        all.filter(|c| !is_open(c) && !is_flat(c))
    }

    fn contours(&self, board: &Board, notes: &mut Vec<Diagnostic>) -> ProfileContours {
        let mut left = MAX_PAIRS;
        let crossing = self
            .read_contours(board)
            .map(|c| crosses_itself(c, &mut left));
        let crossing: Option<Vec<bool>> = crossing.collect();
        if crossing.is_none() {
            notes.push(note(
                "profile-too-large",
                "The profile has too many edges to look for crossings.",
            ));
        }
        ProfileContours {
            source: self.profile.source,
            closed: self.read_contours(board).count(),
            open: self.profile.open,
            flat: self.profile.flat,
            self_intersecting: crossing.map(|c| c.into_iter().filter(|&c| c).count()),
        }
    }

    fn size(&self, board: &Board, notes: &mut Vec<Diagnostic>) -> BoardSize {
        if self.size.is_none() {
            notes.push(note(
                "no-size",
                "The files do not state the size of the board.",
            ));
        }
        let mut bounds = BBox::EMPTY;
        for contour in self.read_contours(board) {
            bounds.union(&contour.bbox());
        }
        if bounds.is_empty() {
            notes.push(note(
                "no-profile",
                "No contour of a profile closes, so the size cannot be measured.",
            ));
        }
        let measured = (!bounds.is_empty()).then(|| Size {
            width: bounds.width(),
            height: bounds.height(),
        });
        let difference = measured.zip(self.size).map(|(m, d)| Size {
            width: m.width - d.width,
            height: m.height - d.height,
        });
        BoardSize {
            declared: self.size.map(Extent::from),
            measured: measured.map(Extent::from),
            difference: difference.map(Extent::from),
        }
    }
}

/// Whether two edges of a contour that do not follow each other meet. `None` once `left` pairs were compared.
fn crosses_itself(contour: &Contour, left: &mut usize) -> Option<bool> {
    let mut points = contour.flatten(TOLERANCE);
    points.dedup();
    // The end may miss the start by a little, or go past it.
    let is_start = |points: &[Point]| {
        let ends = points.first().zip(points.last());
        ends.is_some_and(|(a, b)| a.distance(*b) <= DEFAULT_TOLERANCE as f64)
    };
    while points.len() > 1 && is_start(&points) {
        points.pop();
    }
    let count = points.len();
    if count < 4 {
        return Some(false);
    }
    let next = points.iter().skip(1).chain(points.first());
    let edges: Vec<[Point; 2]> = points.iter().zip(next).map(|(&a, &b)| [a, b]).collect();
    let low = |[a, b]: [Point; 2]| a.x.min(b.x);
    let mut order: Vec<(usize, [Point; 2])> = edges.into_iter().enumerate().collect();
    order.sort_unstable_by_key(|&(i, edge)| (low(edge), i));
    // The edges that reach to the right of the start of the current one, by that end.
    let mut open: BTreeSet<(i64, usize)> = BTreeSet::new();
    let mut by_index = vec![[Point::ZERO; 2]; count];
    for (i, edge) in order {
        while open.first().is_some_and(|&(end, _)| end < low(edge)) {
            open.pop_first();
        }
        *left = left.checked_sub(open.len())?;
        for &(_, other) in &open {
            let follows = (i + 1) % count == other || (other + 1) % count == i;
            if !follows && by_index.get(other).is_some_and(|&o| meet(edge, o)) {
                return Some(true);
            }
        }
        if let Some(slot) = by_index.get_mut(i) {
            *slot = edge;
        }
        open.insert((edge[0].x.max(edge[1].x), i));
    }
    Some(false)
}

/// Whether two segments share a point.
fn meet([a, b]: [Point; 2], [c, d]: [Point; 2]) -> bool {
    let apart = |a: i64, b: i64, c: i64, d: i64| a.max(b) < c.min(d) || c.max(d) < a.min(b);
    if apart(a.x, b.x, c.x, d.x) || apart(a.y, b.y, c.y, d.y) {
        return false;
    }
    let turn = |p: Point, q: Point, r: Point| {
        let side = |a: i64, b: i64| i128::from(b) - i128::from(a);
        (side(p.x, q.x) * side(p.y, r.y) - side(p.y, q.y) * side(p.x, r.x)).signum()
    };
    // Of two boxes that meet, segments on both sides of each other's line cross, and those on one line touch.
    turn(a, b, c) * turn(a, b, d) <= 0 && turn(c, d, a) * turn(c, d, b) <= 0
}
