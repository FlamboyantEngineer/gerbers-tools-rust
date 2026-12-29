//! Which layers of a board the files supply, and how its outline closes.

use std::collections::{BTreeMap, BTreeSet};

use ecad_model::board::Board;
use ecad_model::geometry::{BBox, Contour, Point, Size};
use ecad_model::layer::{Layer, Side};
use ecad_model::outline::DEFAULT_TOLERANCE;
use ecad_model::{Design, Diagnostic, Severity};
#[cfg(feature = "serde")]
use serde::{Deserialize, Serialize};

use super::{BoardStatistics, Measurements, Prepared, Provenance, note};
use crate::odb::{JobRead, is_flat, is_open};
use crate::{FileKind, ProfileReport, ProfileSource, SetRead};

/// How far a chord may be from its arc when contours are tested, nanometres.
const TOLERANCE: f64 = 1_000.0;
/// Most pairs of edges compared to find where the contours of a board cross themselves (about 0.1 s). Contours need a
/// few for each edge, unless many long edges lie beside each other.
const MAX_PAIRS: usize = 20_000_000;
/// The largest area that is still none, square millimetres.
const LEAST_AREA_MM2: f64 = 1e-6;
/// What rounded corners can leave along the wall of a hole that takes away a shape of its own size, millimetres. It is
/// three times what a board of 400 mm leaves.
const SLIVER_MM: f64 = 2.5e-7;
/// Problems of a Gerber file, of the area `gerber.gerber`, that leave all it draws on the board.
const HARMLESS: [&str; 2] = ["modal-operation", "unmatched-region-end"];
/// Problems of a job after which objects are missing, or clear ones do not erase what they should.
const INCOMPLETE: [&str; 12] = [
    "odb.features.bad-record",
    "odb.features.barcode",
    "odb.features.line-symbol",
    "odb.features.negative-text",
    "odb.features.symbol-index",
    "odb.features.unclosed-surface",
    "odb.features.unknown-record",
    "odb.job.damaged-file",
    "odb.job.too-large",
    "odb.job.unreadable-file",
    "odb.layers.negative-land",
    "odb.symbols.",
];
/// Notes of the shared statistics on objects that have no area there.
const UNMEASURED: [&str; 2] = ["model.statistics.text", "model.statistics.unfilled-zone"];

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
    /// What the layers have inside the profile. `None` from the methods that measure no areas.
    pub resolved: Option<ResolvedCoverage>,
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
    /// How many files are for copper, also ones that draw nothing.
    pub files: usize,
    /// How many of these files draw something, by the rule of `nonempty`. Also two of one place count here.
    pub drawing_files: usize,
    /// How many places have a file.
    pub supplied: usize,
    /// How many places have a file that draws copper, also where a clear object erases it or it lies beside the board:
    /// [`ResolvedCoverage`] tells what is left. A negative plane counts, since its copper is what it does not draw.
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

/// What the layers with a file have inside the profile of the board, by the areas of the shared statistics.
#[derive(Debug, Clone, PartialEq, Default)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
#[cfg_attr(feature = "serde", serde(default))]
#[non_exhaustive]
pub struct ResolvedCoverage {
    /// The places of the copper layers. One that several files draw has an area when one of its layers has.
    pub copper: ResolvedCount,
    /// The sides of the solder mask, by their openings.
    pub mask: ResolvedCount,
    /// Those of the legend.
    pub legend: ResolvedCount,
    /// Those of the paste.
    pub paste: ResolvedCount,
    /// Each layer with a file: copper from the top, then mask, legend and paste.
    pub layers: Vec<ResolvedLayer>,
    /// How the profile is known. `Inferred` for mechanical layer 1, and where the drawings do not close.
    pub profile: Provenance,
    /// Whether drilled holes are taken out, as [`StatisticsOptions::subtract_holes`](super::StatisticsOptions) says.
    pub holes_subtracted: bool,
}

/// Layers with a file by whether something of them is left inside the profile. The three numbers add up to the layers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
#[cfg_attr(feature = "serde", serde(default))]
#[non_exhaustive]
pub struct ResolvedCount {
    /// How many have an area.
    pub nonzero: usize,
    /// How many have none.
    pub zero: usize,
    /// For how many it is not known.
    pub unavailable: usize,
}

/// What one layer has inside the profile.
#[derive(Debug, Clone, Copy, PartialEq)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
#[non_exhaustive]
pub struct ResolvedLayer {
    /// The layer.
    pub layer: Layer,
    /// The place of a copper layer from the top, counted from 1. `None` for the others.
    pub position: Option<usize>,
    /// The copper, the openings of the mask, the ink or the paste, square millimetres. `None` when it is not known.
    pub area_mm2: Option<f64>,
    /// Objects were not read or have no area here, so another area is possible. This is set for all layers when the
    /// note of the reader names none.
    pub is_partial: bool,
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
struct Supplied<'a> {
    name: &'a str,
    layer: Layer,
    /// The place of a copper layer from the top.
    position: Option<usize>,
    is_empty: bool,
    /// Whether it is a negative image and its layer has no use for one.
    is_turned: bool,
}

/// What a set or a job says of itself.
struct Source<'a> {
    design: &'a Design,
    supplied: Vec<Supplied<'a>>,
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
        self.source().coverage()
    }

    /// [`layer_coverage`](Self::layer_coverage) with [`LayerCoverage::resolved`]: how many layers have an area inside the
    /// profile. `measurements` are those of `prepared`, so that areas which the caller needs too are worked out once.
    ///
    /// ```
    /// use gerber_tools::statistics::StatisticsOptions;
    /// use gerber_tools::{SetOptions, SourceBytes, read_set_with};
    ///
    /// let edge = b"%FSLAX46Y46*%%MOMM*%%ADD10C,0.1*%D10*X0Y0D02*X9000000D01*Y9000000D01*X0D01*Y0D01*M02*";
    /// let erased = b"%FSLAX46Y46*%%MOMM*%%ADD10C,1*%D10*X5000000Y5000000D03*%LPC*%D03*M02*";
    /// let files = [("b-Edge_Cuts.gbr", &edge[..]), ("b-F_Cu.gbr", &erased[..])];
    /// let files = files.map(|(name, data)| SourceBytes { name, data });
    /// let set = read_set_with(&files, &SetOptions::default());
    /// let prepared = set.prepare(&StatisticsOptions::default()).unwrap();
    /// let found = set.layer_coverage_with(&prepared, &prepared.measurements()).unwrap();
    /// let left = found.resolved.unwrap().copper;
    /// assert_eq!((found.copper.nonempty, left.nonzero, left.zero), (1, 0, 1));
    /// ```
    pub fn layer_coverage_with(
        &self,
        prepared: &Prepared<'_>,
        measurements: &Measurements<'_>,
    ) -> Option<LayerCoverage> {
        self.source().measured(prepared, measurements)
    }

    fn source(&self) -> Source<'_> {
        let supplied = self.files.iter().filter_map(|file| {
            let FileKind::Gerber(layer) = file.kind else {
                return None;
            };
            Some(Supplied {
                name: &file.name,
                layer: layer?,
                position: file.position.map(usize::from),
                is_empty: file.objects == 0 && !(file.negative && layer?.is_copper()),
                // A mask file shows the openings, which is the negative image of the mask.
                is_turned: file.negative
                    && !matches!(layer?, Layer::Copper(_) | Layer::SolderMask(_)),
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
        Source {
            design: &self.design,
            supplied: supplied.collect(),
            declared,
            stackup,
            size: self.declared.size,
            profile: self.profile,
        }
    }
}

impl JobRead {
    /// How the layers of the step compare with those of the matrix. `None` without a board.
    pub fn layer_coverage(&self) -> Option<LayerCoverage> {
        self.source().coverage()
    }

    /// [`layer_coverage`](Self::layer_coverage) with [`LayerCoverage::resolved`], as
    /// [`SetRead::layer_coverage_with`] gives it.
    pub fn layer_coverage_with(
        &self,
        prepared: &Prepared<'_>,
        measurements: &Measurements<'_>,
    ) -> Option<LayerCoverage> {
        self.source().measured(prepared, measurements)
    }

    fn source(&self) -> Source<'_> {
        let rows = || self.layers.iter().filter(|row| row.board);
        let supplied = rows().filter(|row| row.supplied).filter_map(|row| {
            Some(Supplied {
                name: &row.name,
                layer: row.layer?,
                position: row.position,
                is_empty: row.objects == 0 && !(row.negative && row.position.is_some()),
                is_turned: row.negative && row.position.is_none(),
            })
        });
        let copper = rows().filter(|row| row.position.is_some()).count();
        Source {
            design: &self.design,
            supplied: supplied.collect(),
            declared: Some((copper, CountSource::Matrix)),
            stackup: Some(copper),
            size: None,
            profile: self.profile,
        }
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
            resolved: None,
            notes,
        })
    }

    fn measured(
        &self,
        prepared: &Prepared<'_>,
        measurements: &Measurements<'_>,
    ) -> Option<LayerCoverage> {
        let mut found = self.coverage()?;
        found.resolved = Some(self.resolved(prepared, measurements, &mut found.notes));
        Some(found)
    }

    fn resolved(
        &self,
        prepared: &Prepared<'_>,
        measurements: &Measurements<'_>,
        notes: &mut Vec<Diagnostic>,
    ) -> ResolvedCoverage {
        let sides = |layer: fn(Side) -> Layer| [Side::Top, Side::Bottom].map(layer);
        let [masks, legends, pastes] =
            [Layer::SolderMask, Layer::Silkscreen, Layer::SolderPaste].map(sides);
        let coatings = [masks, legends, pastes].concat();
        let has = |layer: Layer| self.supplied.iter().any(|s| s.layer == layer);
        let copper = self
            .supplied
            .iter()
            .filter_map(|s| Some((s.position?, s.layer)));
        let copper: BTreeSet<(usize, Layer)> = copper.collect();
        let copper = copper
            .into_iter()
            .map(|(place, layer)| (Some(place), layer));
        let coatings = coatings.into_iter().filter(|&l| has(l));
        let listed = copper.chain(coatings.map(|l| (None, l)));

        let areas = SharedAreas::of(measurements, pastes.into_iter().any(has));
        let profile = self.profile_provenance(prepared.board(), &areas);
        if profile == Provenance::Unavailable {
            let message =
                "The board has no profile, so nothing tells what the layers have inside it.";
            notes.push(note("unbounded-layers", message));
        }
        let layers = listed.map(|(position, layer)| {
            let row = ResolvedLayer {
                layer,
                position,
                area_mm2: None,
                is_partial: self.is_partial(prepared.board(), layer, &areas),
            };
            if profile == Provenance::Unavailable {
                return row;
            }
            let area = areas.on(layer).filter(|_| !self.is_turned(prepared, layer));
            // Nothing tells whether what is missing would have an area.
            let area_mm2 = area.filter(|&a| a > 0.0 || !row.is_partial);
            let (code, message) = match (area_mm2, area) {
                (Some(_), _) if row.is_partial => (
                    "partial-layer",
                    "Objects may be missing on this layer. Its area is that of the others.",
                ),
                (Some(_), _) => return ResolvedLayer { area_mm2, ..row },
                (None, Some(_)) => (
                    "unmeasured-layer",
                    "Objects may be missing on this layer, and the others have no area.",
                ),
                (None, None) => (
                    "unmeasured-layer",
                    "The image of this layer is negative, or it has no measured area.",
                ),
            };
            notes.push(note(code, message).on_layer(prepared.board().layer_name(layer)));
            ResolvedLayer { area_mm2, ..row }
        });
        let layers: Vec<ResolvedLayer> = layers.collect();
        let on = |sides: [Layer; 2]| {
            let own = layers.iter().filter(move |row| sides.contains(&row.layer));
            ResolvedCount::of(own.map(|row| (row.layer, row.area_mm2)))
        };
        let places = layers
            .iter()
            .filter_map(|row| Some((row.position?, row.area_mm2)));
        ResolvedCoverage {
            copper: ResolvedCount::of(places),
            mask: on(masks),
            legend: on(legends),
            paste: on(pastes),
            profile,
            holes_subtracted: prepared.options().subtract_holes,
            layers,
        }
    }

    fn profile_provenance(&self, board: &Board, areas: &SharedAreas) -> Provenance {
        let is_closed_by_reader = self.profile.bounding_box || board.outlines.iter().any(is_open);
        match self.profile.source {
            _ if areas.summary.board_mm2.is_none() => Provenance::Unavailable,
            Some(ProfileSource::Profile | ProfileSource::Netlist) if !is_closed_by_reader => {
                Provenance::Stated
            }
            _ => Provenance::Inferred,
        }
    }

    /// Whether a layer is a negative image that the shared statistics measure as a positive one.
    fn is_turned(&self, prepared: &Prepared<'_>, layer: Layer) -> bool {
        // They turn no paste.
        let is_known = prepared.options().inverted.contains(&layer);
        let is_measured = is_known && !matches!(layer, Layer::SolderPaste(_));
        !is_measured
            && self
                .supplied
                .iter()
                .any(|s| s.layer == layer && s.is_turned)
    }

    /// Whether objects of a layer were not read, or have no area in the shared statistics.
    fn is_partial(&self, board: &Board, layer: Layer, areas: &SharedAreas) -> bool {
        let name = board.layer_name(layer);
        let is_unmeasured =
            |d: &Diagnostic| UNMEASURED.contains(&&*d.code) && d.layer.as_deref() == Some(&*name);
        let files = || self.supplied.iter().filter(|s| s.layer == layer);
        let is_unread =
            |d: &Diagnostic| is_incomplete(d) && files().any(|file| concerns(d, file.name));
        areas.notes().any(is_unmeasured) || self.design.diagnostics.iter().any(is_unread)
    }

    fn on(&self, layer: Layer) -> ArtworkCount {
        let files = || self.supplied.iter().filter(|s| s.layer == layer);
        ArtworkCount {
            supplied: files().count(),
            empty: files().filter(|s| s.is_empty).count(),
        }
    }

    fn copper(&self, notes: &mut Vec<Diagnostic>) -> CopperCoverage {
        // How many files each place has, and how many of them draw something.
        let mut places: BTreeMap<usize, (usize, usize)> = BTreeMap::new();
        for file in &self.supplied {
            if let Some(position) = file.position {
                let place = places.entry(position).or_default();
                place.0 += 1;
                place.1 += usize::from(!file.is_empty);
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
            drawing_files: places.values().map(|(_, drawing)| drawing).sum(),
            supplied,
            nonempty: places.values().filter(|(_, drawing)| *drawing > 0).count(),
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

impl ResolvedCount {
    /// Counts the places among `areas`, where one place can have several.
    fn of<P: Ord>(areas: impl Iterator<Item = (P, Option<f64>)>) -> Self {
        let mut places: BTreeMap<P, (bool, bool)> = BTreeMap::new();
        for (place, area) in areas {
            let (has_area, is_unknown) = places.entry(place).or_default();
            *has_area |= area.is_some_and(|a| a > 0.0);
            *is_unknown |= area.is_none();
        }
        let mut count = Self::default();
        for place in places.values() {
            match place {
                (true, _) => count.nonzero += 1,
                (false, true) => count.unavailable += 1,
                (false, false) => count.zero += 1,
            }
        }
        count
    }
}

/// The areas of the shared statistics that belong to the layers.
struct SharedAreas {
    summary: BoardStatistics,
    paste: super::paste::PasteSurfaces,
    /// The largest area that rounding can leave of nothing.
    noise_mm2: f64,
}

impl SharedAreas {
    fn of(measurements: &Measurements<'_>, has_paste: bool) -> Self {
        let summary = measurements.summary();
        // The options may keep the holes, which leaves less to rounding.
        let walls = summary.drills.iter().map(|d| {
            let length = d.slot_length.unwrap_or(d.diameter) - d.diameter;
            let round = d.diameter as f64 * std::f64::consts::PI;
            (round + 2.0 * length as f64) / 1e6 * d.count as f64
        });
        let noise_mm2 = LEAST_AREA_MM2 + SLIVER_MM * walls.sum::<f64>();
        // Paste is in no summary.
        let paste = has_paste && summary.board_mm2.is_some();
        let paste = paste.then(|| measurements.paste_surfaces());
        Self {
            summary,
            paste: paste.unwrap_or_default(),
            noise_mm2,
        }
    }

    /// The area of a layer, or 0 where only rounding leaves one.
    fn on(&self, layer: Layer) -> Option<f64> {
        let area = self.measured(layer)?;
        Some(if area > self.noise_mm2 { area } else { 0.0 })
    }

    fn measured(&self, layer: Layer) -> Option<f64> {
        match layer {
            Layer::SolderMask(side) => self.summary.solder_mask[side as usize]?.uncovered_mm2,
            Layer::Silkscreen(side) => Some(self.summary.silkscreen[side as usize]?.covered_mm2),
            Layer::SolderPaste(side) => Some(self.paste.sides[side as usize]?.covered_mm2),
            _ => {
                let copper = self.summary.copper.iter().find(|c| c.layer == layer)?;
                Some(copper.surface?.covered_mm2)
            }
        }
    }

    fn notes(&self) -> impl Iterator<Item = &Diagnostic> {
        self.summary.notes.iter().chain(&self.paste.notes)
    }
}

/// Whether a problem of reading leaves objects out.
fn is_incomplete(problem: &Diagnostic) -> bool {
    if let Some(code) = problem.code.strip_prefix("gerber.gerber.") {
        return problem.severity != Severity::Info && !HARMLESS.contains(&code);
    }
    INCOMPLETE.iter().any(|code| problem.code.starts_with(code))
}

/// Whether a problem of reading can be about the file or matrix row `name`: it names it, or no other.
fn concerns(problem: &Diagnostic, name: &str) -> bool {
    if let Some(named) = problem.file.as_ref().or(problem.layer.as_ref()) {
        return named == name || problem.items.iter().any(|item| item == name);
    }
    let folder = format!("/layers/{}/", name.to_ascii_lowercase());
    let mut paths = problem
        .items
        .iter()
        .filter(|item| item.contains("/layers/"));
    paths.clone().next().is_none() || paths.any(|path| path.contains(&folder))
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
