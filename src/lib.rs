//! Reads fabrication outputs into the format-neutral [`ecad_model`] board, so they show in the
//! same viewer as a KiCad or Altium board: Gerber (RS-274X with X2 attributes), Excellon
//! drill files, IPC-D-356 netlists, and ODB++ jobs.
//!
//! # Reading a board
//!
//! | You have | Call |
//! | --- | --- |
//! | the files of one board | [`read_set`] |
//! | one file | [`read_file`] |
//! | a folder with any number of boards, with or without job files (`.gbrjob`) | [`group_files`], then [`open_group`] for one of its groups, which reads its files one by one |
//! | a group whose files are in memory | [`read_group`] |
//! | an ODB++ archive or folder | [`odb::read_archive`] or [`odb::read_files`], [`odb::open_job`] for a [source of files](ecad_model::files::SourceFiles) |
//!
//! These are short for [`read_set_with`] and [`open_group_with`], which also take what the caller
//! knows about the files ([`SetOptions`]: a layer, a number format, lower limits), and tell what
//! each file was read as ([`SetRead`]).
//!
//! Files as they are stored, which need not be UTF-8, are given as [`SourceBytes`].
//!
//! All give an [`ecad_model::Design`]: the board in `board`, and every problem in `diagnostics`
//! with a stable code. Only a group or an ODB++ job can fail as a whole, with an [`Error`]. In a
//! set, each Gerber file becomes the graphics of one board layer, identified from its X2
//! `FileFunction` attribute or, failing that, its file name. Drill files become holes. The
//! profile layer becomes the board outline. An IPC-D-356 netlist gives the copper its nets.
//!
//! ```
//! use ecad_model::Layer;
//! use gerber_tools::{SourceFile, read_set};
//!
//! let copper = "%FSLAX46Y46*%%MOMM*%%ADD10C,1.6*%D10*X5000000Y2000000D03*M02*";
//! let drill = "M48\nMETRIC\nT1C0.8\n%\nT1\nX5.0Y2.0\nM30\n";
//! let design = read_set(&[
//!     SourceFile { name: "board-F_Cu.gbr", text: copper },
//!     SourceFile { name: "board-PTH.drl", text: drill },
//! ]);
//! let board = design.board.unwrap();
//! assert_eq!(board.graphics[0].layer, Layer::TOP_COPPER);
//! // Nanometres.
//! assert_eq!(board.holes[0].drill.diameter, 800_000);
//! assert!(board.holes[0].drill.plated);
//! assert!(design.diagnostics.is_empty());
//! ```
//!
//! # Reading one format
//!
//! [`gerber`], [`excellon`], [`ipc356`] and [`job`] read a single file into its own types, without
//! a board. [`layers`] tells what a file is, and [`role_of_name`] what its name says before it
//! is opened. [`odb::archive`] unpacks archives in memory. A
//! [`Warning`] is one problem these report.
//!
//! # Statistics
//!
//! [`statistics::of`] gives what a board house asks about a design that was read: areas of copper, exposed copper,
//! solder mask and silkscreen, the drill list, the holes to plug, the finished thickness and the layers of the build.
//! [`statistics::details`] adds all other figures of the shared model, such as widths, clearances, rings, openings,
//! nets and mass. [`SetRead::layer_coverage`] and [`odb::JobRead::layer_coverage`] compare the files with what they
//! declare. [`SetRead::layer_coverage_with`] and [`odb::JobRead::layer_coverage_with`] do so with the areas of a
//! [`statistics::Prepared`] board that is measured already. [`SetRead::netlist_coverage`] and [`odb::JobRead::netlist_coverage`] tell how much of a reference
//! netlist was compared.
//!
//! # Conventions
//!
//! Lengths are integer nanometres, Y up, angles in degrees counter-clockwise. Input is taken
//! from memory only, so the crate also runs in a browser. Damaged input never panics, and what
//! a small file can expand to is bounded. The requirements, limits and all diagnostic codes are
//! in the [specification](https://github.com/FlamboyantEngineer/gerbers-tools-rust/tree/main/specs).

#![cfg_attr(
    not(test),
    warn(
        clippy::print_stderr,
        clippy::print_stdout,
        clippy::unwrap_in_result,
        clippy::unwrap_used
    )
)]
#![forbid(unsafe_code)]

mod aperture;
mod error;
pub mod excellon;
mod fabrication;
mod flash;
pub mod gerber;
#[cfg(test)]
#[path = "../tests/support/gerber_macro.rs"]
mod gerber_macro;
mod groups;
pub mod ipc356;
pub mod job;
pub mod layers;
mod netlist;
pub mod odb;
mod protection;
mod set;
mod source;
pub mod statistics;
#[cfg(test)]
mod summary;
pub mod warning;
pub mod write;

use std::collections::hash_map::Entry;

use ecad_model::board::{
    Board, Drill, Graphic, Hole, NetId, NetInterner, TestPoint, ViaProtection,
};
use ecad_model::fabrication::{DiameterBasis, Evidence, HoleFunction, HoleRecord};
use ecad_model::geometry::{BBox, Contour, Coord, PathSegment, Point, Shape, Stroke};
use ecad_model::layer::{Layer, LayerInfo, LayerSpan, Side, StackMaterial};
use ecad_model::outline;
use ecad_model::{Design, Diagnostic, Owner, SourceFormat};
use excellon::HoleFacts;
use fabrication::{LandFinder, stronger};
use job::{Job, JobFile};
use protection::{Mark, Marks};
use statistics::holes::{HoleStatistics, SAME_DIAMETER, SAME_PLACE, SourceHole};

pub use error::{Error, FileFault, JobProblem};
pub use netlist::{
    CheckCoverage, CheckedNetlist, NetPlace, NetlistFormat, NetlistPoint, NetlistReport, Open,
    Placement, Short, SplitObject,
};
pub use warning::Warning;

pub use groups::{
    GerberGroup, group_files, group_files_with, open_group, open_group_with, read_group,
};
pub use layers::{FileKind, FileRole, identify, identify_bytes, role_of_name};
pub use set::{
    DeclaredBoard, FileHint, FileReport, Limits, ProfileReport, ProfileSource, SetOptions, SetRead,
};

/// What is read can be handed to another thread.
const _: fn() = || {
    fn shared<T: Send + Sync>() {}
    shared::<gerber::Image>();
    shared::<excellon::DrillFile>();
    shared::<ipc356::Netlist>();
    shared::<Job>();
    shared::<GerberGroup>();
    shared::<SetRead>();
    shared::<Error>();
};

/// The README's examples, compiled as doctests.
#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct Readme;

/// One input file: its name and contents.
#[derive(Debug, Clone, Copy)]
pub struct SourceFile<'a> {
    /// File name, used to identify the layer when the file has no X2 attributes.
    pub name: &'a str,
    /// File text. Give bytes that may not be UTF-8 as [`SourceBytes`]: a replacement character
    /// can make one net of two.
    pub text: &'a str,
}

/// One input file as it is stored: its name and bytes. The formats are ASCII; names in them are
/// read as UTF-8, or as Latin-1 when the file is not valid UTF-8.
#[derive(Debug, Clone, Copy)]
pub struct SourceBytes<'a> {
    /// File name, used to identify the layer when the file has no X2 attributes.
    pub name: &'a str,
    /// File contents.
    pub data: &'a [u8],
}

impl<'a> From<SourceFile<'a>> for SourceBytes<'a> {
    fn from(file: SourceFile<'a>) -> Self {
        Self {
            name: file.name,
            data: file.text.as_bytes(),
        }
    }
}

/// Reads a set of Gerber and drill files as one board.
///
/// The order of the files does not matter, except that it is the order of the layer list. Their
/// names matter: they identify layers, plating and layer pairs where the files do not say
/// ([`layers`]). An IPC-D-356 netlist among them gives the copper its nets ([`ipc356`]).
///
/// Files that are none of these are skipped with a diagnostic, job files (`.gbrjob`) too: use
/// [`read_group`] for those. Unidentified Gerber layers are kept as user layers, named after
/// their file. The design always has a board, empty when nothing could be read.
///
/// ```
/// use gerber_tools::{SourceFile, read_set};
///
/// let design = read_set(&[SourceFile { name: "notes.txt", text: "hello" }]);
/// assert_eq!(design.diagnostics[0].code, "gerber.layers.unknown-file");
/// assert!(design.board.unwrap().graphics.is_empty());
/// ```
pub fn read_set<'a, F>(files: &[F]) -> Design
where
    F: Copy + Into<SourceBytes<'a>>,
{
    let files: Vec<SourceBytes<'a>> = files.iter().map(|&f| f.into()).collect();
    read_set_with(&files, &SetOptions::default()).design
}

/// [`read_set`] with what the caller knows about the files. The result also tells what each file
/// was read as.
///
/// ```
/// use ecad_model::Layer;
/// use gerber_tools::{FileHint, FileKind, SetOptions, SourceBytes, read_set_with};
///
/// let data = b"%FSLAX46Y46*%%MOMM*%%ADD10C,1.6*%D10*X5000000Y2000000D03*M02*";
/// let inner = Layer::Copper(1);
/// let hint = FileHint { layer: Some(inner), ..FileHint::default() };
/// let options = SetOptions::default().with_hint("L2_GND.art", hint);
/// let set = read_set_with(&[SourceBytes { name: "L2_GND.art", data }], &options);
/// assert_eq!(set.files[0].kind, FileKind::Gerber(Some(inner)));
/// assert_eq!(set.design.board.unwrap().graphics[0].layer, inner);
/// ```
pub fn read_set_with(files: &[SourceBytes<'_>], options: &SetOptions) -> SetRead {
    let name = files.first().map_or("gerbers", |f| f.name);
    let mut set = SetReader::new(name, options);
    let bytes = files
        .iter()
        .fold(0usize, |n, f| n.saturating_add(f.data.len()));
    set.budget.allow(bytes);
    for file in files {
        let input = InputFile {
            name: file.name,
            path: file.name,
            job: None,
        };
        set.add(input, file.data);
    }
    set.finish(&Job::default())
}

/// The first user layer number given to unidentified artwork; lower ones are KiCad's
/// `Dwgs`, `Cmts`, `Eco1` and `Eco2` layers.
pub(crate) const FIRST_FREE_USER_LAYER: u8 = 4;

/// One Gerber file after plotting.
struct Artwork<'a> {
    order: usize,
    name: &'a str,
    /// The name as the caller gave it, for diagnostics.
    path: &'a str,
    layer: Layer,
    /// Whether the caller chose the layer, which then keeps its number.
    fixed: bool,
    /// Where an inner copper index came from, for renumbering: a Protel plane (`.GP<n>`).
    plane: bool,
    /// A negative copper image (a plane).
    negative: bool,
    /// A non-copper image whose polarity is not drawn as the file means it.
    polarity_warning: Option<(&'static str, &'static str)>,
    function: Option<String>,
    /// Set for a layer that marks protected vias.
    mark: Option<Mark>,
    hint: FileHint,
    image: gerber::Image,
    /// The flashes of the image that can be lands.
    flashes: Vec<flash::Flashed>,
}

/// One drill file, Excellon or Gerber.
struct Drills<'a> {
    order: usize,
    holes: Vec<excellon::Drilled>,
    /// One for each hole.
    facts: Vec<HoleFacts>,
    layers: DrillLayers,
    /// How `layers` are known.
    span_known: Evidence,
    name: &'a str,
    path: &'a str,
    format: Option<excellon::Format>,
    format_assumed: bool,
    /// From a Gerber drill file: dropped where an Excellon file has the same hole.
    from_gerber: bool,
    /// An Excellon file that declares no number format: what is needed to read it again with
    /// another one.
    guessed: Option<Guessed<'a>>,
}

/// Numbered drill pairs need the final stack depth to identify bottom
/// copper. KiCad's named pairs identify bottom copper directly. A pair read
/// only from a file name (`board-1-2.drl`) never sets the stack depth: it is
/// kept when the copper of the set has both layers, else the file is
/// through-hole (a date or a revision in the name).
#[derive(Clone, Copy)]
enum DrillLayers {
    Through,
    Numbered(u8, u8),
    FromName(u8, u8),
    Named(LayerSpan),
}

impl DrillLayers {
    /// The pair a caller gave.
    fn given((a, b): (u8, u8)) -> Self {
        Self::Numbered(a.min(b), a.max(b))
    }

    fn new(pair: Option<(u8, u8)>, pair_from_name: bool, name: &str) -> Self {
        if let Some((a, b)) = pair {
            if pair_from_name {
                Self::FromName(a, b)
            } else {
                Self::Numbered(a, b)
            }
        } else if let Some(span) = layers::kicad_drill_span(name) {
            Self::Named(span)
        } else {
            Self::Through
        }
    }

    /// How the layers are known. A name alone is a guess, and a set still has to confirm one with numbers.
    fn evidence(self) -> Evidence {
        match self {
            Self::Numbered(..) => Evidence::Stated,
            Self::Named(_) => Evidence::Inferred,
            Self::Through | Self::FromName(..) => Evidence::Unknown,
        }
    }

    fn minimum_count(self) -> u8 {
        match self {
            Self::Through | Self::FromName(..) => 0,
            Self::Numbered(_, b) => b,
            Self::Named(span) => [span.from, span.to]
                .into_iter()
                .map(|l| match l {
                    Layer::BOTTOM_COPPER => 2,
                    Layer::Copper(n) => n.saturating_add(2),
                    _ => 0,
                })
                .max()
                .unwrap_or(0),
        }
    }

    fn span(self, count: u8) -> Option<LayerSpan> {
        let span = match self {
            Self::Through => return None,
            Self::Numbered(a, b) | Self::FromName(a, b) => LayerSpan {
                from: copper_number(a, count),
                to: copper_number(b, count),
            },
            Self::Named(span) => span,
        };
        (span != LayerSpan::THROUGH).then_some(span)
    }
}

/// An Excellon file read with an assumed number format.
struct Guessed<'a> {
    name: &'a str,
    /// A copy, because the set does not keep the bytes of its files.
    data: Vec<u8>,
    job_function: Option<&'a str>,
    plated: Option<bool>,
    format: excellon::Format,
    /// Most holes it could give when it was read.
    max_holes: usize,
    /// Where its diagnostics are in `Design::diagnostics`.
    diagnostics: std::ops::Range<usize>,
}

/// Most drill holes the files of a set may give together, so that many small files with
/// repeats cannot each fill the limit of one file.
const MAX_SET_HOLES: usize = 2 * excellon::MAX_HOLES;
/// Most objects the Gerber files of a set may give together, beyond those their text can hold
/// without repeats (one for each [`BYTES_PER_OBJECT`] bytes).
const MAX_SET_ITEMS: usize = 2 * gerber::MAX_ITEMS;
/// Most objects and outline segments the Gerber files of a set may give together, with the
/// same allowance.
const MAX_SET_SEGMENTS: usize = gerber::MAX_SEGMENTS;
/// The shortest plotted object in a file (`X1*`, repeating the last operation).
const BYTES_PER_OBJECT: usize = 3;

/// What the files of a set may still add to the board, and the work they may still take. Call
/// [`SetBudget::allow`] for its files.
#[derive(Debug, Clone)]
struct SetBudget {
    images: gerber::SetBudget,
    holes: usize,
    /// Whether the objects and the segments grow with the size of the files: not past a limit that
    /// the caller lowered.
    grows: (bool, bool),
}

impl Default for SetBudget {
    fn default() -> Self {
        Self::new(&Limits::default())
    }
}

impl SetBudget {
    fn new(limits: &Limits) -> Self {
        let objects = limits.objects.min(MAX_SET_ITEMS);
        let segments = limits.segments.min(MAX_SET_SEGMENTS);
        Self {
            images: gerber::SetBudget::holding(objects, segments, limits.share()),
            holes: limits.holes.min(MAX_SET_HOLES),
            grows: (objects == MAX_SET_ITEMS, segments == MAX_SET_SEGMENTS),
        }
    }

    /// Adds what files of `bytes` bytes can hold without repeats, so that these always fit.
    fn allow(&mut self, bytes: usize) {
        let more = |grows| if grows { bytes / BYTES_PER_OBJECT } else { 0 };
        self.images.allow(more(self.grows.0), more(self.grows.1));
    }

    /// Reads a Gerber file up to what the set has left, with one warning for the rest. Once
    /// nothing is left, files are only identified.
    fn read_gerber(&mut self, text: &str) -> (gerber::Image, Vec<flash::Flashed>) {
        if !self.images.is_full() {
            return gerber::read_bytes_within(text.as_bytes(), &mut self.images);
        }
        let mut image = gerber::Image::default();
        if let Some(function) = layers::file_function_in(text) {
            let values = function.split(',').map(str::to_owned).collect();
            image
                .file_attributes
                .insert("FileFunction".to_owned(), values);
        }
        image.warnings.push(Warning {
            code: "gerber.gerber.limit".into(),
            severity: ecad_model::Severity::Warning,
            message: gerber::SET_IS_FULL.to_owned(),
            line: None,
            layer: None,
            items: Vec::new(),
            count: 1,
            others: 0,
        });
        (image, Vec::new())
    }
}

/// A file of a set.
#[derive(Clone, Copy)]
struct InputFile<'a> {
    /// Identifies its layer when nothing in it does, and stands in messages.
    name: &'a str,
    /// The name as the caller gave it.
    path: &'a str,
    /// What the job file says about it.
    job: Option<&'a JobFile>,
}

/// Reads the files of a set one after another, and then makes the board. A file is not needed
/// once it was added.
struct SetReader<'a> {
    design: Design,
    options: &'a SetOptions,
    budget: SetBudget,
    /// What each file added so far was read as.
    files: Vec<FileReport>,
    /// The next free user layer.
    user: u8,
    artwork: Vec<Artwork<'a>>,
    drills: Vec<Drills<'a>>,
    netlists: Vec<(&'a str, ipc356::Netlist)>,
}

impl<'a> SetReader<'a> {
    fn new(name: &str, options: &'a SetOptions) -> Self {
        Self {
            design: Design::new(SourceFormat::Gerber, name),
            options,
            budget: SetBudget::new(&options.limits),
            files: Vec::new(),
            user: FIRST_FREE_USER_LAYER,
            artwork: Vec::new(),
            drills: Vec::new(),
            netlists: Vec::new(),
        }
    }

    /// Adds a file.
    fn add(&mut self, file: InputFile<'a>, data: &[u8]) {
        let InputFile { name, path, job } = file;
        let hint = self.options.hints.get(path).copied().unwrap_or_default();
        let order = self.files.len();
        let job_function = job.and_then(|j| j.function.as_deref());
        let text = warning::decode(data);
        let kind = layers::identify_with(name, &text, job_function);
        self.files.push(FileReport {
            name: path.to_owned(),
            kind,
            function: None,
            position: None,
            objects: 0,
            negative: false,
            span: None,
            drill_format: None,
            drill_format_assumed: false,
        });
        match kind {
            FileKind::Drill { .. } => {
                let max_holes = self.budget.holes;
                let options = excellon::ReadOptions {
                    name,
                    job_function,
                    format: hint.drill_format,
                };
                let excellon::ReadDrill {
                    file: mut d,
                    mut facts,
                    assumed: format,
                    pair_from_name,
                } = excellon::read_within(data, &options, None, max_holes);
                self.budget.holes = self.budget.holes.saturating_sub(d.holes.len());
                set_plating(&mut d.holes, &mut facts, hint.plated);
                let first = self.design.diagnostics.len();
                report_file(&mut self.design.diagnostics, name, path, &d.warnings);
                self.files[order].kind = FileKind::Drill {
                    plated: hint.plated.or(d.plated),
                };
                self.files[order].function = layers::file_function_in(&text)
                    .or(job_function)
                    .map(|f| f.trim().to_owned());
                let layers = hint.span.map_or_else(
                    || DrillLayers::new(d.layers, pair_from_name, name),
                    DrillLayers::given,
                );
                self.drills.push(Drills {
                    order,
                    holes: d.holes,
                    facts,
                    layers,
                    span_known: layers.evidence(),
                    name,
                    path,
                    format: d.format,
                    format_assumed: d.format_assumed,
                    from_gerber: false,
                    guessed: format.map(|format| Guessed {
                        name,
                        data: data.to_vec(),
                        job_function,
                        plated: hint.plated,
                        format,
                        max_holes,
                        diagnostics: first..self.design.diagnostics.len(),
                    }),
                });
            }
            FileKind::Gerber(_) => {
                let (image, flashes) = self.budget.read_gerber(&text);
                report_file(&mut self.design.diagnostics, name, path, &image.warnings);
                // The file's own attribute (also as a G04 #@! comment) wins over the job.
                let function = image
                    .file_attributes
                    .get("FileFunction")
                    .map(|v| v.join(","))
                    .or_else(|| job_function.map(str::to_owned));
                let polarity = image
                    .file_attributes
                    .get("FilePolarity")
                    .and_then(|v| v.first().cloned())
                    .or_else(|| job.and_then(|j| j.polarity.clone()));
                let mark = function.as_deref().and_then(Mark::from_file_function);
                let mut next_user = || {
                    let l = Layer::User(self.user);
                    self.user = self.user.saturating_add(1);
                    l
                };
                let layer = hint
                    .layer
                    .or_else(|| function.as_deref().and_then(layers::from_file_function))
                    // The name of a layer of marks may hold a side, but no layer.
                    .or_else(|| mark.map(|_| next_user()))
                    .or_else(|| layers::from_name(name))
                    .unwrap_or_else(|| {
                        let note = match function.as_deref() {
                            Some(function) => Diagnostic::info(
                                "gerber.layers.unmapped-function",
                                format!(
                                    "{name}: file function {} has no layer of its own; kept as a \
                                     user layer",
                                    shown(function)
                                ),
                            ),
                            None => Diagnostic::info(
                                "gerber.layers.unidentified",
                                format!(
                                    "{name}: no FileFunction attribute and no known layer name; \
                                     kept as a user layer"
                                ),
                            ),
                        };
                        self.design.diagnostics.push(note.in_file(path));
                        next_user()
                    });
                let plane = layers::is_plane_name(name);
                // The file's own polarity wins over a `.GP<n>` name.
                let explicit = hint
                    .negative
                    .or_else(|| polarity.map(|p| p.eq_ignore_ascii_case("negative")));
                let image_negative = hint.negative.is_none() && image.image_negative;
                let negative = image_negative || explicit.unwrap_or(plane);
                // A solder mask image shows the openings, which KiCad marks `Negative`: that
                // is what `Layer::SolderMask` holds. A `Positive` mask shows the material.
                let polarity_warning = if layer.is_copper() {
                    None
                } else if image_negative
                    || explicit == Some(true) && !matches!(layer, Layer::SolderMask(_))
                {
                    Some((
                        "gerber.layers.negative-image",
                        "negative image of a non-copper layer is drawn as positive",
                    ))
                } else if explicit == Some(false) && matches!(layer, Layer::SolderMask(_)) {
                    Some((
                        "gerber.layers.positive-mask",
                        "solder mask marked positive (the image is the mask material) is drawn \
                         as the openings",
                    ))
                } else {
                    None
                };
                self.files[order].function.clone_from(&function);
                self.files[order].negative = negative;
                self.artwork.push(Artwork {
                    order,
                    name,
                    path,
                    layer,
                    fixed: hint.layer.is_some(),
                    hint,
                    plane,
                    negative,
                    polarity_warning,
                    function,
                    mark,
                    image,
                    flashes,
                });
            }
            FileKind::Netlist => {
                let n = ipc356::read(&text);
                report_file(&mut self.design.diagnostics, name, path, &n.warnings);
                self.netlists.push((name, n));
            }
            FileKind::Unknown => {
                let extension = name.rsplit_once('.').map_or("", |(_, e)| e);
                let note = Diagnostic::info(
                    "gerber.layers.unknown-file",
                    if layers::is_job_extension(extension) {
                        format!(
                            "{name} is a job file, which counts only as the first file of a \
                             group; left out"
                        )
                    } else {
                        format!(
                            "{name} is not a Gerber file, drill file or IPC-D-356 netlist; left \
                             out"
                        )
                    },
                );
                self.design.diagnostics.push(note.in_file(path));
            }
        }
    }

    /// The board of the files, for which there is a `job`.
    fn finish(self, job: &Job) -> SetRead {
        let Self {
            mut design,
            options,
            mut budget,
            mut artwork,
            mut drills,
            netlists,
            mut files,
            ..
        } = self;
        let mut board = Board {
            thickness: job
                .thickness
                .unwrap_or(ecad_model::layer::DEFAULT_BOARD_THICKNESS),
            finish: job.finish.clone(),
            build: job.build,
            ..Board::default()
        };
        board.fabrication.thickness = job.thickness;
        design.source.generator = artwork
            .iter()
            .filter_map(|a| a.image.file_attributes.get("GenerationSoftware"))
            .find_map(|v| job::generator(v.iter().map(String::as_str)))
            .or_else(|| job.generator.clone());
        number_inner_layers(&mut artwork, &mut design);
        // The function says more than the layer when it names none.
        let unnamed = |f: &&str| layers::from_file_function(f).is_none();
        let mut listed: Vec<(usize, Layer, &str, Option<&str>)> = artwork
            .iter()
            .map(|a| {
                let function = a.function.as_deref().map(str::trim).filter(unnamed);
                (a.order, a.layer, a.name, function)
            })
            .chain(drills.iter().map(|d| (d.order, Layer::Drill, d.name, None)))
            .collect();
        listed.sort_by_key(|l| l.0);
        for (_, layer, name, function) in listed {
            push_layer(&mut board, layer, name, function);
        }

        let mut interner = NetInterner::new(&board);
        let mut pins = Pins::default();
        // Dark regions of the layers the outline comes from (a profile may be written as a region),
        // and the drawn paths of the bodies that non-circular apertures swept there.
        let mut regions: Vec<(Layer, Shape)> = Vec::new();
        let mut claimed: Vec<(Layer, &str)> = Vec::new();
        // Only infer KiCad abbreviations when every X2 copper name used for
        // connectivity comes from KiCad. Mixed exports can otherwise hide shorts.
        let mut kicad = true;
        let mut marks: Vec<(&str, &str, Marks)> = Vec::new();
        for art in &mut artwork {
            let layer = art.layer;
            if layer != Layer::Drill
                && let Some((_, first)) = claimed.iter().find(|(l, _)| *l == layer)
            {
                let note = Diagnostic::warning(
                    "gerber.layers.duplicate-layer",
                    format!("{} and {first} both draw layer {layer:?}", art.name),
                );
                let note = note.in_file(art.path).on_layer(layer.key()).about(*first);
                design.diagnostics.push(note);
            } else {
                claimed.push((layer, art.name));
            }
            if art.negative && layer.is_copper() && !board.negative_planes.contains(&layer) {
                board.negative_planes.push(layer);
            }
            if let Some((code, text)) = art.polarity_warning {
                let note = Diagnostic::warning(code, format!("{}: {text}", art.name));
                let note = note.in_file(art.path).on_layer(layer.key());
                design.diagnostics.push(note);
            }
            let items = std::mem::take(&mut art.image.items);
            files[art.order].objects = items.iter().filter(|it| draws(it)).count();
            if let Some(mark) = art.mark {
                let dark = items.iter().filter(|it| it.filled && !it.clear);
                marks.push((
                    art.name,
                    art.path,
                    Marks {
                        mark,
                        span: mark
                            .is_through()
                            .then(|| layers::kicad_drill_span(art.name))
                            .flatten(),
                        places: dark.map(|it| it.shape.bbox().center()).collect(),
                    },
                ));
            }
            let drill_function = art.function.as_deref();
            let drill_function = drill_function.filter(|f| layers::is_drill_function(f));
            let hinted = art.hint.plated.is_some() || art.hint.span.is_some();
            let items = if layer == Layer::Drill && (hinted || drill_function.is_some()) {
                let plated = drill_function.and_then(layers::plating_from_function);
                let max_holes = budget.holes.min(excellon::MAX_HOLES);
                let (mut holes, mut facts, rest) =
                    gerber_holes(items, plated, max_holes, &mut design, art);
                budget.holes = budget.holes.saturating_sub(holes.len());
                set_plating(&mut holes, &mut facts, art.hint.plated);
                let pair = drill_function.and_then(layers::layer_pair_from_function);
                let layers = art.hint.span.map_or_else(
                    || DrillLayers::new(pair, false, art.name),
                    DrillLayers::given,
                );
                drills.push(Drills {
                    order: art.order,
                    holes,
                    facts,
                    layers,
                    span_known: layers.evidence(),
                    name: art.name,
                    path: art.path,
                    format: None,
                    format_assumed: false,
                    from_gerber: true,
                    guessed: None,
                });
                rest
            } else {
                items
            };
            let named_copper = layer.is_copper() && !art.negative;
            let from_kicad = art
                .image
                .file_attributes
                .get("GenerationSoftware")
                .and_then(|v| v.first())
                .is_some_and(|vendor| vendor.eq_ignore_ascii_case("KiCad"));
            // The flashes of a negative plane are its gaps.
            let flashes = std::mem::take(&mut art.flashes);
            let mut lands = named_copper.then(|| LandFinder::new(&board, flashes));
            for (index, it) in items.into_iter().enumerate() {
                if let Some(finder) = &mut lands
                    && !finder.see(&mut board, index, &it)
                {
                    lands = None;
                    let note = Diagnostic::info(
                        "gerber.layers.land-limit",
                        format!(
                            "{}: too many flashes to record as lands; the rest are graphics only",
                            art.name
                        ),
                    );
                    let note = note.in_file(art.path).on_layer(layer.key());
                    design.diagnostics.push(note);
                }
                if !it.clear && matches!(layer, Layer::BoardOutline | Layer::Mechanical(1)) {
                    if it.region {
                        regions.push((layer, it.shape.clone()));
                    } else if let Some(path) = &it.path {
                        // The centre path of a body that a non-circular aperture swept.
                        regions.push((layer, path.clone()));
                    }
                }
                let net = it
                    .net
                    .as_deref()
                    .and_then(|n| interner.intern(&mut board, n));
                if named_copper && !from_kicad && !it.clear && net.is_some() {
                    kicad = false;
                }
                if named_copper && it.filled && !it.clear {
                    pins.add(layer, &it, net);
                }
                board.graphics.push(Graphic {
                    layer,
                    shape: it.shape,
                    stroke: Stroke {
                        width: it.width,
                        ..Stroke::default()
                    },
                    filled: it.filled,
                    component: None,
                    net,
                    clear: it.clear,
                    keepout: None,
                    id: None,
                });
            }
        }

        let max_inner = artwork
            .iter()
            .filter_map(|a| match a.layer {
                Layer::Copper(n) if n != 0 && n != u8::MAX => Some(n),
                _ => None,
            })
            .max();
        let has = |l: Layer| artwork.iter().any(|a| a.layer == l);
        let artwork_count = match max_inner {
            Some(n) => n.saturating_add(2),
            // `copper_layers()` of a one-layer board is the top only, so a bottom copper file
            // needs two.
            None if has(Layer::BOTTOM_COPPER) => 2,
            None => u8::from(has(Layer::TOP_COPPER)),
        };
        let bottom_count = artwork
            .iter()
            .filter(|a| a.layer == Layer::BOTTOM_COPPER)
            .filter_map(|a| a.function.as_deref().and_then(layers::copper_level))
            .max()
            .unwrap_or(0);
        let drill_count = drills
            .iter()
            .map(|d| d.layers.minimum_count())
            .max()
            .unwrap_or(0);
        board.copper_layer_count = artwork_count
            .max(bottom_count)
            .max(job.layer_count.unwrap_or(0))
            .max(drill_count);
        take_stackup(&mut board, job, &mut design);
        let ignored_pairs = confirm_name_pairs(&mut drills, board.copper_layer_count);
        refit_guessed_formats(&board, &mut drills, &mut design);
        design.diagnostics.extend(ignored_pairs);
        // Gerber holes are decoded after the Excellon files. Source indices
        // and per-file statistics follow the caller's order across both.
        drills.sort_unstable_by_key(|d| d.order);
        add_holes(&mut board, &drills);
        let holes = count_holes(&drills, board.copper_layer_count);
        for (file, path, layer) in &marks {
            let missed = protection::apply(layer, &mut board);
            if missed > 0 {
                let note = Diagnostic::warning(
                    "gerber.layers.no-hole-to-protect",
                    format!("{file}: {missed} mark(s) of protected vias are at no plated hole"),
                );
                let note = note.in_file(*path).times(counted(missed));
                design.diagnostics.push(note);
            }
        }
        for art in &artwork {
            let report = &mut files[art.order];
            report.kind = FileKind::Gerber(Some(art.layer));
            let stated = art.function.as_deref().and_then(layers::copper_level);
            report.position = match art.layer {
                Layer::Copper(_) if !art.fixed && stated.is_some() => stated,
                Layer::TOP_COPPER => Some(1),
                Layer::BOTTOM_COPPER => Some(board.copper_layer_count.max(1)),
                Layer::Copper(n) => Some(n.saturating_add(1)),
                _ => None,
            };
        }
        for drill in &drills {
            let report = &mut files[drill.order];
            report.span = drill.layers.span(board.copper_layer_count);
            report.drill_format = drill.format;
            report.drill_format_assumed = drill.format_assumed;
        }
        board.build.edge_plating |= artwork.iter().any(|a| {
            a.layer == Layer::BoardOutline
                && (a.function.as_deref()).is_some_and(layers::is_plated_profile)
        });
        if board.build.edge_plating {
            design.diagnostics.push(Diagnostic::info(
                "gerber.layers.edge-plating",
                "the edge of the board is plated; the files do not say which edges",
            ));
        }
        let mut profile = assemble_outline(&mut board, &regions, &mut design);
        let unbounded = board.outlines.is_empty();
        let first = design.diagnostics.len();
        let paint = netlist::MAX_PAINT * options.limits.share();
        let mut netlist =
            netlist::check(&mut board, netlists, kicad, paint, &mut design.diagnostics);
        if unbounded && !board.outlines.is_empty() {
            profile = ProfileReport {
                source: Some(ProfileSource::Netlist),
                ..ProfileReport::default()
            };
        }
        if let Some(report) = &mut netlist {
            let given = files.iter().filter(|f| f.kind == FileKind::Netlist);
            for (checked, file) in report.netlists.iter_mut().zip(given) {
                checked.name.clone_from(&file.name);
            }
            // With several, a message names those it is about.
            if let [only] = &report.netlists[..] {
                for note in &mut design.diagnostics[first..] {
                    note.file = Some(only.name.clone());
                }
            }
        }
        let tested = netlist.as_ref().map(|n| n.test_points(&board));
        board.test_points = pins.with(tested.unwrap_or_default());
        design.board = Some(board);
        SetRead {
            design,
            files,
            netlist,
            thickness: job.thickness,
            declared: DeclaredBoard::of(job),
            profile,
            read: Vec::new(),
            missing: Vec::new(),
            holes,
        }
    }
}

/// The pins of components that Gerber files name (`TO.P`).
#[derive(Default)]
struct Pins {
    points: Vec<TestPoint>,
    /// Where each pin is in `points`, by designator, number and net.
    index: std::collections::HashMap<(String, String, Option<NetId>), usize>,
}

impl Pins {
    /// Adds the pin of an object on an outer copper layer. Of several objects the first gives the
    /// place, and a pin on both sides has none.
    fn add(&mut self, layer: Layer, item: &gerber::Item, net: Option<NetId>) {
        let side = match layer {
            Layer::TOP_COPPER => Side::Top,
            Layer::BOTTOM_COPPER => Side::Bottom,
            _ => return,
        };
        let Some(pin) = &item.pin else {
            return;
        };
        let key = (pin.designator.clone(), pin.number.clone(), net);
        match self.index.entry(key) {
            Entry::Occupied(known) => {
                let point = &mut self.points[*known.get()];
                if point.side != Some(side) {
                    point.side = None;
                }
            }
            Entry::Vacant(new) => {
                new.insert(self.points.len());
                self.points.push(TestPoint {
                    designator: pin.designator.clone(),
                    pin: pin.number.clone(),
                    net,
                    position: item.shape.bbox().center(),
                    side: Some(side),
                });
            }
        }
    }

    /// These pins, and those of a netlist that are not among them. A netlist may cut a designator
    /// to six characters and a pin to four.
    fn with(self, netlist: Vec<TestPoint>) -> Vec<TestPoint> {
        let mut points = self.points;
        if points.is_empty() {
            return netlist;
        }
        let cut = |text: &str, n: usize| -> String { text.chars().take(n).collect() };
        let mut known = std::collections::HashSet::new();
        for p in &points {
            for designator in [p.designator.clone(), cut(&p.designator, 6)] {
                for pin in [p.pin.clone(), cut(&p.pin, 4)] {
                    known.insert((designator.clone(), pin));
                }
            }
        }
        let new = |p: &TestPoint| !known.contains(&(p.designator.clone(), p.pin.clone()));
        points.extend(netlist.into_iter().filter(new));
        points
    }
}

/// Gives the board the stack-up of its job file, when it has the copper layers of the set.
fn take_stackup(board: &mut Board, job: &Job, design: &mut Design) {
    if job.stackup.is_empty() {
        return;
    }
    let of = |material| job.stackup.iter().filter(move |e| e.material == material);
    let coppers = of(StackMaterial::Copper).count();
    if coppers != usize::from(board.copper_layer_count) {
        design.diagnostics.push(Diagnostic::info(
            "gerber.layers.stackup-mismatch",
            format!(
                "the stack-up of the job file has {coppers} copper layers and the set has {}; \
                 the stack-up is left out",
                board.copper_layer_count
            ),
        ));
        return;
    }
    board.stackup.clone_from(&job.stackup);
    let mut masks = of(StackMaterial::SolderMask);
    board.mask_color = masks.find_map(|e| e.color);
    board.silkscreen_color = of(StackMaterial::Silkscreen).find_map(|e| e.color);
}

/// A count of a diagnostic.
fn counted(n: usize) -> u32 {
    u32::try_from(n).unwrap_or(u32::MAX)
}

/// The start of a text from a file, for a message.
fn shown(text: &str) -> String {
    text.chars().take(40).collect()
}

/// Sets the plating that a caller gave for all holes of a file.
fn set_plating(holes: &mut [excellon::Drilled], facts: &mut [HoleFacts], plated: Option<bool>) {
    if plated.is_some() {
        for hole in holes {
            hole.plated = plated;
        }
        for fact in facts {
            fact.plating = Evidence::Stated;
        }
    }
}

/// Keeps a layer pair read from a drill file's name only when the set's copper (artwork,
/// job and attribute pairs: `count`) has both layers; otherwise the file is through-hole, with
/// one note per file.
fn confirm_name_pairs(drills: &mut [Drills<'_>], count: u8) -> Vec<Diagnostic> {
    let mut notes = Vec::new();
    for d in drills {
        if let DrillLayers::FromName(a, b) = d.layers {
            if b <= count {
                d.layers = DrillLayers::Numbered(a, b);
                d.span_known = Evidence::Inferred;
            } else {
                d.layers = DrillLayers::Through;
                let note = Diagnostic::info(
                    "gerber.drill.layer-pair-ignored",
                    format!(
                        "{}: the name ends in {a}-{b}, but the set has {count} copper layers; \
                         read as through holes",
                        d.name
                    ),
                );
                notes.push(note.in_file(d.path));
            }
        }
    }
    notes
}

/// The area the artwork covers: the board outline layer when there is one, else every
/// non-drill layer. Empty without artwork.
fn artwork_bbox(board: &Board) -> BBox {
    let mut outline = BBox::default();
    let mut all = BBox::default();
    for g in &board.graphics {
        if g.layer == Layer::Drill {
            continue;
        }
        let b = g.shape.bbox();
        if g.layer == Layer::BoardOutline {
            outline.union(&b);
        }
        all.union(&b);
    }
    if outline.is_empty() { all } else { outline }
}

/// The bounding box of the holes of a drill file.
fn holes_bbox(holes: &[excellon::Drilled]) -> BBox {
    let mut b = BBox::default();
    for h in holes {
        b.include(h.start);
        b.include(h.end);
    }
    b
}

/// Whether `inner` lies within `outer` grown by 5 % of its larger side (at least 1 mm).
fn fits_within(inner: &BBox, outer: &BBox) -> bool {
    let margin = (outer.width().max(outer.height()) / 20).max(1_000_000);
    inner.min.x >= outer.min.x - margin
        && inner.min.y >= outer.min.y - margin
        && inner.max.x <= outer.max.x + margin
        && inner.max.y <= outer.max.y + margin
}

/// How much two boxes overlap: the area they share over the area they cover together.
fn overlap(a: &BBox, b: &BBox) -> f64 {
    let w = (a.max.x.min(b.max.x) - a.min.x.max(b.min.x)).max(0) as f64;
    let h = (a.max.y.min(b.max.y) - a.min.y.max(b.min.y)).max(0) as f64;
    let shared = w * h;
    let area = |b: &BBox| b.width() as f64 * b.height() as f64;
    let total = area(a) + area(b) - shared;
    if total > 0.0 { shared / total } else { 0.0 }
}

/// The centres of the copper shapes that a hole can be in the middle of.
struct Lands(std::collections::HashSet<(Coord, Coord)>);

impl Lands {
    /// The width of a cell: a hole counts within one to two of these from a centre.
    const CELL: Coord = 50_000;

    fn new(board: &Board) -> Self {
        let copper = board.graphics.iter().filter(|g| {
            let area = !matches!(g.shape, Shape::Line { .. } | Shape::Arc { .. });
            g.layer.is_copper() && !g.clear && area
        });
        let centres = copper.map(|g| {
            let b = g.shape.bbox();
            Self::cell(b.min, b.max)
        });
        Self(centres.collect())
    }

    /// The cell of the point half way between two.
    fn cell(a: Point, b: Point) -> (Coord, Coord) {
        let middle = |a: Coord, b: Coord| (a + (b - a) / 2).div_euclid(Self::CELL);
        (middle(a.x, b.x), middle(a.y, b.y))
    }

    /// The share of holes in the middle of a land.
    fn share(&self, holes: &[excellon::Drilled]) -> f64 {
        let on = holes.iter().filter(|h| {
            let (x, y) = Self::cell(h.start, h.end);
            (-1..=1).any(|i| (-1..=1).any(|j| self.0.contains(&(x + i, y + j))))
        });
        on.count() as f64 / holes.len().max(1) as f64
    }
}

/// Excellon files that do not declare the digits of their numbers were read with a default.
/// When their holes fall outside the artwork, or miss the lands on it, they are read again with the
/// decimal point moved by one or two places, and the reading whose holes fit the artwork best is
/// kept, with a note. Files that declare their format are never changed.
fn refit_guessed_formats(board: &Board, drills: &mut [Drills<'_>], design: &mut Design) {
    // The box takes a pass over every graphic: most sets declare their formats and need none.
    if drills.iter().all(|d| d.guessed.is_none()) {
        return;
    }
    let art = artwork_bbox(board);
    if art.is_empty() {
        return;
    }
    let lands = Lands::new(board);
    // Later files' diagnostics move when an earlier file's are replaced.
    let mut shift: isize = 0;
    for d in drills.iter_mut() {
        let Some(g) = d.guessed.take() else {
            continue;
        };
        let range = g.diagnostics.start.saturating_add_signed(shift)
            ..g.diagnostics.end.saturating_add_signed(shift);
        let holes = holes_bbox(&d.holes);
        let inside = fits_within(&holes, &art);
        // Holes that are ten times too close to the origin are inside too. A few can miss the lands
        // for another reason.
        let astray = d.holes.len() >= 4 && lands.share(&d.holes) < 0.1;
        if d.holes.is_empty() || inside && !astray {
            continue;
        }
        let f = g.format;
        let mut best: Option<((bool, f64), excellon::ReadDrill, excellon::Format)> = None;
        // Smaller moves first: they win ties (a single hole has no area to compare).
        for k in [-1_isize, 1, -2, 2] {
            let (Some(int_digits), Some(dec_digits)) = (
                f.int_digits.checked_add_signed(k),
                f.dec_digits.checked_add_signed(-k),
            ) else {
                continue;
            };
            if int_digits == 0 || int_digits + dec_digits > 9 {
                continue;
            }
            let format = excellon::Format {
                int_digits,
                dec_digits,
                ..f
            };
            let options = excellon::ReadOptions {
                name: g.name,
                job_function: g.job_function,
                format: None,
            };
            let mut read = excellon::read_within(&g.data, &options, Some(format), g.max_holes);
            set_plating(&mut read.file.holes, &mut read.facts, g.plated);
            let b = holes_bbox(&read.file.holes);
            if !fits_within(&b, &art) {
                continue;
            }
            let landed = astray && lands.share(&read.file.holes) >= 0.5;
            if inside && !landed {
                continue;
            }
            let score = (landed, overlap(&b, &art));
            if best.as_ref().is_none_or(|(s, _, _)| score > *s) {
                best = Some((score, read, format));
            }
        }
        if inside && best.is_none() {
            continue;
        }
        let mut replacement = Vec::new();
        let note = if let Some((_, read, format)) = best {
            d.holes = read.file.holes;
            d.facts = read.facts;
            d.format = read.file.format;
            report_file(&mut replacement, g.name, d.path, &read.file.warnings);
            let why = if inside {
                "miss the pads"
            } else {
                "fall outside the artwork"
            };
            Diagnostic::info(
                "gerber.drill.format-from-artwork",
                format!(
                    "{}: coordinate format not fully declared; as {f} the holes {why}, so they are \
                     read as {format}, which fits the artwork",
                    g.name
                ),
            )
        } else {
            replacement.extend(design.diagnostics[range.clone()].iter().cloned());
            Diagnostic::warning(
                "gerber.drill.outside-artwork",
                format!(
                    "{}: coordinate format not fully declared; the holes fall outside the artwork \
                     as {f} and with the decimal point moved by one or two places",
                    g.name
                ),
            )
        };
        replacement.push(note.in_file(d.path));
        let added = replacement.len() as isize - range.len() as isize;
        design.diagnostics.splice(range, replacement);
        shift += added;
    }
}

/// Lists a layer once, under the name of the first file that draws it.
fn push_layer(board: &mut Board, layer: Layer, name: &str, function: Option<&str>) {
    if !board.layers.iter().any(|l| l.layer == layer) {
        board.layers.push(LayerInfo {
            function: function.map(str::to_owned),
            ..LayerInfo::new(layer, name)
        });
    }
}

/// Gives every inner copper file its own index. X2 levels and KiCad names are kept when they
/// do not collide; otherwise (Protel `.G<n>` signals and `.GP<n>` planes share numbers) the
/// inner files are numbered in order: signals by number, then planes by number. The order of
/// signals and planes is not in the files, so that case is reported.
fn number_inner_layers(artwork: &mut [Artwork<'_>], design: &mut Design) {
    let (fixed, inner): (Vec<usize>, Vec<usize>) = (0..artwork.len())
        .filter(|&i| matches!(artwork[i].layer, Layer::Copper(n) if n != 0 && n != u8::MAX))
        .partition(|&i| artwork[i].fixed);
    let index = |a: &Artwork<'_>| match a.layer {
        Layer::Copper(n) => n,
        _ => 0,
    };
    // What a caller chose stays, and the others go around it.
    let chosen: std::collections::HashSet<u8> = fixed.iter().map(|&i| index(&artwork[i])).collect();
    let mut seen = chosen.clone();
    if inner.iter().all(|&i| seen.insert(index(&artwork[i]))) {
        return;
    }
    let mut order = inner;
    order.sort_by_key(|&i| (artwork[i].plane, index(&artwork[i]), i));
    let mut free = (1..=254).filter(|n| !chosen.contains(n));
    for &i in &order {
        artwork[i].layer = Layer::Copper(free.next().unwrap_or(254));
    }
    let names: Vec<&str> = order.iter().map(|&i| artwork[i].name).collect();
    design.diagnostics.push(Diagnostic::warning(
        "gerber.layers.layer-order",
        format!(
            "inner copper files share layer numbers; the stack order is guessed as {}",
            names.join(", ")
        ),
    ));
}

/// The ends of the centre line and the width of a stadium: two parallel lines joined by half
/// circles (an obround aperture, turned or not). A circle has equal ends.
fn stadium_axis(shape: &Shape) -> Option<(Point, Point, Coord)> {
    /// Rounding of the corners, in nanometres.
    const SLACK: f64 = 5.0;
    let Shape::Polygon(polygon) = shape else {
        return None;
    };
    if !polygon.holes.is_empty() {
        return None;
    }
    let outline = &polygon.outline;
    let mut from = outline.start;
    let mut lines = Vec::new();
    let mut arcs = Vec::new();
    if outline.segments.len() > 4 {
        return None;
    }
    for (k, segment) in outline.segments.iter().enumerate() {
        match segment {
            PathSegment::Line { to } => lines.push((k, from, *to)),
            PathSegment::Arc { center, sweep, .. } => arcs.push((k, from, *center, *sweep)),
        }
        from = segment.end();
    }
    if let ([], [(_, start, center, sweep)]) = (&lines[..], &arcs[..])
        && sweep.abs() > 359.9
    {
        let radius = start.distance(*center).round() as Coord;
        return (radius > 0).then_some((*center, *center, 2 * radius));
    }
    let [(_, p1, c1, sweep1), (k2, p2, c2, sweep2)] = arcs[..] else {
        return None;
    };
    let radius = p1.distance(c1);
    if (sweep1.abs() - 180.0).abs() > 0.1
        || (sweep1 - sweep2).abs() > 0.1
        || (radius - p2.distance(c2)).abs() > SLACK
        || radius < 1.0
        || from.distance(outline.start) > SLACK
    {
        return None;
    }
    let width = (2.0 * radius).round() as Coord;
    let Some(&(k, _, _)) = lines.first() else {
        return (c1.distance(c2) <= SLACK).then_some((c1, c1, width));
    };
    // Lines and arcs alternate, and each line is the way from one centre to the other.
    if lines.len() != 2 || lines[1].0 != k + 2 || k2 % 2 == k % 2 {
        return None;
    }
    let along = |(_, a, b): (usize, Point, Point)| {
        let (line, axis) = (b - a, c2 - c1);
        let off = |sign: i64| {
            ((line.x - sign * axis.x) as f64).hypot((line.y - sign * axis.y) as f64) <= SLACK
        };
        off(1) || off(-1)
    };
    // The half circle turns away from the axis, from a point square to it.
    let (axis, spoke) = (c2 - c1, p2 - c2);
    let (ax, ay, sx, sy) = (axis.x as f64, axis.y as f64, spoke.x as f64, spoke.y as f64);
    let square = (ax * sx + ay * sy).abs() <= SLACK * ax.hypot(ay);
    let outward = (ax * sy - ay * sx) * sweep2 < 0.0;
    (along(lines[0]) && along(lines[1]) && square && outward).then_some((c1, c2, width))
}

/// Converts the flashes and draws of a Gerber drill file into holes; anything else stays
/// artwork, with one warning when it is dark. At most `max_holes` holes are made.
fn gerber_holes(
    items: Vec<gerber::Item>,
    plated: Option<bool>,
    max_holes: usize,
    design: &mut Design,
    file: &Artwork<'_>,
) -> (Vec<excellon::Drilled>, Vec<HoleFacts>, Vec<gerber::Item>) {
    let mut holes = Vec::new();
    let mut facts = Vec::new();
    let mut rest = Vec::new();
    let mut limited = false;
    let mut left_over = 0usize;
    let name_plating = layers::plating_from_name(file.name);
    for it in items {
        if it.clear || limited || holes.len() >= max_holes {
            limited |= !it.clear;
            rest.push(it);
            continue;
        }
        let stated = plated.or(it.plated);
        let plated = stated.or(name_plating);
        let function = it.function.as_deref();
        let fact = HoleFacts {
            function: function.and_then(layers::hole_from_function),
            plating: match (stated, plated) {
                (Some(_), _) => Evidence::Stated,
                (None, Some(_)) => Evidence::Inferred,
                (None, None) => Evidence::Unknown,
            },
        };
        // As in an Excellon file, a one-sided type is taken to mean the top.
        let protection = it
            .protection
            .map(|kind| ViaProtection::from_ipc4761(kind, Side::Top))
            .unwrap_or_default();
        let hole = |start, end, diameter| excellon::Drilled {
            start,
            end,
            diameter,
            plated,
            protection,
            tool: 0,
            route: None,
        };
        if it.filled
            && let Some((start, end, diameter)) = stadium_axis(&it.shape)
            && diameter <= excellon::MAX_DIAMETER
        {
            holes.push(hole(start, end, diameter));
            facts.push(fact);
            continue;
        }
        let is_cut = !it.filled && (1..=excellon::MAX_DIAMETER).contains(&it.width);
        match it.shape {
            Shape::Circle { center, radius }
                if it.filled && radius > 0 && radius <= excellon::MAX_DIAMETER / 2 =>
            {
                holes.push(hole(center, center, radius * 2));
            }
            Shape::Line { start, end } if is_cut => {
                holes.push(hole(start, end, it.width));
            }
            Shape::Arc {
                center,
                radius,
                start_angle,
                sweep,
            } if is_cut && radius > 0 => {
                // Match the straight-slot approximation of an Excellon routed arc.
                let path = outline::arc_points(
                    center,
                    radius,
                    start_angle,
                    sweep,
                    excellon::ARC_TOLERANCE,
                );
                if path.len().saturating_sub(1) > max_holes - holes.len() {
                    limited = true;
                    rest.push(it);
                    continue;
                }
                // The pieces of a single Gerber arc count as one routed cut.
                let route = Some(counted(holes.len() + 1));
                holes.extend(path.windows(2).map(|pair| excellon::Drilled {
                    route,
                    ..hole(pair[0], pair[1], it.width)
                }));
            }
            _ => {
                left_over += 1;
                rest.push(it);
            }
        }
        // An arc makes several holes.
        facts.resize(holes.len(), fact);
    }
    if left_over > 0 {
        let note = Diagnostic::warning(
            "gerber.drill.unsupported",
            format!(
                "{}: {left_over} drawing(s) that are no round hole or slot are kept as artwork",
                file.name
            ),
        );
        let note = note.in_file(file.path).times(counted(left_over));
        design.diagnostics.push(note);
    }
    if limited {
        let note = Diagnostic::warning(
            "gerber.drill.limit",
            format!(
                "{}: drill routes exceeding {max_holes} holes are kept as artwork",
                file.name
            ),
        );
        design.diagnostics.push(note.in_file(file.path));
    }
    (holes, facts, rest)
}

/// The copper layer of a 1-based layer number on a board with `count` copper layers.
fn copper_number(n: u8, count: u8) -> Layer {
    if n <= 1 {
        Layer::TOP_COPPER
    } else if n >= count {
        Layer::BOTTOM_COPPER
    } else {
        Layer::Copper(n - 1)
    }
}

/// Finds the Excellon hole that a hole of a Gerber drill file repeats. The two formats round
/// differently: an inch file with four decimals steps by 2.54 µm.
#[derive(Default)]
struct HoleIndex<'a> {
    cells: std::collections::HashMap<HoleCell, Vec<IndexedHole<'a>>>,
}

struct IndexedHole<'a> {
    hole: &'a excellon::Drilled,
    /// Whether matching Gerber holes are plated, and whether some are not.
    plated: bool,
    non_plated: bool,
    /// What closes the hole in the Gerber files.
    protection: ViaProtection,
    /// What else the Gerber files say of it, and how its span is known there.
    facts: HoleFacts,
    span_known: Evidence,
}

/// The span, then the start, the end and the diameter in steps of [`HoleIndex::CELL`].
type HoleCell = (Option<LayerSpan>, [Coord; 5]);

impl<'a> HoleIndex<'a> {
    /// Largest difference of a coordinate of the same hole.
    const TOLERANCE: Coord = SAME_PLACE;
    /// Largest difference of its diameter.
    const DIAMETER_TOLERANCE: Coord = SAME_DIAMETER;
    /// Edge of a cell of the index.
    const CELL: Coord = 10_000;
    /// Most different holes kept in one cell, so that a crowded one stays cheap to search. A
    /// real board has one or two.
    const MAX_PER_CELL: usize = 64;

    fn values(h: &excellon::Drilled) -> [Coord; 5] {
        [h.start.x, h.start.y, h.end.x, h.end.y, h.diameter]
    }

    fn cell(span: Option<LayerSpan>, hole: &excellon::Drilled) -> HoleCell {
        (span, Self::values(hole).map(|v| v.div_euclid(Self::CELL)))
    }

    fn insert(&mut self, span: Option<LayerSpan>, hole: &'a excellon::Drilled) {
        let list = self
            .cells
            .entry(Self::cell(span, hole))
            .or_insert_with(|| Vec::with_capacity(1));
        if list.len() < Self::MAX_PER_CELL
            && !list
                .iter()
                .any(|e| Self::values(e.hole) == Self::values(hole))
        {
            list.push(IndexedHole {
                hole,
                plated: false,
                non_plated: false,
                protection: ViaProtection::default(),
                facts: HoleFacts::default(),
                span_known: Evidence::Unknown,
            });
        }
    }

    /// An Excellon position can be drilled by several tools. They share the
    /// evidence for this geometry, never that of a nearby position.
    fn exact(&self, span: Option<LayerSpan>, h: &excellon::Drilled) -> Option<&IndexedHole<'a>> {
        if self.cells.is_empty() {
            return None;
        }
        let list = self.cells.get(&Self::cell(span, h))?;
        list.iter()
            .find(|e| Self::values(e.hole) == Self::values(h))
    }

    /// Apply Gerber evidence to every matching Excellon hole, in either slot direction.
    fn merge(
        &mut self,
        span: Option<LayerSpan>,
        h: &excellon::Drilled,
        facts: HoleFacts,
        span_known: Evidence,
    ) -> bool {
        let mut found = false;
        let forward = Self::values(h);
        let backward = [h.end.x, h.end.y, h.start.x, h.start.y, h.diameter];
        let ways = if h.start == h.end { 1 } else { 2 };
        for values in [forward, backward].into_iter().take(ways) {
            // Each tolerance is below half a cell. At most two cells per
            // dimension can match, including for coordinates around zero.
            let mut cells = [[0; 5]; 1 << 5];
            let mut len = 1;
            for (k, v) in values.into_iter().enumerate() {
                let t = if k == 4 {
                    Self::DIAMETER_TOLERANCE
                } else {
                    Self::TOLERANCE
                };
                let low = (v - t).div_euclid(Self::CELL);
                let high = (v + t).div_euclid(Self::CELL);
                for i in 0..len {
                    cells[i][k] = low;
                    if high != low {
                        cells[len + i] = cells[i];
                        cells[len + i][k] = high;
                    }
                }
                if high != low {
                    len *= 2;
                }
            }
            for &cell in &cells[..len] {
                let Some(list) = self.cells.get_mut(&(span, cell)) else {
                    continue;
                };
                for entry in list {
                    let other = Self::values(entry.hole);
                    let near = |k: usize, t| (values[k] - other[k]).abs() <= t;
                    if (0..4).all(|k| near(k, Self::TOLERANCE)) && near(4, Self::DIAMETER_TOLERANCE)
                    {
                        found = true;
                        entry.plated |= h.plated == Some(true);
                        entry.non_plated |= h.plated == Some(false);
                        if !h.protection.is_none() {
                            entry.protection = h.protection;
                        }
                        entry.facts.function = entry.facts.function.or(facts.function);
                        entry.facts.plating = stronger(entry.facts.plating, facts.plating);
                        entry.span_known = stronger(entry.span_known, span_known);
                    }
                }
            }
        }
        found
    }
}

/// What the drill files of a board with `count` copper layers have, file by file.
fn count_holes(drills: &[Drills], count: u8) -> HoleStatistics {
    let mut holes = Vec::with_capacity(drills.iter().map(|d| d.holes.len()).sum());
    for (file, d) in drills.iter().enumerate() {
        let layers = d.layers.span(count);
        let mut pieces = d.holes.iter().zip(&d.facts).peekable();
        while let Some((first, facts)) = pieces.next() {
            let mut last = first;
            let mut bounds = None;
            // The pieces of one cut follow each other.
            while let Some((next, _)) =
                pieces.next_if(|(h, _)| first.route.is_some() && h.route == first.route)
            {
                let bounds = bounds.get_or_insert_with(|| ends(first));
                bounds.include(next.start);
                bounds.include(next.end);
                last = next;
            }
            holes.push(SourceHole {
                file: Some(file),
                ends: [first.start, last.end],
                cut: bounds.map(|b| [b.min, b.max]),
                diameter: first.diameter,
                plated: first.plated.unwrap_or(true),
                plating: if first.plated.is_some() {
                    facts.plating
                } else {
                    Evidence::Unknown
                },
                layers,
                span: d.span_known,
                protection: first.protection,
                basis: DiameterBasis::Unspecified,
                has_finished: false,
                is_back_drill: facts.function == Some(HoleFunction::BackDrill),
            });
        }
    }
    let files = drills.iter().map(|d| d.path.to_owned()).collect();
    HoleStatistics::count(files, &holes, usize::from(count))
}

/// The box around both ends of a hole.
fn ends(hole: &excellon::Drilled) -> BBox {
    let mut bounds = BBox::EMPTY;
    bounds.include(hole.start);
    bounds.include(hole.end);
    bounds
}

/// Adds the holes of all drill files. A Gerber drill file's hole is dropped when an Excellon
/// file has the same hole (both are usually exported). Keep the Excellon
/// geometry and prefer its explicit plating, but retain unambiguous Gerber
/// plating when the drill program lacks that information.
fn add_holes(board: &mut Board, drills: &[Drills]) {
    board.fabrication.hole_sources = drills.iter().map(|d| d.path.to_owned()).collect();
    let count = board.copper_layer_count;
    // Keep one flag per Gerber piece in source order so the second pass
    // need not search the neighbouring cells again.
    let mut repeated = Vec::new();
    let mut excellon = HoleIndex::default();
    if drills.iter().any(|d| d.from_gerber && !d.holes.is_empty())
        && drills.iter().any(|d| !d.from_gerber && !d.holes.is_empty())
    {
        for d in drills.iter().filter(|d| !d.from_gerber) {
            let span = d.layers.span(count);
            for h in &d.holes {
                excellon.insert(span, h);
            }
        }
        for d in drills.iter().filter(|d| d.from_gerber) {
            let span = d.layers.span(count);
            for (h, facts) in d.holes.iter().zip(&d.facts) {
                repeated.push(excellon.merge(span, h, *facts, d.span_known));
            }
        }
    }
    let mut repeated = repeated.into_iter();
    for (source, d) in drills.iter().enumerate() {
        let span = d.layers.span(count);
        for (h, facts) in d.holes.iter().zip(&d.facts) {
            let duplicate = if d.from_gerber {
                if repeated.next().unwrap_or(false) {
                    continue;
                }
                None
            } else {
                excellon.exact(span, h)
            };
            let plated = h
                .plated
                .unwrap_or_else(|| duplicate.is_none_or(|m| m.plated || !m.non_plated));
            let mut record = HoleRecord {
                function: facts.function,
                plating: facts.plating,
                span: d.span_known,
                source: Some(source),
                ..HoleRecord::new(Owner::Hole(board.holes.len()))
            };
            if let Some(m) = duplicate {
                record.function = record.function.or(m.facts.function);
                record.span = stronger(record.span, m.span_known);
                // Gerber files that disagree with this one, or with each other, confirm nothing.
                if (plated, !plated) == (m.plated, m.non_plated) {
                    record.plating = stronger(record.plating, m.facts.plating);
                }
            }
            board.fabrication.holes.push(record);
            let (dx, dy) = ((h.end.x - h.start.x) as f64, (h.end.y - h.start.y) as f64);
            let length = dx.hypot(dy);
            let center = Point::new(
                i64::midpoint(h.start.x, h.end.x),
                i64::midpoint(h.start.y, h.end.y),
            );
            board.holes.push(Hole {
                position: center,
                drill: Drill {
                    diameter: h.diameter,
                    slot_length: (length > 0.0).then(|| length.round() as i64 + h.diameter),
                    plated,
                    slot_rotation: dy.atan2(dx).to_degrees(),
                    ..Drill::default()
                },
                span,
                protection: match duplicate {
                    Some(m) if h.protection.is_none() => m.protection,
                    _ => h.protection,
                },
                ..Hole::default()
            });
        }
    }
}

/// Assembles the board outline from the profile layer (or, when that has nothing to build it
/// from, from mechanical layer 1). Profile drawings stay in `graphics` as well, as the KiCad
/// reader keeps `Edge.Cuts`. Stroked, dark drawings, dark regions and the drawn paths of dark
/// draws with a non-circular aperture (passed in `regions`) take part; flashes and
/// zero-length draws do not. When the profile does not close, closed contours that cover most
/// of the drawing are kept (the open strokes are notes or dimensions beside the board);
/// otherwise the bounding box becomes the outline and the closed contours become cut-outs.
/// Either way one warning says so. Closed drawings without an area are left out and counted.
fn assemble_outline(
    board: &mut Board,
    regions: &[(Layer, Shape)],
    design: &mut Design,
) -> ProfileReport {
    let report = |source, o: &outline::Outlines, flat| ProfileReport {
        source: Some(source),
        open: o.open_chains,
        flat,
        bounding_box: false,
    };
    let shapes_of = |layer: Layer| -> Vec<Shape> {
        board
            .graphics
            .iter()
            .filter(|g| g.layer == layer && !g.clear && !g.filled)
            .map(|g| g.shape.clone())
            .chain(
                regions
                    .iter()
                    .filter(|(l, _)| *l == layer)
                    .map(|(_, s)| s.clone()),
            )
            .collect()
    };
    let shapes = shapes_of(Layer::BoardOutline);
    let mut all = BBox::EMPTY;
    for s in &shapes {
        all.union(&s.bbox());
    }
    // A box without an area (a single line) is no board either.
    let flat = all.is_empty() || all.width() == 0 || all.height() == 0;
    let mut profile = ProfileReport::default();
    if flat && !shapes.is_empty() {
        let (o, without_area) = outline::assemble_counted(&shapes, outline::DEFAULT_TOLERANCE);
        profile = report(ProfileSource::Profile, &o, without_area);
        design.diagnostics.push(Diagnostic::warning(
            "gerber.layers.open-outline",
            "board outline does not close: the profile drawings enclose no area",
        ));
    }
    if flat {
        let shapes = shapes_of(Layer::Mechanical(1));
        if shapes.is_empty() {
            return profile;
        }
        let (o, without_area) = outline::assemble_counted(&shapes, outline::DEFAULT_TOLERANCE);
        if !o.outlines.is_empty() {
            let has_profile = board.layers.iter().any(|l| l.layer == Layer::BoardOutline);
            design.diagnostics.push(Diagnostic::info(
                "gerber.layers.outline-from-mechanical",
                if has_profile {
                    "the profile layer has nothing to build an outline from; the board outline \
                     is taken from mechanical layer 1"
                } else {
                    "no profile layer; the board outline is taken from mechanical layer 1"
                },
            ));
            profile = report(ProfileSource::Mechanical, &o, without_area);
            board.outlines = o.outlines;
            board.cutouts = o.cutouts;
        } else if profile.source.is_none() {
            profile = report(ProfileSource::Mechanical, &o, without_area);
        }
        return profile;
    }
    let (o, without_area) = outline::assemble_counted(&shapes, outline::DEFAULT_TOLERANCE);
    if without_area > 0 {
        design.diagnostics.push(Diagnostic::warning(
            "gerber.layers.flat-outline",
            format!("{without_area} closed drawing(s) of the profile enclose no area; left out"),
        ));
    }
    let mut profile = report(ProfileSource::Profile, &o, without_area);
    if o.open_segments == 0 {
        board.outlines = o.outlines;
        board.cutouts = o.cutouts;
        return profile;
    }
    let area = |b: &BBox| b.width() as f64 * b.height() as f64;
    let covered = o.outlines.iter().any(|c| {
        let b = c.bbox();
        let t = outline::DEFAULT_TOLERANCE;
        // One covers the whole drawing, or together (a panel) they cover most of it: what is left
        // open lies beside the board.
        b.min.x - t <= all.min.x
            && b.min.y - t <= all.min.y
            && b.max.x + t >= all.max.x
            && b.max.y + t >= all.max.y
    }) || o.outlines.iter().map(|c| area(&c.bbox())).sum::<f64>() >= area(&all) / 2.0;
    let mut message = format!(
        "board outline does not close: {} drawing(s) in {} open chain(s)",
        o.open_segments, o.open_chains
    );
    if covered {
        board.outlines = o.outlines;
        board.cutouts = o.cutouts;
    } else {
        profile.bounding_box = true;
        message.push_str("; the outline is the bounding box of the profile drawings");
        board.outlines = std::iter::once(Contour::rect(all.min, all.max))
            .chain(o.cutouts)
            .collect();
        board.cutouts = o.outlines;
    }
    design
        .diagnostics
        .push(Diagnostic::warning("gerber.layers.open-outline", message));
    profile
}

/// Whether an object puts something on its layer.
fn draws(item: &gerber::Item) -> bool {
    let b = item.shape.bbox();
    !item.clear && (item.width > 0 || item.filled && b.width() > 0 && b.height() > 0)
}

/// Turns warnings of an ODB++ job into diagnostics, one per kind. `subject` stands before their
/// text: a layer, a step or a part of the job.
fn report(design: &mut Design, subject: &str, warnings: &[Warning]) {
    design
        .diagnostics
        .extend(warnings.iter().map(|w| diagnostic(subject, w)));
}

/// Turns the warnings of a file into diagnostics that name it: `name` in the message, and `path`
/// as data.
fn report_file(diagnostics: &mut Vec<Diagnostic>, name: &str, path: &str, warnings: &[Warning]) {
    diagnostics.extend(warnings.iter().map(|w| diagnostic(name, w).in_file(path)));
}

fn diagnostic(subject: &str, w: &Warning) -> Diagnostic {
    let mut diagnostic = Diagnostic::warning(w.code.clone(), format!("{subject}: {}", w.text()));
    diagnostic.severity = w.severity;
    diagnostic.line = w.line;
    diagnostic.count = (w.count > 1).then(|| counted(w.count));
    diagnostic.layer.clone_from(&w.layer);
    diagnostic.items.clone_from(&w.items);
    diagnostic
}

/// Reads a single Gerber or drill file, as text or as bytes, as a board with one layer:
/// [`read_set`] with one file.
pub fn read_file(name: &str, data: impl AsRef<[u8]>) -> Design {
    let data = data.as_ref();
    read_set(&[SourceBytes { name, data }])
}

#[cfg(test)]
mod set_tests {
    //! Whole sets: layer numbering, polarity, outline, holes (GB4, GB5, GB15, GB16, GB22,
    //! GB23, GB29, CX12).
    use super::*;
    use ecad_model::Point;
    use ecad_model::layer::Side;
    use std::fmt::Write as _;

    const FLASH: &str = "%FSLAX24Y24*%%MOMM*%%ADD10C,1*%D10*X0Y0D03*M02*";
    const RECT: &str = "%FSLAX46Y46*%%MOMM*%%ADD10C,0.1*%D10*X0Y0D02*X10000000Y0D01*\
            X10000000Y5000000D01*X0Y5000000D01*X0Y0D01*M02*";

    fn set(files: &[(&str, &str)]) -> Design {
        let files: Vec<SourceFile<'_>> = files
            .iter()
            .map(|&(name, text)| SourceFile { name, text })
            .collect();
        read_set(&files)
    }

    fn codes(d: &Design) -> Vec<&str> {
        d.diagnostics.iter().map(|d| d.code.as_str()).collect()
    }

    #[test]
    fn protel_signal_and_plane_layers_get_their_own_copper_index() {
        let d = set(&[
            ("board.GTL", FLASH),
            ("board.G1", FLASH),
            ("board.GP1", FLASH),
            ("board.G2", FLASH),
            ("board.GP2", FLASH),
            ("board.GBL", FLASH),
        ]);
        let b = d.board.as_ref().unwrap();
        let mut copper: Vec<_> = b.layers.iter().map(|l| l.layer).collect();
        copper.sort();
        copper.dedup();
        assert_eq!(copper.len(), 6);
        assert_eq!(b.copper_layer_count, 6);
        assert_eq!(b.copper_layers().len(), 6);
        assert_eq!(b.negative_planes, [Layer::Copper(3), Layer::Copper(4)]);
        assert_eq!(codes(&d), ["gerber.layers.layer-order"]);
        let name = |l: Layer| &b.layers.iter().find(|i| i.layer == l).unwrap().name;
        assert_eq!(name(Layer::Copper(2)), "board.G2");
        assert_eq!(name(Layer::Copper(3)), "board.GP1");
    }

    #[test]
    fn negative_copper_files_are_listed_as_planes() {
        let plane = "%TF.FileFunction,Copper,L2,Inr,Plane*%\n%TF.FilePolarity,Negative*%\n\
            %FSLAX24Y24*%\n%MOMM*%\n%ADD10C,1.5*%\nD10*\nX100000Y100000D03*\nM02*\n";
        let d = set(&[("plane-In1_Cu.gbr", plane)]);
        let b = d.board.unwrap();
        assert_eq!(b.negative_planes, [Layer::Copper(1)]);
        // An inner layer alone still counts as one of three layers (GB23).
        assert_eq!(b.copper_layer_count, 3);
        assert!(b.copper_layers().contains(&Layer::Copper(1)));
        // The same as a structured comment, and IPNEG.
        let comment =
            "G04 #@! TF.FilePolarity,Negative*\n%FSLAX24Y24*%%MOMM*%%ADD10C,1*%D10*X0Y0D03*M02*";
        let ipneg = "%FSLAX24Y24*%%MOMM*%%IPNEG*%%ADD10C,1*%D10*X0Y0D03*M02*";
        for text in [comment, ipneg] {
            let b = set(&[("b-In2_Cu.gbr", text)]).board.unwrap();
            assert_eq!(b.negative_planes, [Layer::Copper(2)], "{text}");
        }
        let d = set(&[("b-F_Mask.gbr", ipneg)]);
        assert_eq!(codes(&d), ["gerber.layers.negative-image"]);
    }

    /// The review's `gap-Edge_Cuts.gbr`: a rectangle 50 um short of closing and a circle.
    const GAP: &str = "%FSLAX46Y46*%\n%MOMM*%\n%TF.FileFunction,Profile,NP*%\n%ADD10C,0.1*%\nD10*\nG75*\n\
        X0Y0D02*\nX50000000Y0D01*\nX50000000Y30000000D01*\nX0Y30000000D01*\nX0Y50000D01*\n\
        X12000000Y10000000D02*\nG03X12000000Y10000000I-2000000J0D01*\nM02*\n";

    /// GB13 (R16): an Excellon file without a declared format whose holes fall outside the
    /// artwork is read again with the decimal point moved, and the reading that fits is kept.
    #[test]
    fn undeclared_drill_formats_are_fitted_to_the_artwork() {
        let profile = "%FSLAX46Y46*%\n%MOMM*%\n%TF.FileFunction,Profile,NP*%\n%ADD10C,0.1*%\nD10*\n\
            X0Y0D02*\nX50000000Y0D01*\nX50000000Y30000000D01*\nX0Y30000000D01*\nX0Y0D01*\nM02*\n";
        let holes = |d: &Design| -> Vec<Point> {
            d.board
                .as_ref()
                .unwrap()
                .holes
                .iter()
                .map(|h| h.position)
                .collect()
        };
        let codes =
            |d: &Design| -> Vec<String> { d.diagnostics.iter().map(|g| g.code.clone()).collect() };
        // Written with four decimals; the default 3:3 puts the holes 10 times too far.
        let drill = "M48\nMETRIC\nT1C1.0\n%\nT1\nX100000Y100000\nX400000Y200000\nM30\n";
        let d = set(&[("b-Edge_Cuts.gbr", profile), ("b.drl", drill)]);
        assert_eq!(
            holes(&d),
            [Point::from_mm(10.0, 10.0), Point::from_mm(40.0, 20.0)]
        );
        assert_eq!(codes(&d), ["gerber.drill.format-from-artwork"]);
        assert_eq!(d.diagnostics[0].severity, ecad_model::Severity::Info);
        assert!(
            d.diagnostics[0].message.contains("METRIC 2:4"),
            "{:?}",
            d.diagnostics
        );
        // Alone, the same file keeps the default and says so.
        let d = set(&[("b.drl", drill)]);
        assert_eq!(holes(&d)[0], Point::from_mm(100.0, 100.0));
        assert_eq!(codes(&d), ["gerber.drill.undeclared-format"]);
        // A declared format is never changed.
        let declared =
            "M48\nMETRIC,TZ,000.000\nT1C1.0\n%\nT1\nX100000Y100000\nX400000Y200000\nM30\n";
        let d = set(&[("b-Edge_Cuts.gbr", profile), ("b.drl", declared)]);
        assert_eq!(holes(&d)[1], Point::from_mm(400.0, 200.0));
        assert!(codes(&d).is_empty(), "{:?}", d.diagnostics);
        // Holes that fit keep the default.
        let fits = "M48\nMETRIC\nT1C1.0\n%\nT1\nX10000Y10000\nM30\n";
        let d = set(&[("b-Edge_Cuts.gbr", profile), ("b.drl", fits)]);
        assert_eq!(holes(&d), [Point::from_mm(10.0, 10.0)]);
        assert_eq!(codes(&d), ["gerber.drill.undeclared-format"]);
        // No reading fits: the default stays, with a warning after the note.
        let off = "M48\nMETRIC\nT1C1.0\n%\nT1\nX100000Y-900000\nM30\n";
        let d = set(&[("b.drl", off), ("b-Edge_Cuts.gbr", profile)]);
        assert_eq!(holes(&d), [Point::from_mm(100.0, -900.0)]);
        assert_eq!(
            codes(&d),
            [
                "gerber.drill.undeclared-format",
                "gerber.drill.outside-artwork"
            ]
        );
    }

    /// DR18 (R10): a profile drawn with a zero-size aperture still gives the outline, and its
    /// drawings are stored not stroked, so `Stroke.width == 0` keeps meaning hairline.
    #[test]
    fn zero_size_draws_are_stored_not_stroked() {
        let profile = "%FSLAX46Y46*%\n%MOMM*%\n%TF.FileFunction,Profile,NP*%\n%ADD10C,0*%\nD10*\n\
            X0Y0D02*\nX50000000Y0D01*\nX50000000Y30000000D01*\nX0Y30000000D01*\nX0Y0D01*\nM02*\n";
        let d = set(&[("z-Edge_Cuts.gbr", profile)]);
        let b = d.board.as_ref().unwrap();
        assert_eq!(b.graphics.len(), 4);
        assert!(b.graphics.iter().all(|g| g.stroke.is_none() && !g.filled));
        assert_eq!(b.outlines.len(), 1);
        assert!(
            d.diagnostics
                .iter()
                .any(|g| g.code == "gerber.gerber.zero-size-draw"),
            "{:?}",
            d.diagnostics
        );
    }

    #[test]
    fn an_open_outline_is_not_replaced_by_another_closed_shape() {
        let d = set(&[("gap-Edge_Cuts.gbr", GAP)]);
        assert_eq!(codes(&d), ["gerber.layers.open-outline"]);
        let b = d.board.as_ref().unwrap();
        assert_eq!(
            b.graphics
                .iter()
                .filter(|g| g.layer == Layer::BoardOutline)
                .count(),
            5
        );
        let bb = b.bbox();
        assert_eq!(bb.min, Point::new(0, 0));
        assert_eq!(bb.max, Point::new(50_000_000, 30_000_000));
        assert_eq!(b.outlines.len(), 1);
        assert_eq!(b.cutouts.len(), 1);
        // Closed: no warning, graphics still kept, the circle is a cut-out.
        let closed = GAP.replace("X0Y50000D01*", "X0Y0D01*");
        let d = set(&[("ok-Edge_Cuts.gbr", &closed)]);
        assert!(d.diagnostics.is_empty(), "{:?}", d.diagnostics);
        let b = d.board.unwrap();
        assert_eq!(
            (b.outlines.len(), b.cutouts.len(), b.graphics.len()),
            (1, 1, 5)
        );
        // A flash on the profile layer is no outline.
        let d = set(&[(
            "f-Edge_Cuts.gbr",
            "%FSLAX24Y24*%%MOMM*%%ADD10C,4*%D10*X0Y0D03*M02*",
        )]);
        let outlines = d.board.unwrap().outlines;
        assert!(outlines.is_empty(), "{outlines:?}");
    }

    #[test]
    fn a_finely_tessellated_outline_closes() {
        // GB29: 80 000 strokes of about 3.9 um each.
        let n = 80_000;
        let mut t = String::from("%FSLAX46Y46*%%MOMM*%%ADD10C,0.1*%D10*");
        for i in 0..=n {
            let a = std::f64::consts::TAU * f64::from(i % n) / f64::from(n);
            let (x, y) = ((50e6 * a.cos()).round(), (50e6 * a.sin()).round());
            write!(t, "X{x}Y{y}D0{}*", if i == 0 { 2 } else { 1 }).unwrap();
        }
        let b = set(&[("c-Edge_Cuts.gbr", &t)]).board.unwrap();
        assert_eq!(b.outlines.len(), 1);
    }

    #[test]
    fn mechanical_one_is_the_outline_without_a_profile_layer() {
        let d = set(&[("b.GTL", FLASH), ("b.GM1", RECT)]);
        assert_eq!(codes(&d), ["gerber.layers.outline-from-mechanical"]);
        assert_eq!(d.board.unwrap().outlines.len(), 1);
    }

    #[test]
    fn blind_drill_files_carry_their_span() {
        let blind =
            "M48\n; #@! TF.FileFunction,Plated,1,2,Blind\nMETRIC\nT1C0.2\n%\nT1\nX1.0Y1.0\nM30\n";
        let through =
            "M48\n; #@! TF.FileFunction,Plated,1,4,PTH\nMETRIC\nT1C0.3\n%\nT1\nX2.0Y1.0\nM30\n";
        let buried = "M48\nMETRIC\nT1C0.2\n%\nT1\nX3.0Y1.0\nM30\n";
        let d = set(&[
            ("b-F_Cu.gbr", FLASH),
            ("b-In1_Cu.gbr", FLASH),
            ("b-In2_Cu.gbr", FLASH),
            ("b-B_Cu.gbr", FLASH),
            ("b-front-in1.drl", blind),
            ("b-PTH.drl", through),
            ("b-2-3.drl", buried),
        ]);
        let b = d.board.unwrap();
        assert_eq!(
            b.holes[0].span,
            Some(LayerSpan {
                from: Layer::TOP_COPPER,
                to: Layer::Copper(1)
            })
        );
        assert_eq!(b.holes[1].span, None);
        assert_eq!(
            b.holes[2].span,
            Some(LayerSpan {
                from: Layer::Copper(1),
                to: Layer::Copper(2)
            })
        );
        // Each layer is listed once (GB23).
        assert_eq!(
            b.layers.iter().filter(|l| l.layer == Layer::Drill).count(),
            1
        );
    }

    /// G6-3: a pair read only from a drill file's name is kept when the set's copper has both
    /// layers; a date or a revision in the name never sets the stack.
    #[test]
    fn a_date_in_a_drill_name_is_not_a_layer_pair() {
        let drill = "M48\nMETRIC\nT1C0.3\n%\nT1\nX1.0Y1.0\nM30\n";
        for (top, bottom, name) in [
            ("MyBoard.GTL", "MyBoard.GBL", "MyBoard_2024-05-17.drl"),
            ("board.GTL", "board.GBL", "board-12-19.drl"),
            ("board.GTL", "board.GBL", "board_2024-12-19.drl"),
            ("b-F_Cu.gbr", "b-B_Cu.gbr", "b-rev-2-3.drl"),
        ] {
            let d = set(&[(top, FLASH), (bottom, FLASH), (name, drill)]);
            let b = d.board.as_ref().unwrap();
            assert_eq!(b.copper_layer_count, 2, "{name}");
            assert_eq!(b.holes.len(), 1, "{name}");
            assert_eq!(b.holes[0].span, None, "{name}");
        }
        let ignored = |d: &Design| {
            codes(d)
                .iter()
                .filter(|c| **c == "gerber.drill.layer-pair-ignored")
                .count()
        };
        let d = set(&[
            ("board.GTL", FLASH),
            ("board.GBL", FLASH),
            ("board-12-19.drl", drill),
        ]);
        assert_eq!(ignored(&d), 1, "{:?}", d.diagnostics);
        // Four copper layers: an Allegro pair keeps its blind span.
        let d = set(&[
            ("board.GTL", FLASH),
            ("board.G1", FLASH),
            ("board.G2", FLASH),
            ("board.GBL", FLASH),
            ("board-1-2.drl", drill),
        ]);
        assert_eq!(ignored(&d), 0, "{:?}", d.diagnostics);
        let b = d.board.unwrap();
        assert_eq!(b.copper_layer_count, 4);
        assert_eq!(
            b.holes[0].span,
            Some(LayerSpan {
                from: Layer::TOP_COPPER,
                to: Layer::Copper(1)
            })
        );
    }

    #[test]
    fn partial_artwork_respects_x2_bottom_depth_and_kicad_drill_names() {
        let drill = "METRIC\nT1C0.2\nX1.0Y2.0\nM30\n";
        let bottom = format!("%TF.FileFunction,Copper,L6,Bot*%{FLASH}");
        let explicit = format!("; #@! TF.FileFunction,Plated,3,4,Buried\n{drill}");
        let b = set(&[
            ("b-B_Cu.gbr", &bottom),
            ("b-front-in1.drl", drill),
            ("b-IN1-IN2.drl", drill),
            ("b-in2-back.drl", drill),
            ("b-front-back.drl", drill),
            ("b-front-in3.drl", &explicit),
        ])
        .board
        .unwrap();
        assert_eq!(b.copper_layer_count, 6);
        let spans: Vec<_> = b
            .holes
            .iter()
            .map(|h| h.span.map(|s| (s.from, s.to)))
            .collect();
        assert_eq!(
            spans,
            [
                Some((Layer::TOP_COPPER, Layer::Copper(1))),
                Some((Layer::Copper(1), Layer::Copper(2))),
                Some((Layer::Copper(2), Layer::BOTTOM_COPPER)),
                None,
                Some((Layer::Copper(2), Layer::Copper(3))),
            ]
        );
        let b = set(&[("b-in2-back.drl", drill)]).board.unwrap();
        assert_eq!(b.copper_layer_count, 4);
    }

    #[test]
    fn gerber_and_excellon_drills_match_by_span_and_undirected_slot() {
        let slot = "%TF.FileFunction,Plated,1,2,Blind*%%FSLAX24Y24*%%MOMM*%\
            %ADD10C,0.4*%D10*X10000Y0D02*X20000D01*X0Y0D03*M02*";
        let drill = "METRIC\nT1C0.4\nX2.0Y0.0G85X1.0\nX0.0Y0.0\nM30\n";
        for (name, count) in [
            ("b-front-in1.drl", 2),
            ("b-in1-in2.drl", 4),
            ("b-PTH.drl", 4),
        ] {
            let b = set(&[("b-In2_Cu.gbr", FLASH), ("b.gbr", slot), (name, drill)])
                .board
                .unwrap();
            assert_eq!(b.holes.len(), count, "{name}");
        }
    }

    #[test]
    fn gerber_drill_arcs_follow_excellon_routes_and_leave_clear_artwork() {
        let arc = "%TF.FileFunction,NonPlated,1,2,NPTH,Route*%%FSLAX24Y24*%%MOMM*%\
            %ADD10C,0.4*%D10*X0Y0D02*G03X100000Y0I50000J0D01*%LPC*%X0Y0D03*M02*";
        let drill = "METRIC\nT1C0.4\nG00X0.0Y0.0\nG03X10.0Y0.0I5.0J0.0\nM30\n";
        let g = set(&[("b.gbr", arc)]).board.unwrap();
        let e = set(&[("b-NPTH.drl", drill)]).board.unwrap();
        assert!(g.holes.len() > 2);
        assert!(
            g.holes
                .iter()
                .all(|h| h.drill.slot_length.is_some() && !h.drill.plated)
        );
        assert_eq!(g.holes, e.holes);
        assert_eq!(g.graphics.len(), 1);
        assert!(g.graphics[0].clear);
        let both = set(&[("b.gbr", arc), ("b-NPTH.drl", drill)]).board.unwrap();
        assert_eq!(both.holes, e.holes);
        let oversized = arc
            .replace("C,0.4", "C,100.01")
            .replace("%LPC*%", "G01X0D01*%LPC*%");
        let drawing = set(&[("b.gbr", &oversized)]);
        assert_eq!(codes(&drawing), ["gerber.drill.unsupported"]);
        let board = drawing.board.unwrap();
        assert_eq!(board.holes, []);
        assert_eq!(board.graphics.len(), 3);
    }

    #[test]
    fn duplicate_excellon_slots_retain_unambiguous_gerber_plating() {
        let route = "%TF.FileFunction,NonPlated,1,2,NPTH,Route*%%FSLAX24Y24*%%MOMM*%\
            %ADD10C,0.4*%D10*X10000Y10000D02*X20000Y10000D01*M02*";
        let drill = "METRIC,TZ\nT1C0.4\nX2000Y1000G85X1000Y1000\nM30\n";
        for files in [
            [("b.gbr", route), ("b.drl", drill)],
            [("b.drl", drill), ("b.gbr", route)],
        ] {
            let b = set(&files).board.unwrap();
            assert_eq!(b.holes.len(), 1);
            assert!(!b.holes[0].drill.plated);
            assert_eq!(b.holes[0].drill.slot_length, Some(1_400_000));
        }
        let b = set(&[("b.gbr", route), ("b-PTH.drl", drill)])
            .board
            .unwrap();
        assert!(b.holes[0].drill.plated);
    }

    #[test]
    fn repeated_drills_share_only_their_own_gerber_evidence() {
        let plot = "%TF.FileFunction,NonPlated,1,2,NPTH*%%FSLAX46Y46*%%MOMM*%\
            %ADD10C,0.6*%D10*X-3000Y0D03*M02*";
        // Both tools hit the origin. Only that position is within 3 µm of the plot.
        let file = "METRIC\nT1C0.6\nX0.0Y0.0\nT2C0.6\nX0.0Y0.0\nX0.003\nM30\n";
        let board = set(&[("a.gbr", plot), ("a.drl", file)]).board.unwrap();
        let plating: Vec<_> = board.holes.iter().map(|h| h.drill.plated).collect();
        assert_eq!(plating, [false, false, true]);
    }

    #[test]
    fn gerber_drill_files_become_holes() {
        let pth = "%TF.FileFunction,Plated,1,2,PTH*%%FSLAX35Y35*%%MOMM*%%ADD20C,0.9*%\
            %ADD21C,0.6*%D20*X250000Y-150000D03*D21*X1200000Y400000D03*Y700000D03*\
            D20*X0Y0D02*Y200000D01*M02*";
        let b = set(&[("panel-PTH-drl.gbr", pth)]).board.unwrap();
        let holes: Vec<_> = b
            .holes
            .iter()
            .map(|h| (h.position, h.drill.diameter, h.drill.slot_length))
            .collect();
        let p = Point::from_mm;
        assert_eq!(
            holes,
            [
                (p(2.5, -1.5), 900_000, None),
                (p(12.0, 4.0), 600_000, None),
                (p(12.0, 7.0), 600_000, None),
                (p(0.0, 1.0), 900_000, Some(2_900_000)),
            ]
        );
        assert!(b.holes.iter().all(|h| h.drill.plated));
        assert!(b.graphics.is_empty(), "{:?}", b.graphics);
        // With the Excellon file of the same holes, they count once.
        let drl = "M48\nMETRIC\nT1C0.6\n%\nT1\nX12.0Y4.0\nX12.0Y7.0\nM30\n";
        let b = set(&[("panel-PTH-drl.gbr", pth), ("panel-PTH.drl", drl)])
            .board
            .unwrap();
        assert_eq!(b.holes.len(), 4);
        // A drill map stays artwork.
        let map = pth.replace("Plated,1,2,PTH", "Drillmap");
        let b = set(&[("b-drl_map.gbr", &map)]).board.unwrap();
        assert!(b.holes.is_empty(), "{:?}", b.holes);
        assert_eq!(b.graphics.len(), 4);
    }

    #[test]
    fn mixed_drill_apertures_keep_plating_on_repeats_slots_and_redefinition() {
        let mixed = "%TF.FileFunction,MixedPlating,1,2*%%FSLAX35Y35*%%MOMM*%\
            %TA.AperFunction,NonPlated,NPTH,ComponentDrill*%%ADD10C,0.6*%\
            G04 #@! TA.AperFunction,Plated,PTH,ViaDrill,VII*%ADD11C,0.4*%\
            %TD.AperFunction*%%SRX2Y1I5J0*%D10*X100000Y200000D03*\
            D11*X200000D03*%SR*%D10*X300000D02*X400000D01*\
            %ADD10C,0.5*%D10*X500000D03*M02*";
        for (name, fallback) in [("holes-PTH.gbr", true), ("holes-NPTH.gbr", false)] {
            let board = set(&[(name, mixed)]).board.unwrap();
            let plating: Vec<_> = board.holes.iter().map(|h| h.drill.plated).collect();
            assert_eq!(plating, [false, true, false, true, false, fallback]);
            assert!(board.holes[3].protection.capped);
            assert!(board.holes[4].drill.slot_length.is_some());
            assert!(board.holes[5].protection.is_none());
        }
        let fixed = mixed.replace("MixedPlating", "Plated");
        let board = set(&[("holes.gbr", &fixed)]).board.unwrap();
        assert!(board.holes.iter().all(|h| h.drill.plated));
        let escaped = mixed
            .replace("NonPlated", "Non\\u0050lated")
            .replace("VII", "V\\u0049I");
        assert_eq!(
            set(&[("holes.gbr", &escaped)]),
            set(&[("holes.gbr", mixed)])
        );
    }

    /// GT-DRILL-7.2: a file of plated and unplated holes gives holes too. Its name or a matching
    /// Excellon file may say which they are.
    #[test]
    fn gerber_drill_files_of_mixed_plating_become_holes() {
        let mixed = "%TF.FileFunction,MixedPlating,1,2*%%FSLAX35Y35*%%MOMM*%%ADD10C,0.6*%\
            D10*X100000Y200000D03*X300000Y200000D03*M02*";
        let d = set(&[("holes.gbr", mixed)]);
        assert!(d.diagnostics.is_empty(), "{:?}", d.diagnostics);
        let b = d.board.unwrap();
        assert_eq!(b.layers[0].layer, Layer::Drill);
        assert!(b.graphics.is_empty(), "{:?}", b.graphics);
        assert_eq!(b.holes.len(), 2);
        assert!(b.holes.iter().all(|h| h.drill.plated));
        let b = set(&[("holes-NPTH.gbr", mixed)]).board.unwrap();
        assert!(b.holes.iter().all(|h| !h.drill.plated));
        // The Excellon file knows one of the two.
        let drill = "METRIC,TZ\n;TYPE=NON_PLATED\nT1C0.6\nX3000Y2000\nM30\n";
        let b = set(&[("holes.gbr", mixed), ("holes.drl", drill)])
            .board
            .unwrap();
        let plated: Vec<_> = b
            .holes
            .iter()
            .map(|h| (h.position.x, h.drill.plated))
            .collect();
        assert_eq!(plated.len(), 2, "{plated:?}");
        assert!(plated.contains(&(1_000_000, true)), "{plated:?}");
        assert!(plated.contains(&(3_000_000, false)), "{plated:?}");
    }

    /// GT-LAYER-1.5: the note says what the reader takes, and where a job file belongs.
    #[test]
    fn files_left_out_of_a_set_are_explained() {
        let d = set(&[("notes.txt", "hello"), ("amp.gbrjob", "{}")]);
        assert_eq!(codes(&d), ["gerber.layers.unknown-file"; 2]);
        let text = |k: usize| d.diagnostics[k].message.as_str();
        assert!(text(0).contains("netlist"), "{}", text(0));
        assert!(text(1).contains("job file"), "{}", text(1));
    }

    #[test]
    fn layer_names_match_the_kicad_reader() {
        for (name, layer) in [
            ("b-Dwgs_User.gbr", Layer::User(0)),
            ("b-User_Drawings.gbr", Layer::User(0)),
            ("b-Cmts_User.gbr", Layer::User(1)),
            ("b-Eco2_User.gbr", Layer::User(3)),
            ("b-User_2.gbr", Layer::Mechanical(2)),
            ("b-Margin.gbr", Layer::Mechanical(0)),
            ("b.GD1", Layer::Drill),
            ("b.GG1", Layer::Drill),
            ("b.GM1", Layer::Mechanical(1)),
            ("b.dim", Layer::BoardOutline),
            ("b.bot", Layer::BOTTOM_COPPER),
            ("b-F_Fab.gbr", Layer::Fabrication(Side::Top)),
            ("unknown.gbr", Layer::User(FIRST_FREE_USER_LAYER)),
        ] {
            let b = set(&[(name, FLASH)]).board.unwrap();
            assert_eq!(b.layers[0].layer, layer, "{name}");
        }
    }

    #[test]
    fn boards_get_the_default_thickness() {
        let b = set(&[("b.drl", "M48\nMETRIC\nT1C1.0\n%\nT1\nX1.0Y1.0\nM30\n")])
            .board
            .unwrap();
        assert_eq!(b.thickness, ecad_model::layer::DEFAULT_BOARD_THICKNESS);
        assert!(!b.bbox().is_empty());
    }

    /// CX23: every diagnostic code of a set is
    /// `gerber.<gerber|drill|layers|netlist>.<kebab-name>`.
    #[test]
    fn diagnostic_codes_follow_the_grammar() {
        let d = set(&[
            (
                "a.gbr",
                "%FSLAX24Y24*%%MOMM*%%XX*%D10*X0Y0D03*%MIA1B0*%X1Y1*M02*",
            ),
            ("b.drl", "M48\nMETRIC\nT1C1.0\n%\nT2\nX1Y1\nM30\n"),
            ("c.drl", "M48\nMETRIC\nT1C1.0\n%\nT1\nX1Y1\nM30\n"),
            ("b.GP1", FLASH),
            ("b.GP1", FLASH),
            ("gap-Edge_Cuts.gbr", GAP),
            ("readme.txt", "hello"),
            ("b.ipc", "P  UNITS CUST 1\n317broken\n378broken\n999\n"),
        ]);
        assert!(codes(&d).iter().any(|c| c.starts_with("gerber.netlist.")));
        assert!(d.diagnostics.len() >= 8, "{:?}", d.diagnostics);
        for diag in &d.diagnostics {
            let parts: Vec<&str> = diag.code.split('.').collect();
            assert_eq!(parts.len(), 3, "{}", diag.code);
            assert_eq!(parts[0], "gerber");
            assert!(["gerber", "drill", "layers", "netlist"].contains(&parts[1]));
            assert!(
                !parts[2].is_empty()
                    && parts[2]
                        .bytes()
                        .all(|b| b.is_ascii_lowercase() || b == b'-'),
                "{}",
                diag.code
            );
        }
    }

    #[test]
    fn nets_are_interned_once() {
        let mut t = String::from("%FSLAX24Y24*%%MOMM*%%ADD10C,1*%D10*");
        for k in 0..200 {
            write!(t, "%TO.N,N{}*%X{k}0000Y0D03*", k % 7).unwrap();
        }
        t.push_str("%TO.N,*%X0Y0D03*M02*");
        let b = set(&[("b-F_Cu.gbr", &t)]).board.unwrap();
        assert_eq!(b.nets.len(), 7);
        assert!(b.nets.iter().all(|n| !n.name.is_empty()));
        assert_eq!(b.graphics[8].net, b.graphics[1].net);
        assert_eq!(b.graphics[200].net, None);
    }

    /// G4-8: a solder mask marked `Negative` (KiCad) shows the openings, as the model does;
    /// one marked `Positive` is reported; a file's own polarity wins over a `.GP<n>` name.
    #[test]
    fn file_polarity_of_masks_and_planes() {
        let mask = |polarity: &str| {
            format!(
                "%TF.FileFunction,Soldermask,Top*%%TF.FilePolarity,{polarity}*%\
                 %FSLAX24Y24*%%MOMM*%%ADD10C,1*%D10*X0Y0D03*M02*"
            )
        };
        let d = set(&[("m-F_Mask.gbr", &mask("Negative"))]);
        assert!(d.diagnostics.is_empty(), "{:?}", d.diagnostics);
        let d = set(&[("m-F_Mask.gbr", &mask("Positive"))]);
        assert_eq!(codes(&d), ["gerber.layers.positive-mask"]);
        // Negative on another non-copper layer is still reported.
        let legend = "%TF.FileFunction,Legend,Top*%%TF.FilePolarity,Negative*%\
            %FSLAX24Y24*%%MOMM*%%ADD10C,1*%D10*X0Y0D03*M02*";
        assert_eq!(
            codes(&set(&[("l.gbr", legend)])),
            ["gerber.layers.negative-image"]
        );
        let plane = "%TF.FileFunction,Copper,L2,Inr,Plane*%%TF.FilePolarity,Positive*%\
            %FSLAX24Y24*%%MOMM*%%ADD10C,1*%D10*X0Y0D03*M02*";
        let b = set(&[("x2.GP1", plane)]).board.unwrap();
        assert!(b.negative_planes.is_empty(), "{:?}", b.negative_planes);
        assert_eq!(
            set(&[("x.GP1", FLASH)])
                .board
                .unwrap()
                .negative_planes
                .len(),
            1
        );
    }

    /// G4-12: a file kept as a user layer says so; a generic word name is identified.
    #[test]
    fn unidentified_files_are_reported() {
        let d = set(&[("notes.gbr", FLASH), ("copper_top.gbr", FLASH)]);
        assert_eq!(codes(&d), ["gerber.layers.unidentified"]);
        assert!(d.diagnostics[0].message.starts_with("notes.gbr"));
        assert_eq!(d.board.unwrap().copper_layer_count, 1);
    }

    /// G4-4: an outline that closes, with a dimension line drawn beside it on the profile
    /// layer, stays the board.
    #[test]
    fn open_strokes_beside_a_closed_outline_are_not_the_board() {
        let dim = "%FSLAX46Y46*%%MOMM*%%ADD10C,0.1*%D10*X0Y0D02*X50000000Y0D01*\
            X50000000Y30000000D01*X0Y30000000D01*X0Y0D01*\
            X0Y-5000000D02*X50000000Y-5000000D01*X0Y-4000000D02*X0Y-6000000D01*M02*";
        let d = set(&[("dim.GKO", dim)]);
        assert_eq!(codes(&d), ["gerber.layers.open-outline"]);
        let b = d.board.unwrap();
        assert_eq!(b.outlines.len(), 1);
        assert!(b.cutouts.is_empty(), "{:?}", b.cutouts);
        let bb = b.outlines[0].bbox();
        assert_eq!((bb.width(), bb.height()), (50_000_000, 30_000_000));
    }

    /// G4-5: a profile written as a region is the outline; a flash is not.
    #[test]
    fn a_profile_region_is_the_outline() {
        let region = "%TF.FileFunction,Profile,NP*%%FSLAX46Y46*%%MOMM*%%ADD10C,0.1*%G36*\
            X0Y0D02*G01X50000000Y0D01*X50000000Y30000000D01*X0Y30000000D01*X0Y0D01*G37*M02*";
        let d = set(&[("r-Edge_Cuts.gbr", region)]);
        assert!(d.diagnostics.is_empty(), "{:?}", d.diagnostics);
        let b = d.board.unwrap();
        assert_eq!(b.outlines.len(), 1);
        let bb = b.outlines[0].bbox();
        assert_eq!((bb.width(), bb.height()), (50_000_000, 30_000_000));
        let flash = "%TF.FileFunction,Profile,NP*%%FSLAX46Y46*%%MOMM*%%ADD10R,50X30*%D10*\
            X0Y0D03*M02*";
        let b = set(&[("f-Edge_Cuts.gbr", flash)]).board.unwrap();
        assert!(b.outlines.is_empty(), "{:?}", b.outlines);
    }

    /// G6-4: a profile drawn with a rectangular aperture is the outline, as with a round one.
    #[test]
    fn a_profile_drawn_with_a_square_aperture_is_the_outline() {
        let square = "X0Y0D02*G01X10000000Y0D01*X10000000Y10000000D01*X0Y10000000D01*X0Y0D01*";
        for aperture in ["R,0.1X0.1", "O,0.2X0.1", "P,0.2X6"] {
            let gko = format!("%FSLAX46Y46*%%MOMM*%%ADD10{aperture}*%D10*{square}M02*");
            let d = set(&[("board.GKO", &gko)]);
            assert!(!codes(&d).contains(&"gerber.layers.open-outline"), "{d:?}");
            let b = d.board.unwrap();
            assert_eq!(b.outlines.len(), 1, "{aperture}: {:?}", b.outlines);
            assert!(b.cutouts.is_empty(), "{:?}", b.cutouts);
            let bb = b.outlines[0].bbox();
            assert_eq!(
                (bb.width(), bb.height()),
                (10_000_000, 10_000_000),
                "{aperture}"
            );
            // The swept body is still drawn.
            assert!(b.graphics.iter().all(|g| g.filled), "{:?}", b.graphics);
        }
        // Straight sides and half-circle ends (a rectangle swept along an arc).
        // It is the outline the same path gives with a round aperture.
        let slot = |aperture: &str| {
            format!(
                "%FSLAX46Y46*%%MOMM*%%ADD10{aperture}*%D10*G75*X0Y0D02*G01X10000000Y0D01*\
                 G03X10000000Y10000000I0J5000000D01*G01X0Y10000000D01*\
                 G03X0Y0I0J-5000000D01*M02*"
            )
        };
        let round = set(&[("board.GKO", &slot("C,0.1"))]).board.unwrap();
        let d = set(&[("board.GKO", &slot("R,0.1X0.1"))]);
        assert!(!codes(&d).contains(&"gerber.layers.open-outline"), "{d:?}");
        let b = d.board.unwrap();
        assert_eq!(b.outlines.len(), 1, "{:?}", b.outlines);
        assert_eq!(b.outlines, round.outlines);
        let bb = b.outlines[0].bbox();
        assert!((bb.width() - 20_000_000).abs() < 5_000, "{bb:?}");
        assert_eq!(bb.height(), 10_000_000);
    }

    /// G4-6: an empty profile file does not block the mechanical layer 1 outline.
    #[test]
    fn an_empty_profile_falls_back_to_mechanical_one() {
        let empty = "%FSLAX46Y46*%%MOMM*%M02*";
        let d = set(&[("b.GTL", FLASH), ("b.GM1", RECT), ("b.GKO", empty)]);
        assert_eq!(codes(&d), ["gerber.layers.outline-from-mechanical"]);
        assert!(
            d.diagnostics[0]
                .message
                .contains("profile layer has nothing")
        );
        assert_eq!(d.board.unwrap().outlines.len(), 1);
    }

    /// G4-1: a set whose only outer copper is the bottom still has the bottom in its stack.
    #[test]
    fn bottom_copper_alone_is_in_the_stack() {
        for files in [
            &[("b.GBL", FLASH)][..],
            &[("b.GBL", FLASH), ("b.GTO", FLASH), ("b.GBS", FLASH)][..],
        ] {
            let b = set(files).board.unwrap();
            assert_eq!(b.copper_layer_count, 2);
            assert!(b.copper_layers().contains(&Layer::BOTTOM_COPPER));
        }
        assert_eq!(
            set(&[("b.GTL", FLASH)]).board.unwrap().copper_layer_count,
            1
        );
    }
}

#[cfg(test)]
mod budget_tests {
    //! FZ8-6, GT-LIMIT-1.2: the limits of a set, lowered so that small files reach them.
    use super::*;

    fn read(files: &[(&str, &str)], limits: Limits) -> Design {
        let files: Vec<_> = files
            .iter()
            .map(|&(name, text)| SourceFile { name, text }.into())
            .collect();
        let options = SetOptions {
            limits,
            ..SetOptions::default()
        };
        read_set_with(&files, &options).design
    }

    const COPPER: &str = "%FSLAX24Y24*%%MOMM*%%ADD10R,1X1*%%SRX10Y10I2J2*%D10*X0Y0D03*%SR*%M02*";
    const DRILL: &str = "METRIC\nT1C0.5\nX1.0Y1.0\nR99X1.0\nM30\n";
    const PLENTY: usize = 1_000_000;

    fn budget(objects: usize, segments: usize, holes: usize) -> Limits {
        Limits {
            objects,
            segments,
            holes,
            ..Limits::default()
        }
    }

    #[test]
    fn the_files_of_a_set_share_one_limit() {
        let files = [
            ("m-F_Cu.gbr", COPPER),
            ("m-In1_Cu.gbr", COPPER),
            ("m-In2_Cu.gbr", COPPER),
            ("m-B_Cu.gbr", COPPER),
            ("a.drl", DRILL),
            ("b.drl", DRILL),
            ("c.drl", DRILL),
        ];
        let whole = read(&files, budget(PLENTY, PLENTY, PLENTY));
        assert!(whole.diagnostics.is_empty(), "{:?}", whole.diagnostics);
        let whole = whole.board.unwrap();
        assert_eq!((whole.graphics.len(), whole.holes.len()), (400, 300));
        for limits in [
            budget(150, PLENTY, 150),
            // A square is its shape and four sides.
            budget(PLENTY, 150 * 5 + 4, 150),
        ] {
            let cut = read(&files, limits);
            let codes: Vec<_> = cut
                .diagnostics
                .iter()
                .map(|d| (d.code.as_str(), &d.message[..5]))
                .collect();
            assert_eq!(
                codes,
                [
                    ("gerber.gerber.limit", "m-In1"),
                    ("gerber.gerber.limit", "m-In2"),
                    ("gerber.gerber.limit", "m-B_C"),
                    ("gerber.drill.limit", "b.drl"),
                    ("gerber.drill.limit", "c.drl"),
                ]
            );
            let board = cut.board.unwrap();
            assert_eq!((board.graphics.len(), board.holes.len()), (150, 150));
            // Every file still has its layer.
            assert_eq!(board.layers.len(), 5);
            assert_eq!(board.copper_layer_count, 4);
        }
    }

    #[test]
    fn a_gerber_drill_file_shares_the_hole_limit() {
        let gerber = COPPER
            .replace("%FS", "%TF.FileFunction,Plated,1,2,PTH*%%FS")
            .replace("R,1X1", "C,1");
        let limits = budget(PLENTY, PLENTY, 150);
        let d = read(&[("a.drl", DRILL), ("b-drl.gbr", &gerber)], limits);
        assert_eq!(d.board.unwrap().holes.len(), 150);
        assert_eq!(d.diagnostics.len(), 1, "{:?}", d.diagnostics);
        assert_eq!(d.diagnostics[0].code, "gerber.drill.limit");
    }

    /// What is written out object by object always fits.
    #[test]
    fn a_large_set_without_repeats_fits() {
        let bytes = 1_000_000_000;
        let mut budget = SetBudget::default();
        budget.allow(bytes);
        let (items, segments, _) = budget.images.left();
        assert!(items.min(segments) > bytes / BYTES_PER_OBJECT);
    }

    /// The images are not read in full first: what a set has left bounds each file, and the
    /// work of the apertures is shared too.
    #[test]
    fn a_file_stops_at_what_the_set_has_left() {
        let huge = COPPER.replace("X10Y10", "X3000Y3000");
        let mut left = SetBudget::new(&budget(150, PLENTY, 0));
        let (image, _) = left.read_gerber(&huge);
        assert_eq!(image.items.len(), 150);
        assert!(image.items.capacity() < 1_000);
        assert!(left.images.is_full());
        let macros = format!(
            "%FSLAX24Y24*%%MOMM*%%AMA*{}%%ADD10A*%D10*X0Y0D03*M02*",
            "21,1,1,1,0,0,0*".repeat(1_000)
        );
        let mut left = SetBudget::new(&budget(PLENTY, PLENTY, 0));
        let (_, _, before) = left.images.left();
        assert_eq!(left.read_gerber(&macros).0.warnings, []);
        let (_, _, after) = left.images.left();
        assert!(before - after > 15_000, "{before} {after}");
    }
}

#[cfg(test)]
mod golden {
    //! Guards for refactors: what the reader decides about every fixture must not change
    //! ([`crate::summary::design`]). When a deliberate change alters the output of a fixture,
    //! the failure prints its summary and its new line for [`EXPECTED`].

    fn files(dir: &std::path::Path, out: &mut Vec<std::path::PathBuf>) {
        for e in std::fs::read_dir(dir).unwrap() {
            let p = e.unwrap().path();
            if p.is_dir() {
                files(&p, out);
            } else if p.extension().is_some_and(|x| x != "md") {
                out.push(p);
            }
        }
    }

    fn board(path: &str) -> ecad_model::Board {
        let text = std::fs::read_to_string(format!("tests/fixtures/{path}")).unwrap();
        let name = path.rsplit('/').next().unwrap();
        crate::read_file(name, &text).board.unwrap()
    }

    /// The fixtures whose model changed for a reason (GB27): what is now right about each.
    #[test]
    fn fixtures_that_were_wrong() {
        use ecad_model::Point;
        use ecad_model::geometry::Shape;
        // GB11: a single-quadrant zero-length arc is a dot of the aperture.
        let b = board("arc-strokes/zero-length.gbr");
        assert_eq!(
            b.graphics[0].shape,
            Shape::Circle {
                center: Point::ZERO,
                radius: 3_175_000
            }
        );
        // GB10: routed lines become slots, routed arcs chains of slots.
        assert_eq!(board("drill/linear-route.drl").holes.len(), 2);
        let arcs = board("drill/arc-route.drl");
        assert!(arcs.holes.len() > 4);
        assert!(arcs.holes.iter().all(|h| h.drill.slot_length.is_some()));
        // GB7: the macro is flashed clear over a dark square. Its exposure-off circle at
        // (0, 0.35 in) cuts both bars, so the square shows through there, and the macro adds
        // no dark item.
        let b = board("macros/clear-with-multiple-exposures.gbr");
        assert!(!b.graphics[0].clear);
        assert!(b.graphics[1..].iter().all(|g| g.clear));
        let state = |at: Point| {
            let inside = |c: &ecad_model::geometry::Contour| {
                ecad_model::outline::point_in_polygon(at, &c.flatten(100.0))
            };
            let mut dark = false;
            for g in &b.graphics {
                let hit = match &g.shape {
                    Shape::Polygon(p) => inside(&p.outline) && !p.holes.iter().any(inside),
                    Shape::Circle { center, radius } => center.distance(at) <= *radius as f64,
                    _ => false,
                };
                if hit {
                    dark = !g.clear;
                }
            }
            dark
        };
        assert!(state(Point::new(0, 8_890_000)));
        assert!(!state(Point::new(0, 6_000_000)));
        assert!(!state(Point::new(3_000_000, 8_890_000)));
        assert!(state(Point::new(13_000_000, 0)));
        // GB20: a rectangular hole of 0.25 x 0.15 in.
        let b = board("pads/circle-with-rect-hole.gbr");
        let Shape::Polygon(p) = &b.graphics[0].shape else {
            panic!()
        };
        let hole = p.holes[0].bbox();
        assert_eq!((hole.width(), hole.height()), (6_350_000, 3_810_000));
        // GB19: a zero-length draw with a rectangle leaves the rectangle.
        let b = board("strokes/rect-tool-zero-length.gbr");
        let bb = b.graphics[0].shape.bbox();
        assert_eq!((bb.width(), bb.height()), (12_700_000, 6_350_000));
    }

    #[test]
    fn fixture_models_are_unchanged() {
        let root = std::path::Path::new("tests/fixtures");
        let mut paths = Vec::new();
        files(root, &mut paths);
        paths.sort();
        let mut changed = Vec::new();
        for p in &paths {
            let parts: Vec<_> = p
                .strip_prefix(root)
                .unwrap()
                .iter()
                .map(|c| c.to_str().unwrap())
                .collect();
            let name = parts.join("/");
            let text = std::fs::read_to_string(p).unwrap();
            // The former probe-stack-hash comparison needs no separate Cargo project.
            let design = crate::read_file(parts[parts.len() - 1], &text);
            assert!(
                design.board.as_ref().unwrap().stack_regions.is_empty(),
                "unexpected stack regions in {name}"
            );
            let summary = crate::summary::design(&design);
            let hash = crate::summary::hash(&summary);
            // Keep diagnostics for mismatches only. Each complete plot and its
            // summary can be released before the next probe, even on failure.
            if !EXPECTED.contains(&(name.as_str(), hash)) {
                let head: String = summary.chars().take(600).collect();
                changed.push(format!("(\"{name}\", {hash:#018x}),\n{head}"));
            }
        }
        assert!(
            changed.is_empty(),
            "fixtures read differently:\n{}",
            changed.join("\n")
        );
        assert_eq!(paths.len(), EXPECTED.len(), "a fixture is missing");
    }

    /// The hash of each fixture's summary.
    const EXPECTED: &[(&str, u64)] = &[
        ("arc-strokes/full-circle.gbr", 0x0de7_1ab6_9147_989f),
        (
            "arc-strokes/multi-quadrant-I-to-II.gbr",
            0xe6c1_63a5_1a05_92e5,
        ),
        (
            "arc-strokes/multi-quadrant-I-to-III.gbr",
            0x53b6_68a5_4a53_8e89,
        ),
        (
            "arc-strokes/multi-quadrant-I-to-IV.gbr",
            0x5106_0a20_dceb_0071,
        ),
        (
            "arc-strokes/multi-quadrant-II-to-I.gbr",
            0x4dfb_5889_1344_0cef,
        ),
        (
            "arc-strokes/multi-quadrant-II-to-III.gbr",
            0x410b_87b5_9f67_2ea3,
        ),
        (
            "arc-strokes/multi-quadrant-II-to-IV.gbr",
            0x29e5_df10_d254_44ab,
        ),
        (
            "arc-strokes/multi-quadrant-III-to-I.gbr",
            0x18db_4a3e_8a99_ee51,
        ),
        (
            "arc-strokes/multi-quadrant-III-to-II.gbr",
            0xb1f9_f23c_e111_bd35,
        ),
        (
            "arc-strokes/multi-quadrant-III-to-IV.gbr",
            0x8250_b158_acb8_243b,
        ),
        (
            "arc-strokes/multi-quadrant-IV-to-I.gbr",
            0x1c8f_ab7d_be37_70ff,
        ),
        (
            "arc-strokes/multi-quadrant-IV-to-II.gbr",
            0xbb6a_5f65_35f3_3ffb,
        ),
        (
            "arc-strokes/multi-quadrant-IV-to-III.gbr",
            0x0059_c746_8f60_eb61,
        ),
        (
            "arc-strokes/single-quadrant-I-to-II.gbr",
            0x3bce_7b67_d37d_2d0e,
        ),
        (
            "arc-strokes/single-quadrant-II-to-III.gbr",
            0x6031_1450_db52_b790,
        ),
        (
            "arc-strokes/single-quadrant-III-to-IV.gbr",
            0x6ebf_3cde_fe0a_2e54,
        ),
        (
            "arc-strokes/single-quadrant-IV-to-I.gbr",
            0x63fe_517e_f26d_9a36,
        ),
        ("arc-strokes/zero-length.gbr", 0xb096_bb8a_3f13_f12a),
        ("drill/arc-route.drl", 0xa606_f6e5_1a6f_d723),
        ("drill/hit.drl", 0x33ff_214f_2130_ee6a),
        ("drill/linear-route.drl", 0x7a10_ad6d_df9c_577a),
        ("drill/slot.drl", 0xe9d2_b95a_1a3e_7ee1),
        (
            "macro-primitives/center-rect-primitive.gbr",
            0x4795_c3a0_aff9_e6a5,
        ),
        (
            "macro-primitives/circle-primitive.gbr",
            0xbd62_9445_e8d9_5ed6,
        ),
        (
            "macro-primitives/lower-left-rect-primitive.gbr",
            0x67ff_3cb0_8ee6_f2e1,
        ),
        (
            "macro-primitives/moire-primitive.gbr",
            0x701e_4b7e_be7f_0cdf,
        ),
        (
            "macro-primitives/outline-primitive.gbr",
            0x9021_a7c2_ede0_42ae,
        ),
        (
            "macro-primitives/polygon-primitive.gbr",
            0x777a_74dc_5365_6982,
        ),
        (
            "macro-primitives/rotated-center-rect-primitive.gbr",
            0x8f20_e0f2_fedd_ad1e,
        ),
        (
            "macro-primitives/rotated-lower-left-rect-primitive.gbr",
            0xa829_6724_974f_0f88,
        ),
        (
            "macro-primitives/rotated-moire-primitive.gbr",
            0xf5a9_2e4e_b50b_7433,
        ),
        (
            "macro-primitives/rotated-outline-primitive.gbr",
            0x5172_ede0_c1d8_dd5e,
        ),
        (
            "macro-primitives/rotated-polygon-primitive.gbr",
            0xaabe_d771_e99c_3026,
        ),
        (
            "macro-primitives/rotated-thermal-primitive.gbr",
            0xa67f_ad43_c678_d249,
        ),
        (
            "macro-primitives/rotated-vector-primitive.gbr",
            0x83aa_927c_c555_6ce0,
        ),
        (
            "macro-primitives/thermal-primitive.gbr",
            0xab19_3fb0_009c_f74b,
        ),
        (
            "macro-primitives/vector-primitive.gbr",
            0xdd1d_e8e7_3773_6205,
        ),
        ("macros/clear-with-moire.gbr", 0x0573_459c_92c0_0171),
        (
            "macros/clear-with-multiple-exposures.gbr",
            0x13b6_f1b1_9bd5_d1e2,
        ),
        ("macros/clear-with-thermal.gbr", 0x3853_aae4_47d0_b69e),
        ("macros/multiple-exposures.gbr", 0xfd71_bf01_1811_f3b4),
        ("pads/circle-with-hole.gbr", 0x479e_1f63_7024_837f),
        ("pads/circle-with-rect-hole.gbr", 0x1093_a878_bfbc_a2d9),
        ("pads/circle.gbr", 0x509d_9fbe_f310_e55e),
        ("pads/obround-with-hole.gbr", 0x59ac_50a0_badd_4ecc),
        ("pads/obround-with-rect-hole.gbr", 0x66f3_3664_727f_a0c2),
        ("pads/obround.gbr", 0xd954_a585_76be_fded),
        ("pads/polygon-rotated.gbr", 0xa725_b6b1_171d_95fb),
        ("pads/polygon-with-hole.gbr", 0xd0bb_3426_0106_01fe),
        ("pads/polygon-with-rect-hole.gbr", 0x8a6c_e07d_71c0_a78c),
        ("pads/polygon.gbr", 0xf80c_fdaa_a2cf_e8f2),
        ("pads/rectangle-with-hole.gbr", 0xd897_a250_d8e6_2743),
        ("pads/rectangle-with-rect-hole.gbr", 0x3668_3fc0_e999_1591),
        ("pads/rectangle.gbr", 0xcade_edeb_9c29_7fd0),
        ("regions/region-with-arc-cut-in.gbr", 0xa5b0_80b7_c914_da29),
        ("regions/region-with-arcs.gbr", 0x2611_5ae6_7acb_1fa3),
        ("regions/region-with-cut-in-line.gbr", 0xdcce_219e_c7b9_824f),
        ("regions/region-with-lines.gbr", 0xd087_788f_42ce_4584),
        (
            "step-repeats/multi-polarity-over-existing.gbr",
            0x5cc6_e83f_a57d_3a2c,
        ),
        (
            "step-repeats/multi-polarity-over-self.gbr",
            0xe6e2_193e_5015_6b95,
        ),
        ("step-repeats/multi-polarity.gbr", 0x4d1e_c843_4e4d_41db),
        ("step-repeats/one-polarity.gbr", 0x47d9_5e23_b148_4243),
        (
            "strokes/circle-tool-multi-segment.gbr",
            0xb607_a82b_c1a9_1e05,
        ),
        (
            "strokes/circle-tool-single-segment.gbr",
            0xd8d6_c7fe_fcce_73a9,
        ),
        ("strokes/circle-tool-zero-length.gbr", 0xf048_b97c_84b2_3e34),
        ("strokes/rect-tool-multi-segment.gbr", 0x6aa6_24d9_09bb_c1ee),
        (
            "strokes/rect-tool-single-segment.gbr",
            0x1c04_8506_8910_4726,
        ),
        ("strokes/rect-tool-zero-length.gbr", 0xcefa_eac2_2ca1_277d),
    ];
}
