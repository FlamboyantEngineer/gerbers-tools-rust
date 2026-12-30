//! ODB++ jobs (the Siemens/Valor product model) read into the same [`ecad_model`] board as a
//! Gerber set, a KiCad or an Altium board.
//!
//! A job is a directory tree (`matrix/matrix`, `misc/info`, `steps/<step>/...`,
//! `symbols/<name>/features`, `fonts/standard`), usually shipped as a `.tgz` or `.zip`. Give
//! [`read_archive`] the archive bytes, or [`read_files`] the files of an unpacked tree; both
//! work on memory only, so they run in a browser too. [`open_job`] and [`open_archive`] take the
//! files from a source instead.
//!
//! What the board gets:
//!
//! - layers from the matrix in row order: copper (`SIGNAL`, `POWER_GROUND`, `MIXED`), solder
//!   mask, paste and silkscreen on the side they lie on, rout layers and documents as user
//!   layers. Negative copper layers are listed in `Board::negative_planes`;
//! - every feature (lines, arcs, pads, surfaces, text) with standard and user-defined symbols;
//!   negative features are clear graphics;
//! - from `eda/data`: nets, and which copper features are component pins, vias, traces and
//!   planes. Pins become pads of their component (with the drill from the drill layer), vias
//!   become vias spanning their drill layer, traces become tracks and planes become zones;
//! - components from `comp_+_top` / `comp_+_bot` with their properties and package outlines;
//! - the board outline from the step profile, holes from drill layers (span from the matrix,
//!   plating from the tool table), a stack-up from the layer attributes.
//!
//! Diagnostics use `odb.<area>.<name>` codes, one per kind with a count.
//!
//! Panels are not expanded: [`Options::step`] picks the step to read. [`steps`], [`job_steps`] and
//! [`archive_steps`] list them.
//!
//! ```
//! use gerber_tools::odb::{self, OdbFile, Options};
//!
//! let matrix = b"STEP {\n COL=1\n NAME=pcb\n}\nLAYER {\n ROW=1\n CONTEXT=BOARD\n \
//!     TYPE=SIGNAL\n NAME=top\n POLARITY=POSITIVE\n}\n";
//! let features = b"UNITS=MM\n$0 r250\nL 0 0 10 0 0 P 0\n";
//! let files = [
//!     OdbFile { path: "job/matrix/matrix", data: matrix },
//!     OdbFile { path: "job/steps/pcb/layers/top/features", data: features },
//! ];
//! let options = Options::default();
//! assert_eq!(odb::steps(&files, &options)?[0].name, "pcb");
//! let design = odb::read_files("job", &files, &options)?;
//! assert_eq!(design.board.unwrap().tracks[0].width, 250_000);
//! # Ok::<(), gerber_tools::Error>(())
//! ```

pub mod archive;
mod build;
mod entries;
mod facts;
mod netlist;
pub(crate) mod parse;
pub(crate) mod symbols;

use std::borrow::Cow;
use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::io::{Read, Seek};
use std::rc::Rc;

use ecad_model::files::{Loaded, SourceFiles, Tracked};
use ecad_model::geometry::Coord;
use ecad_model::layer::Layer;
use ecad_model::{Design, SourceFormat};

pub(crate) use build::{is_flat, is_open};

use crate::aperture::Budget;
use crate::source::with_file;
use crate::warning::Warnings;
use crate::{Error, NetlistReport, ProfileReport};
#[cfg(feature = "serde")]
use serde::{Deserialize, Serialize};

/// One file of an unpacked ODB++ tree.
#[derive(Debug, Clone, Copy)]
pub struct OdbFile<'a> {
    /// Path, with `/` or `\` separators, anywhere under the job (a leading folder such as the
    /// job name is fine).
    pub path: &'a str,
    /// File contents (compressed `.z`/`.gz` files are unpacked when read).
    pub data: &'a [u8],
}

/// Reading options.
///
/// ```
/// let mut options = gerber_tools::odb::Options::default();
/// options.step = Some("panel".to_owned());
/// options.limits.unpacked = 100 << 20;
/// ```
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
#[cfg_attr(feature = "serde", serde(default))]
#[non_exhaustive]
pub struct Options {
    /// The step to read (case-insensitive), a [`Step::name`]. `None` picks the
    /// [preferred](Step::preferred) one.
    pub step: Option<String>,
    /// The folder of the job to read (case-insensitive), a [`JobFiles::root`], for files with more
    /// than one job. `None` picks the one with the shortest path, the first of several, with a
    /// diagnostic that names the others.
    pub root: Option<String>,
    /// What reading may cost.
    pub limits: Limits,
}

/// What reading one job may cost. A program that takes files from others can lower the values to
/// what its memory allows, and one with large jobs can raise them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
#[cfg_attr(feature = "serde", serde(default))]
#[non_exhaustive]
pub struct Limits {
    /// Bytes that the archive may unpack to, and as much again for the compressed files inside
    /// the job. An archive past it is refused; the compressed files past it read as missing.
    pub unpacked: usize,
    /// Files of the archive. One with more is refused.
    pub entries: usize,
    /// Records of the text files, together: lines, attributes of features and layer names of
    /// `eda/data`; what takes more memory counts more. The rest is not read, with a diagnostic.
    /// A record takes up to some 400 bytes.
    pub records: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            unpacked: archive::MAX_UNPACKED,
            entries: archive::MAX_ENTRIES,
            records: MAX_RECORDS,
        }
    }
}

/// A step of a job: a board, or a panel of others.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
#[non_exhaustive]
pub struct Step {
    /// Its name, for [`Options::step`].
    pub name: String,
    /// It repeats other steps.
    pub panel: bool,
    /// It has EDA data or components.
    pub parts: bool,
    /// It is the one read without [`Options::step`]: the first with parts that is no panel, else
    /// the first with parts, else the first that is no panel, else the first.
    pub preferred: bool,
}

/// A job as it was read. The functions whose names end in `_with` give it, the others only its design.
#[derive(Debug, Clone, Default, PartialEq)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
#[cfg_attr(feature = "serde", serde(default))]
#[non_exhaustive]
pub struct JobRead {
    /// The board, and the problems.
    pub design: Design,
    /// The name of the step that was read.
    pub step: String,
    /// The layers of the matrix, in the order of its rows.
    pub layers: Vec<MatrixLayer>,
    /// What of the profile of the step does not close.
    pub profile: ProfileReport,
    /// The netlist of the step, and how its points lie on the lands of the board; `None` without one. Shorts and open nets
    /// are not looked for.
    pub netlist: Option<NetlistReport>,
    /// The thickness that the job states (GT-ODB-10.4). That of the board may be the sum of its stack-up
    /// or the usual 1.6 mm instead.
    pub thickness: Option<Coord>,
    /// The files that were read from the source, in alphabetical order. Empty for a job from memory.
    pub read: Vec<String>,
    /// The files that are missing or cannot be read, in alphabetical order.
    pub missing: Vec<String>,
}

impl JobRead {
    fn loaded(self, source: Tracked<&mut dyn SourceFiles>) -> Self {
        let loaded = source.loaded(self.design);
        Self {
            design: loaded.design,
            read: loaded.read,
            missing: loaded.missing,
            ..self
        }
    }
}

impl From<JobRead> for Loaded {
    fn from(job: JobRead) -> Self {
        let mut loaded = Self::default();
        loaded.design = job.design;
        loaded.read = job.read;
        loaded.missing = job.missing;
        loaded
    }
}

/// A row of the matrix of a job, and what the step has for it.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
#[non_exhaustive]
pub struct MatrixLayer {
    /// Its name.
    pub name: String,
    /// Its `TYPE`, with `ADD_TYPE` behind a comma.
    pub function: String,
    /// Whether it is a layer of the board. The others are documents and are not read.
    pub board: bool,
    /// The layer of the board that it draws on, when it draws.
    pub layer: Option<Layer>,
    /// The place of a copper layer from the top, counted from 1.
    pub position: Option<usize>,
    /// Whether it is a negative image.
    pub negative: bool,
    /// Whether the step has a file of features or components for it.
    pub supplied: bool,
    /// How many features it draws. Negative ones, those without an area and those of a drill or component layer do not
    /// count.
    pub objects: usize,
}

const MATRIX: &str = "matrix/matrix";

fn packed_stem(path: &str) -> Option<&str> {
    let (stem, ext) = path.rsplit_once('.')?;
    (ext.eq_ignore_ascii_case("z") || ext.eq_ignore_ascii_case("gz")).then_some(stem)
}

/// Avoid a copy for the usual archive and source paths.
fn slashes(path: &str) -> Cow<'_, str> {
    if path.contains('\\') {
        Cow::Owned(path.replace('\\', "/"))
    } else {
        Cow::Borrowed(path)
    }
}

/// Whether a list of paths holds an ODB++ job (a `matrix/matrix` file).
pub fn is_odb_tree<'a>(paths: impl IntoIterator<Item = &'a str>) -> bool {
    paths.into_iter().any(is_matrix)
}

fn is_matrix(path: &str) -> bool {
    matrix_root(path).is_some()
}

/// Only the last two names matter. Avoid normalizing every file in an archive.
fn matrix_root(path: &str) -> Option<&str> {
    let (dir, file) = path.rsplit_once(['/', '\\'])?;
    if !packed_stem(file)
        .unwrap_or(file)
        .eq_ignore_ascii_case("matrix")
    {
        return None;
    }
    let start = dir.rfind(['/', '\\']).map_or(0, |i| i + 1);
    dir[start..]
        .eq_ignore_ascii_case("matrix")
        .then_some(&dir[..start])
}

/// The folders of a job. Others, such as `user` and `input`, say nothing about the board.
const JOB_FOLDERS: [&str; 5] = ["matrix", "misc", "steps", "symbols", "fonts"];

/// The files of one unpacked ODB++ job. [`find_jobs`] makes them; give one to
/// [`open_job`], or load [`JobFiles::files`] and give them to [`read_files`].
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
pub struct JobFiles {
    /// The folder of the job, empty when the paths start in it.
    pub root: String,
    /// The matrix, which identifies the job. The plain one, if there is a packed one too.
    pub matrix: String,
    /// Every file of the job, the matrix included, in the order given.
    pub files: Vec<String>,
}

/// The unpacked ODB++ jobs among slash-separated paths, in the order of their folders. Each
/// folder with a `matrix/matrix` is one; what lies beside its folders is not part of it.
///
/// ```
/// use gerber_tools::odb::find_jobs;
///
/// let paths = ["fab/amp/matrix/matrix", "fab/amp/steps/pcb/profile", "fab/amp/readme.txt"];
/// let jobs = find_jobs(&paths);
/// assert_eq!(jobs[0].root, "fab/amp");
/// assert_eq!(jobs[0].files, paths[..2]);
/// ```
pub fn find_jobs(paths: &[impl AsRef<str>]) -> Vec<JobFiles> {
    let paths = || paths.iter().map(AsRef::as_ref);
    let mut jobs = HashMap::new();
    for matrix in paths() {
        let Some(prefix) = matrix_root(matrix) else {
            continue;
        };
        // Keep the root of an absolute path separate from the current folder.
        let root = prefix
            .strip_suffix('/')
            .filter(|r| !r.is_empty())
            .unwrap_or(prefix);
        // One written with `\` has no folders here.
        if !is_job_file(root, matrix) {
            continue;
        }
        let key = root_key(root).to_ascii_lowercase();
        let job = jobs.entry(key).or_insert_with(|| JobFiles {
            root: root.to_owned(),
            matrix: matrix.to_owned(),
            files: Vec::new(),
        });
        if packed_stem(&job.matrix).is_some() && packed_stem(matrix).is_none() {
            root.clone_into(&mut job.root);
            matrix.clone_into(&mut job.matrix);
        }
    }
    let Some(longest) = jobs.keys().map(String::len).max() else {
        return Vec::new();
    };
    let mut prefix = String::new();
    for path in paths() {
        // Only look up the prefix when a job folder follows it.
        let name = undotted(path);
        let mut start = 0;
        for (end, _) in name.match_indices('/') {
            if job_folder(&name[start..end]) {
                root_key(&name[..start]).clone_into(&mut prefix);
                prefix.make_ascii_lowercase();
                if let Some(job) = jobs.get_mut(&prefix) {
                    job.files.push(path.to_owned());
                }
            }
            // Empty segments can still belong to the separator after the longest root.
            if end > longest && end != start {
                break;
            }
            start = end + 1;
        }
    }
    let mut jobs: Vec<_> = jobs.into_values().collect();
    jobs.sort_unstable_by(|a, b| a.root.cmp(&b.root));
    jobs
}

/// Whether a file belongs to the job in the folder `root` ([`JobFiles::root`]), by its path: it
/// lies in `matrix`, `misc`, `steps`, `symbols` or `fonts`, in any case of letters. True also for a file that a job does
/// not have yet, so a program can tell which new files change it.
pub fn is_job_file(root: &str, path: &str) -> bool {
    job_path(root, path).is_some()
}

fn job_folder(name: &str) -> bool {
    JOB_FOLDERS.iter().any(|dir| name.eq_ignore_ascii_case(dir))
}

/// A repeated separator after a leading dot still names a relative path.
fn undotted(mut path: &str) -> &str {
    while let Some(rest) = path.strip_prefix("./") {
        path = rest.trim_start_matches('/');
    }
    path
}

/// Keep the filesystem root distinct from the current folder, even with extra slashes.
fn root_key(path: &str) -> &str {
    let root = undotted(path);
    match root.trim_end_matches('/') {
        "" if root.starts_with('/') => "/",
        "." => "",
        name => name,
    }
}

/// Accept extra separators only at the job boundary. Names inside the job
/// still have to match the layout of the format.
fn inside_root<'a>(root: &str, path: &'a str) -> Option<&'a str> {
    let root = root_key(root);
    let path = undotted(path);
    let (prefix, rest) = path.split_at_checked(root.len())?;
    if !prefix.eq_ignore_ascii_case(root) {
        return None;
    }
    Some(match root {
        "" => rest,
        "/" => rest.trim_start_matches('/'),
        _ => rest.strip_prefix('/')?.trim_start_matches('/'),
    })
}

fn job_path<'a>(root: &str, path: &'a str) -> Option<&'a str> {
    let relative = inside_root(root, path)?;
    let (dir, _) = relative.split_once('/')?;
    job_folder(dir).then_some(relative)
}

/// Whether a file name looks like an ODB++ archive by its extension: `.tgz`, `.tar.gz`,
/// `.tar`, `.tar.z`, `.zip`, or `.odb`, `.odb++` and `.odbpp`, which say nothing of the packing.
/// Ask [`is_job_archive`] or [`is_job_archive_in`] to be sure; a Gerber set can be zipped too.
pub fn is_archive_name(name: &str) -> bool {
    [
        ".tgz", ".tar.gz", ".tar", ".zip", ".tar.z", ".odb", ".odb++", ".odbpp",
    ]
    .iter()
    .any(|s| {
        name.get(name.len().saturating_sub(s.len())..)
            .is_some_and(|end| end.eq_ignore_ascii_case(s))
    })
}

/// Whether an archive holds an ODB++ job, from the names of its files
/// ([`archive::entry_names`]). False for a damaged archive and for what is no archive.
pub fn is_job_archive(name: &str, bytes: &[u8]) -> bool {
    archive::entry_names(name, bytes, &Limits::default())
        .is_ok_and(|names| is_odb_tree(names.iter().map(String::as_str)))
}

/// [`is_job_archive`] for an archive that is not in memory, such as a file. A zip is answered
/// from its directory and a tar from its headers. A gzip stream has no directory: it is inflated
/// in a small window until the job shows, and up to [`archive::MAX_UNPACKED`] bytes when it
/// holds none. Damage after that point, or inside a file, is not noticed.
///
/// ```no_run
/// use gerber_tools::odb;
///
/// if odb::is_job_archive_in(std::fs::File::open("board.tgz")?)? {
///     println!("an ODB++ job");
/// }
/// # Ok::<(), std::io::Error>(())
/// ```
///
/// # Errors
///
/// Those of the reader only.
pub fn is_job_archive_in(reader: impl Read + Seek) -> std::io::Result<bool> {
    entries::holds(reader, is_matrix)
}

/// What reading one job may cost, with the budgets that no caller sets.
#[derive(Debug, Clone, Copy)]
struct Costs {
    limits: Limits,
    /// Work of combining the positive and negative features of user symbols, and as much
    /// again for cutting pads.
    exposure_vertices: usize,
    /// See [`MAX_WORK`].
    work: usize,
}

/// Most records read from the text files of one job, together: lines, attributes of features
/// and layer names of `eda/data`. A record can be two bytes of text that compress to nothing,
/// so the byte limit alone does not bound the memory: measured with files of one kind of record
/// at this limit, a job takes up to 4 GB. Real boards have well below a million.
const MAX_RECORDS: usize = 10_000_000;
/// What a feature (but a surface, which has more lines) counts for [`MAX_RECORDS`]: with what
/// it adds to the board it takes up to 700 bytes, a line of a contour below 200.
pub(crate) const FEATURE_RECORDS: usize = 2;
/// What a component counts: it takes some 900 bytes.
pub(crate) const COMPONENT_RECORDS: usize = 3;
/// Bytes of a name or text that count as one more record each time it is copied. Real names
/// are shorter and count nothing.
const TEXT_PER_RECORD: usize = 200;
/// Most comparisons, together, that find the island of a hole, the lands and holes of a pin or
/// via and the negative features over a land. They search by place, so only odd files that
/// put everything in one place come near this.
const MAX_WORK: usize = 500_000_000;

impl From<Limits> for Costs {
    fn from(limits: Limits) -> Self {
        Self {
            limits,
            exposure_vertices: Budget::MAX_VERTICES,
            work: MAX_WORK,
        }
    }
}

/// What one job may still cost. Once a part is spent, it stays spent.
#[derive(Debug)]
pub(crate) struct Quota {
    records: Cell<usize>,
    work: Cell<usize>,
    /// Whether more records, or more work, were asked for than there were.
    over: Cell<(bool, bool)>,
}

impl Quota {
    fn new(records: usize, work: usize) -> Self {
        Self {
            records: Cell::new(records),
            work: Cell::new(work),
            over: Cell::default(),
        }
    }

    /// Takes `n` records; false when they are not left.
    pub(crate) fn records(&self, n: usize) -> bool {
        let left = self.records.get().checked_sub(n);
        self.records.set(left.unwrap_or(0));
        if left.is_none() {
            self.over.set((true, self.over.get().1));
        }
        left.is_some()
    }

    /// A copy of a text that many records can name, counted as a record for each
    /// [`TEXT_PER_RECORD`] bytes; `None` when they are not left.
    pub(crate) fn copy(&self, text: &str) -> Option<String> {
        self.records(text.len() / TEXT_PER_RECORD)
            .then(|| text.to_owned())
    }

    /// Takes `n` units of work; false when they are not left.
    pub(crate) fn work(&self, n: usize) -> bool {
        let left = self.work.get().checked_sub(n);
        self.work.set(left.unwrap_or(0));
        if left.is_none() {
            self.over.set((self.over.get().0, true));
        }
        left.is_some()
    }

    /// Whether the work is spent.
    pub(crate) fn tired(&self) -> bool {
        self.over.get().1
    }

    /// Reports what ran out.
    fn report(&self, limits: &Limits, warnings: &mut Warnings) {
        let (records, work) = self.over.get();
        if records {
            warnings.error(
                "odb.job.too-large",
                format!(
                    "the files of the job hold more than {} records; the rest is not read",
                    limits.records
                ),
            );
        }
        if work {
            warnings.warn(
                "odb.job.too-much-work",
                "matching holes, lands and clearances by place takes too much work; the rest \
                 stay unmatched",
            );
        }
    }
}

#[cfg(test)]
impl Default for Quota {
    fn default() -> Self {
        Self::new(MAX_RECORDS, MAX_WORK)
    }
}

/// Where the contents of a file are.
#[derive(Clone, Copy)]
enum Contents<'a> {
    /// In memory.
    Held(&'a [u8]),
    /// In a zip in memory. It is inflated when it is needed.
    Zipped(archive::Zipped<'a>),
    /// In the source of the job, at this path.
    At(&'a str),
}

impl Contents<'_> {
    /// Bytes of an archive that the file takes once unpacked.
    fn size(&self) -> usize {
        match self {
            Self::Held(data) => data.len(),
            Self::Zipped(file) => file.size,
            Self::At(_) => 0,
        }
    }
}

/// The files of one job, keyed by their path under the job root.
pub(crate) struct Job<'a> {
    costs: Costs,
    /// Sorted, so that the files of a folder are found without a search. The flag tells one
    /// named as compressed.
    files: BTreeMap<String, (Contents<'a>, bool)>,
    /// What gives the files that are not in memory. Each is read when it is needed.
    source: Option<RefCell<&'a mut dyn SourceFiles>>,
    /// What reading may still cost.
    pub(crate) quota: Quota,
    /// Bytes the compressed files may still unpack to.
    unpack_left: Cell<usize>,
    /// The texts of [`Job::shared_text`].
    shared: RefCell<HashMap<String, Option<Rc<str>>>>,
    /// Files that could not be read or unpacked.
    warnings: RefCell<Warnings>,
    /// Why the source could not give the matrix or the archive could not give a required file.
    damage: RefCell<Option<Error>>,
}

/// The normalized prefix ends with a single slash for nonempty roots so that
/// `keeps` compares whole folders. Retain the original case for diagnostics.
fn root_of(path: &str) -> Option<(String, String)> {
    let written = slashes(matrix_root(path)?);
    let name = root_key(&written);
    let mut prefix = name.to_ascii_lowercase();
    if !matches!(name, "" | "/") {
        prefix.push('/');
    }
    Some((prefix, name.to_owned()))
}

/// A folder as [`root_of`] gives it, for a message.
fn folder(root: &str) -> &str {
    match root_key(root) {
        "" => "the top folder",
        name => name,
    }
}

/// Whether the job in the folder `root` keeps the folder `other` in one of its own, such as an
/// older job in `user`.
fn keeps(root: &str, other: &str) -> bool {
    let folder = inside_root(root, other).and_then(|p| p.split_once('/'));
    folder.is_some_and(|(dir, _)| JOB_FOLDERS.contains(&dir) || matches!(dir, "user" | "input"))
}

impl<'a> Job<'a> {
    /// The job in the folder `root`, or else the one that [`Options::root`] says.
    fn new(files: &[OdbFile<'a>], root: Option<&str>, costs: Costs) -> Result<Self, Error> {
        let files = files.iter().map(|f| (f.path, Contents::Held(f.data)));
        Self::of(files, None, root, costs)
    }

    fn of(
        files: impl Iterator<Item = (&'a str, Contents<'a>)> + Clone,
        source: Option<&'a mut dyn SourceFiles>,
        root: Option<&str>,
        costs: Costs,
    ) -> Result<Self, Error> {
        let roots = files.clone().filter_map(|(path, _)| root_of(path));
        let mut warnings = Warnings::default();
        let root = if let Some(wanted) = root {
            let wanted = slashes(wanted);
            let wanted = root_key(&wanted);
            roots
                .map(|(root, _)| root)
                .find(|root| root_key(root).eq_ignore_ascii_case(wanted))
        } else {
            let mut seen = HashSet::new();
            let roots: Vec<_> = roots
                .filter(|(root, _)| seen.insert(root.clone()))
                .collect();
            let first = roots.iter().min_by_key(|(root, _)| root.len()).cloned();
            first.map(|(root, written)| {
                let others: Vec<&str> = roots
                    .iter()
                    .filter(|(other, _)| *other != root && !keeps(&root, other))
                    .map(|(_, written)| folder(written))
                    .collect();
                if !others.is_empty() {
                    let note = warnings.warning(
                        "odb.job.several",
                        format!(
                            "there is more than one job; read the one in {}, not {}",
                            folder(&written),
                            build::name_list(&others)
                        ),
                    );
                    for other in others {
                        note.about(other);
                    }
                }
                root
            })
        }
        .ok_or(Error::NotAJob)?;
        let mut map: BTreeMap<String, (Contents<'a>, bool)> = BTreeMap::new();
        for (path, contents) in files {
            let path = slashes(path);
            let Some(rel) = job_path(&root, &path) else {
                continue;
            };
            let stem = packed_stem(rel);
            let key = stem.unwrap_or(rel).to_ascii_lowercase();
            // Resolve aliases like the matrix in find_jobs, so a later layer
            // cannot replace the one that accompanied the selected matrix.
            map.entry(key)
                .and_modify(|entry| {
                    if entry.1 && stem.is_none() {
                        *entry = (contents, false);
                    }
                })
                .or_insert((contents, stem.is_some()));
        }
        let sizes = map.values().map(|(contents, _)| match contents {
            Contents::Zipped(file) => file.size,
            Contents::Held(_) | Contents::At(_) => 0,
        });
        if sizes.fold(0, usize::saturating_add) > costs.limits.unpacked {
            return Err(entries::too_many_bytes(&costs.limits));
        }
        Ok(Self {
            costs,
            files: map,
            source: source.map(RefCell::new),
            quota: Quota::new(costs.limits.records, costs.work),
            unpack_left: Cell::new(costs.limits.unpacked),
            shared: RefCell::default(),
            warnings: RefCell::new(warnings),
            damage: RefCell::default(),
        })
    }

    /// `result`, or the first required file that could not be read.
    fn intact<T>(&self, result: Result<T, Error>) -> Result<T, Error> {
        self.damage.take().map_or(result, Err)
    }

    /// The bytes of a file whose contents are `data`, unpacked when compressed. One that cannot
    /// be unpacked, or that goes past what the job may unpack to, reads as missing, with a
    /// diagnostic.
    fn unpacked<'d>(&self, rel: &str, data: &'d [u8]) -> Option<Cow<'d, [u8]>> {
        if !matches!(
            archive::sniff(data),
            archive::Container::Gzip | archive::Container::Compress
        ) {
            return Some(Cow::Borrowed(data));
        }
        let left = self.unpack_left.get();
        match archive::expand(data, left) {
            Ok(bytes) => {
                self.unpack_left.set(left - bytes.len());
                Some(Cow::Owned(bytes))
            }
            Err(archive::Fault::TooLarge) => {
                // Later files are not tried with what is left: each try would cost as much.
                self.unpack_left.set(0);
                self.warnings.borrow_mut().error(
                    "odb.job.too-large",
                    format!(
                        "the compressed files of the job unpack to more than {} bytes; the rest \
                         read as missing",
                        self.costs.limits.unpacked
                    ),
                );
                None
            }
            Err(archive::Fault::Damaged(why)) => {
                self.warnings
                    .borrow_mut()
                    .warning(
                        "odb.job.damaged-file",
                        format!("{rel} cannot be unpacked and reads as missing ({why})"),
                    )
                    .about(rel);
                None
            }
        }
    }

    /// The text of a small file that is read more than once, kept after the first time.
    pub(crate) fn shared_text(&self, rel: &str) -> Option<Rc<str>> {
        if let Some(text) = self.shared.borrow().get(rel) {
            return text.clone();
        }
        let text: Option<Rc<str>> = self.text(rel).map(Rc::from);
        self.shared
            .borrow_mut()
            .insert(rel.to_owned(), text.clone());
        text
    }

    /// The text of a file: UTF-8, or Latin-1 when it is not valid UTF-8. A file that cannot be
    /// read or unpacked reads as missing, with a diagnostic.
    pub(crate) fn text(&self, rel: &str) -> Option<String> {
        self.read_text(rel, |error| {
            self.damage.borrow_mut().get_or_insert(error);
        })
    }

    /// Like [`Self::text`] for a file that the board does not need: where the archive is damaged there, it only reads as
    /// missing.
    pub(crate) fn optional_text(&self, rel: &str) -> Option<String> {
        self.read_text(rel, |error| {
            self.warnings
                .borrow_mut()
                .warning(
                    "odb.job.damaged-file",
                    format!("{rel} cannot be unpacked and reads as missing ({error})"),
                )
                .about(rel);
        })
    }

    fn read_text(&self, rel: &str, damaged: impl FnOnce(Error)) -> Option<String> {
        let decoded = |data: &[u8]| {
            self.unpacked(rel, data)
                .map(|bytes| crate::warning::decode(&bytes).into_owned())
        };
        match (self.files.get(rel)?.0, &self.source) {
            (Contents::Held(data), _) => decoded(data),
            (Contents::Zipped(file), _) => match file.inflated(rel) {
                Ok(data) => decoded(&data),
                Err(error) => {
                    damaged(error);
                    None
                }
            },
            (Contents::At(path), Some(source)) => {
                with_file(&mut **source.borrow_mut(), path, decoded).unwrap_or_else(|why| {
                    if rel == MATRIX {
                        damaged(why.into());
                    } else {
                        self.warnings
                            .borrow_mut()
                            .error("odb.job.unreadable-file", why.to_string());
                    }
                    None
                })
            }
            (Contents::At(_), None) => None,
        }
    }

    /// Whether a file or folder exists.
    pub(crate) fn has(&self, rel: &str) -> bool {
        self.files.contains_key(rel)
    }

    /// Whether any file lies under folder `rel`.
    pub(crate) fn has_dir(&self, rel: &str) -> bool {
        let prefix = format!("{}/", rel.trim_end_matches('/'));
        self.files
            .range(prefix.clone()..)
            .next()
            .is_some_and(|(k, _)| k.starts_with(&prefix))
    }
}

/// The steps of a job, in matrix order. [`Options::step`] is not used.
///
/// # Errors
///
/// When the files hold no ODB++ job, or its matrix cannot be read.
pub fn steps(files: &[OdbFile<'_>], options: &Options) -> Result<Vec<Step>, Error> {
    build::steps(&Job::new(
        files,
        options.root.as_deref(),
        options.limits.into(),
    )?)
}

/// [`steps`] of an unpacked job in a source of files. Only the matrix and the headers of the steps
/// are read.
///
/// # Errors
///
/// As [`steps`], and when the matrix is missing.
pub fn job_steps(
    job: &JobFiles,
    source: &mut dyn SourceFiles,
    options: &Options,
) -> Result<Vec<Step>, Error> {
    in_source(job, source, options, build::steps)
}

/// [`steps`] of an archive in memory. `name` is that of the archive.
///
/// # Errors
///
/// As [`steps`], and for an archive that is damaged or too large.
pub fn archive_steps(name: &str, bytes: &[u8], options: &Options) -> Result<Vec<Step>, Error> {
    in_archive(name, bytes, options, build::steps)
}

/// Reads an unpacked ODB++ tree. `name` is the name the design gets.
///
/// # Errors
///
/// When the files hold no ODB++ job (no `matrix/matrix`), or the job or step asked for is missing.
pub fn read_files(name: &str, files: &[OdbFile<'_>], options: &Options) -> Result<Design, Error> {
    Ok(read_files_with(name, files, options)?.design)
}

/// [`read_files`] that also tells what the step has for each layer of the matrix, and what the files state.
///
/// # Errors
///
/// As [`read_files`].
pub fn read_files_with(
    name: &str,
    files: &[OdbFile<'_>],
    options: &Options,
) -> Result<JobRead, Error> {
    read_within(name, files, options, options.limits.into())
}

fn read_within(
    name: &str,
    files: &[OdbFile<'_>],
    options: &Options,
    costs: Costs,
) -> Result<JobRead, Error> {
    let job = Job::new(files, options.root.as_deref(), costs)?;
    read_job(name, &job, options)
}

fn read_job(name: &str, job: &Job<'_>, options: &Options) -> Result<JobRead, Error> {
    let mut design = Design::new(SourceFormat::OdbPlusPlus, name);
    let facts = job.intact(build::read(job, options, &mut design))?;
    let mut warnings = job.warnings.take();
    job.quota.report(&job.costs.limits, &mut warnings);
    crate::report(&mut design, "job", &warnings.into_vec());
    Ok(JobRead {
        design,
        step: facts.step,
        layers: facts.layers,
        profile: facts.profile,
        netlist: facts.netlist,
        thickness: facts.thickness,
        read: Vec::new(),
        missing: Vec::new(),
    })
}

/// Reads an ODB++ archive (`.tgz`, `.tar.gz`, `.tar`, `.zip`, also with nested
/// compression) from memory. `name` is the name the design gets; the format is told from the
/// bytes.
///
/// ```no_run
/// use gerber_tools::odb;
///
/// let bytes = std::fs::read("board.tgz")?;
/// let design = odb::read_archive("board.tgz", &bytes, &odb::Options::default())?;
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
///
/// # Errors
///
/// A damaged archive, one past [`Options::limits`], one that holds no ODB++ job, or a missing step.
/// Damage inside a file of a zip counts when the board needs the file.
pub fn read_archive(name: &str, bytes: &[u8], options: &Options) -> Result<Design, Error> {
    Ok(read_archive_with(name, bytes, options)?.design)
}

/// [`read_archive`] that also tells what [`read_files_with`] does.
///
/// # Errors
///
/// As [`read_archive`].
pub fn read_archive_with(name: &str, bytes: &[u8], options: &Options) -> Result<JobRead, Error> {
    in_archive(name, bytes, options, |job| read_job(name, job, options))
}

/// Gives `take` the job of an archive, whose files are not copied.
fn in_archive<T>(
    name: &str,
    bytes: &[u8],
    options: &Options,
    take: impl FnOnce(&Job<'_>) -> Result<T, Error>,
) -> Result<T, Error> {
    let (name, archive) = archive::opened(name, bytes, &options.limits)?;
    let files = archive::files(name, &archive, &options.limits)?;
    let files = files
        .iter()
        .map(|(path, contents)| (path.as_str(), *contents));
    let root = options.root.as_deref();
    take(&Job::of(files, None, root, options.limits.into())?)
}

/// Gives `take` a job whose files are read from `source` when it needs them.
fn in_source<T>(
    job: &JobFiles,
    source: &mut dyn SourceFiles,
    options: &Options,
    take: impl FnOnce(&Job<'_>) -> Result<T, Error>,
) -> Result<T, Error> {
    // Read the matrix only when parsing it. A source may provide each file just once.
    let files = job.files.iter().map(|p| (p.as_str(), Contents::At(p)));
    let root = Some(job.root.as_str());
    take(&Job::of(files, Some(source), root, options.limits.into())?)
}

/// Reads an unpacked job, found with [`find_jobs`], from a source of files. `name` is the name
/// the design gets. Only the files that the board needs are read, one after another, and none
/// is kept.
///
/// A file that is missing or cannot be read is left out with an error diagnostic.
/// [`Options::root`] is not used: `job` says which one.
///
/// ```
/// use std::collections::BTreeMap;
/// use gerber_tools::odb::{Options, find_jobs, open_job};
///
/// let matrix = b"STEP {\n COL=1\n NAME=pcb\n}\n".to_vec();
/// let mut files = BTreeMap::from([
///     ("fab/amp/matrix/matrix".to_owned(), matrix),
///     ("fab/amp/steps/pcb/notes".to_owned(), Vec::new()),
/// ]);
/// let paths: Vec<String> = files.keys().cloned().collect();
/// let opened = open_job("amp", &find_jobs(&paths)[0], &mut files, &Options::default())?;
/// assert_eq!(opened.read, paths[..1]);
/// # Ok::<(), gerber_tools::Error>(())
/// ```
///
/// # Errors
///
/// As [`read_files`], and when the matrix is missing or cannot be read.
pub fn open_job(
    name: &str,
    job: &JobFiles,
    source: &mut dyn SourceFiles,
    options: &Options,
) -> Result<Loaded, Error> {
    Ok(open_job_with(name, job, source, options)?.into())
}

/// [`open_job`] that also tells what [`read_files_with`] does.
///
/// # Errors
///
/// As [`open_job`].
pub fn open_job_with(
    name: &str,
    job: &JobFiles,
    source: &mut dyn SourceFiles,
    options: &Options,
) -> Result<JobRead, Error> {
    let mut source = Tracked::new(source);
    let read = in_source(job, &mut source, options, |job| {
        read_job(name, job, options)
    })?;
    Ok(read.loaded(source))
}

/// Reads an ODB++ archive from a source of files. The design gets the file name of `path`.
///
/// # Errors
///
/// As [`read_archive`], and when the archive is missing or cannot be read.
pub fn open_archive(
    path: &str,
    source: &mut dyn SourceFiles,
    options: &Options,
) -> Result<Loaded, Error> {
    Ok(open_archive_with(path, source, options)?.into())
}

/// [`open_archive`] that also tells what [`read_files_with`] does.
///
/// # Errors
///
/// As [`open_archive`].
pub fn open_archive_with(
    path: &str,
    source: &mut dyn SourceFiles,
    options: &Options,
) -> Result<JobRead, Error> {
    let mut source = Tracked::new(source);
    let name = path.rsplit('/').next().unwrap_or(path);
    let read = with_file(&mut source, path, |bytes| {
        read_archive_with(name, bytes, options)
    })??;
    Ok(read.loaded(source))
}

#[cfg(test)]
mod tests {
    use super::archive::tests::gzip;
    use super::*;
    use ecad_model::Diagnostic;
    use std::fmt::Write as _;

    /// A job of one step with one copper layer, `top`, that holds `features`, and `more`
    /// files.
    fn read_job(features: &[u8], more: &[(&str, &[u8])], costs: Costs) -> Design {
        let matrix = b"STEP {\nCOL=1\nNAME=PCB\n}\nLAYER {\nROW=1\nCONTEXT=BOARD\nTYPE=SIGNAL\n\
            NAME=TOP\nPOLARITY=POSITIVE\n}\n";
        let mut files = vec![
            OdbFile {
                path: "job/matrix/matrix",
                data: matrix,
            },
            OdbFile {
                path: "job/steps/pcb/layers/top/features",
                data: features,
            },
        ];
        files.extend(more.iter().map(|&(path, data)| OdbFile { path, data }));
        read_within("job", &files, &Options::default(), costs)
            .unwrap()
            .design
    }

    fn count(d: &Design, code: &str) -> usize {
        d.diagnostics.iter().filter(|x| x.code == code).count()
    }

    /// G7-1: a user symbol whose negative pads each cut everything before them.
    #[test]
    fn overlapping_alternating_symbol_features_hit_the_limit() {
        let mut comb = String::from("UNITS=MM\n$0 r1000\n$1 r100\n");
        for k in 0..300 {
            write!(comb, "P 0.{k:03} 0 0 P 0 0\nP 0.{k:03} 0.5 1 N 0 0\n").unwrap();
        }
        let top = b"UNITS=MM\n$0 comb\n$1 r500\nP 0 0 0 P 0 0\nP 5 0 0 P 0 0\nP 9 0 1 P 0 0\n";
        let symbols = [("job/symbols/comb/features", comb.as_bytes())];
        let d = read_job(
            top,
            &symbols,
            Costs {
                exposure_vertices: 50_000,
                ..Limits::default().into()
            },
        );
        assert_eq!(count(&d, "odb.symbols.too-large"), 1, "{:?}", d.diagnostics);
        assert_eq!(d.board.unwrap().graphics.len(), 1);
        let d = read_job(top, &symbols, Limits::default().into());
        assert_eq!(count(&d, "odb.symbols.too-large"), 0, "{:?}", d.diagnostics);
        assert!(d.board.unwrap().graphics.len() > 1);
    }

    /// G7-5: the files of a job share one limit, and one read twice counts once.
    #[test]
    fn nested_compressed_files_share_one_budget() {
        let top = b"UNITS=MM\n$0 r500\nP 0 0 0 P 0 0\nP 5 0 0 P 0 0\n";
        let hdr = b"UNITS=MM\n#0123456789012345678901234567890123456789\n";
        let (packed_top, packed_hdr) = (gzip(top), gzip(hdr));
        let more = [("job/steps/pcb/stephdr.gz", &packed_hdr[..])];
        let read = |unpacked: usize| {
            let limits = Limits {
                unpacked,
                ..Limits::default()
            };
            read_job(&packed_top, &more, limits.into())
        };
        let d = read(top.len() + hdr.len());
        assert_eq!(count(&d, "odb.job.too-large"), 0, "{:?}", d.diagnostics);
        assert_eq!(d.board.unwrap().graphics.len(), 2);
        let d = read(top.len() + hdr.len() - 1);
        assert_eq!(count(&d, "odb.job.too-large"), 1, "{:?}", d.diagnostics);
        let error = |x: &Diagnostic| x.severity == ecad_model::Severity::Error;
        assert!(d.diagnostics.iter().any(error), "{:?}", d.diagnostics);
        let graphics = d.board.unwrap().graphics;
        assert!(graphics.is_empty(), "{graphics:?}");
    }

    /// GO8-11: tiny records take far more memory than text, so their number is bounded over
    /// all files of the job.
    #[test]
    fn records_of_all_files_share_one_limit() {
        let top = "S\nSE\n".repeat(1_000);
        let info = "#c\n\n".repeat(5_000) + "UNITS=MM\n";
        let more = [("job/misc/info", info.as_bytes())];
        let read = |records: usize| {
            let limits = Limits {
                records,
                ..Limits::default()
            };
            read_job(top.as_bytes(), &more, limits.into())
        };
        // 1 of `misc/info`, 11 of the matrix, 2 000 of the layer.
        let d = read(2_012);
        assert_eq!(count(&d, "odb.job.too-large"), 0, "{:?}", d.diagnostics);
        let d = read(2_011);
        assert_eq!(count(&d, "odb.job.too-large"), 1, "{:?}", d.diagnostics);
        let quota = Quota::new(100, 0);
        let mut w = Warnings::default();
        let f = parse::features(&top, parse::Units::Mm, &quota, &mut w);
        assert!(f.items.len() <= 51, "{}", f.items.len());
        // A pad counts for two and a component for three.
        let quota = Quota::new(100, 0);
        let pads = "P 0 0 0 P 0 0\n".repeat(100);
        let f = parse::features(&pads, parse::Units::Mm, &quota, &mut w);
        assert_eq!(f.items.len(), 50);
        let quota = Quota::new(99, 0);
        let parts = "CMP 0 0 0 0 N A B\n".repeat(100);
        let (parts, _) = parse::components(&parts, parse::Units::Mm, &quota);
        assert_eq!(parts.len(), 33);
        // One line can hold many attributes and one `LYR` record many layers.
        let quota = Quota::new(100, 0);
        let line = format!("P 0 0 0 P 0 0;{}", "1,".repeat(10_000));
        let f = parse::features(&line, parse::Units::Mm, &quota, &mut w);
        assert!(f.items[0].attrs.list.len() < 100);
        let quota = Quota::new(100, 0);
        let line = format!("LYR {}", "a ".repeat(10_000));
        let eda = parse::eda(&line, parse::Units::Mm, &quota, &mut w);
        assert!(eda.layers.len() < 100);
    }

    /// What many components share is copied for each: a long name and a large outline do not
    /// multiply without a bound.
    #[test]
    fn what_components_copy_is_bounded() {
        const N: usize = 3_000;
        let matrix = "STEP {\nCOL=1\nNAME=PCB\n}\nLAYER {\nROW=1\nTYPE=COMPONENT\n\
            NAME=COMP_+_TOP\n}\nLAYER {\nROW=2\nTYPE=SIGNAL\nNAME=TOP\n}\n";
        let read = |name: &str, outline: usize, attribute: &str| {
            let eda = format!("UNITS=MM\nPKG {name}\n{}", "RC 0 0 1 1\n".repeat(outline));
            let parts = format!("UNITS=MM\n@0 {attribute}\n&0 {attribute}\n")
                + &"CMP 0 5 5 0 N J1 X ;0=0\n".repeat(N);
            let files = [
                ("matrix/matrix", matrix),
                ("steps/pcb/layers/top/features", "UNITS=MM\n"),
                ("steps/pcb/layers/comp_+_top/components", &parts),
                ("steps/pcb/eda/data", &eda),
            ];
            let files = files.map(|(path, text)| OdbFile {
                path,
                data: text.as_bytes(),
            });
            let costs = Limits {
                records: 100_000,
                ..Limits::default()
            }
            .into();
            read_within("job", &files, &Options::default(), costs)
                .unwrap()
                .design
        };
        let d = read("SO8", 3, ".a");
        for code in ["odb.job.too-large", "odb.symbols.too-large"] {
            assert_eq!(count(&d, code), 0, "{:?}", d.diagnostics);
        }
        let board = d.board.unwrap();
        assert_eq!((board.components.len(), board.graphics.len()), (N, 3 * N));
        let long = "x".repeat(100_000);
        for d in [read(&long, 0, ".a"), read("SO8", 0, &long)] {
            assert_eq!(count(&d, "odb.job.too-large"), 1, "{:?}", d.diagnostics);
            let parts = d.board.unwrap().components;
            let copies = parts.iter().filter(|c| c.footprint == long).count();
            assert!(copies < 250, "{copies}");
        }
        // 3 000 times 2 000 rectangles of five would be 30 million.
        let d = read("SO8", 2_000, ".a");
        assert_eq!(count(&d, "odb.symbols.too-large"), 1, "{:?}", d.diagnostics);
        let board = d.board.unwrap();
        assert_eq!(board.components.len(), N);
        assert!(
            board.graphics.len() <= 1_000_000,
            "{}",
            board.graphics.len()
        );
    }

    /// GO8-10: holes and lands that all lie in one place end at the work limit, and none of
    /// the vias is lost.
    #[test]
    fn crowded_vias_stop_at_the_work_limit() {
        const N: usize = 1_000;
        let matrix = "STEP {\nCOL=1\nNAME=PCB\n}\nLAYER {\nROW=1\nTYPE=SIGNAL\nNAME=TOP\n}\n\
            LAYER {\nROW=2\nTYPE=DRILL\nNAME=DRL\n}\n";
        let pads = "UNITS=MM\n$0 r1000\n".to_owned() + &"P 5 5 0 P 0 0\n".repeat(N);
        let mut eda = "LYR top drl\nNET A\nSNT VIA\n".to_owned();
        for i in 0..N {
            write!(eda, "FID C 0 {i}\nFID H 1 {i}\n").unwrap();
        }
        let files = [
            ("matrix/matrix", matrix),
            ("steps/pcb/layers/top/features", &pads),
            ("steps/pcb/layers/drl/features", &pads),
            ("steps/pcb/eda/data", &eda),
        ]
        .map(|(path, data)| OdbFile {
            path,
            data: data.as_bytes(),
        });
        for (work, limited) in [(10 * N * N, 0), (N * N, 1)] {
            let costs = Costs {
                work,
                ..Limits::default().into()
            };
            let d = read_within("job", &files, &Options::default(), costs)
                .unwrap()
                .design;
            let n = count(&d, "odb.job.too-much-work");
            assert_eq!(n, limited, "{:?}", d.diagnostics);
            assert_eq!(d.board.unwrap().vias.len(), N);
        }
    }

    #[test]
    fn a_damaged_compressed_file_is_named() {
        let d = read_job(&[0x1F, 0x8B, 8, 0, 0], &[], Limits::default().into());
        assert_eq!(count(&d, "odb.job.damaged-file"), 1, "{:?}", d.diagnostics);
        assert!(
            d.diagnostics
                .iter()
                .any(|x| x.message.contains("steps/pcb/layers/top/features")),
            "{:?}",
            d.diagnostics
        );
    }
}
