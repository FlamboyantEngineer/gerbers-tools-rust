//! ODB++ jobs (the Siemens/Valor product model) read into the same [`ecad_model`] board as a
//! Gerber set, a KiCad or an Altium board.
//!
//! A job is a directory tree (`matrix/matrix`, `misc/info`, `steps/<step>/...`,
//! `symbols/<name>/features`, `fonts/standard`), usually shipped as a `.tgz` or `.zip`. Give
//! [`read_archive`] the archive bytes, or [`read_files`] the files of an unpacked tree; both
//! work on memory only, so they run in a browser too.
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
//! Panels are not expanded: [`Options::step`] picks the step to read, and [`steps`] lists them.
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
//! assert_eq!(odb::steps(&files)?, ["pcb"]);
//! let design = odb::read_files("job", &files, &Options::default())?;
//! assert_eq!(design.board.unwrap().tracks[0].width, 250_000);
//! # Ok::<(), String>(())
//! ```

pub mod archive;
mod build;
pub(crate) mod parse;
pub(crate) mod symbols;

use std::borrow::Cow;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

use ecad_model::{Design, Diagnostic, SourceFormat};

use crate::aperture::Budget;
use crate::warning::Warnings;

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
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Options {
    /// The step to read (case-insensitive). `None` picks the board step: the one with EDA
    /// data or components that is not a panel, else the first.
    pub step: Option<String>,
}

const MATRIX: &str = "matrix/matrix";

/// Lower-cases a path, uses `/`, and drops a compression suffix.
fn normalize(path: &str) -> (String, bool) {
    let mut p = path.replace('\\', "/").to_ascii_lowercase();
    while let Some(rest) = p.strip_prefix("./") {
        p = rest.to_owned();
    }
    for s in [".z", ".gz"] {
        if let Some(stem) = p.strip_suffix(s) {
            return (stem.to_owned(), true);
        }
    }
    (p, false)
}

/// Whether a list of paths holds an ODB++ job (a `matrix/matrix` file).
pub fn is_odb_tree<'a>(paths: impl IntoIterator<Item = &'a str>) -> bool {
    paths.into_iter().any(|p| {
        let (n, _) = normalize(p);
        n == MATRIX || n.ends_with("/matrix/matrix")
    })
}

/// Whether a file name looks like an ODB++ archive by its extension: `.tgz`, `.tar.gz`,
/// `.tar`, `.tar.z`, `.zip`. Ask [`is_job_archive`] to be sure; a Gerber set can be zipped too.
pub fn is_archive_name(name: &str) -> bool {
    let n = name.to_ascii_lowercase();
    [".tgz", ".tar.gz", ".tar", ".zip", ".tar.z"]
        .iter()
        .any(|s| n.ends_with(s))
}

/// Whether an archive holds an ODB++ job, from the names of its files
/// ([`archive::entry_names`]). False for a damaged archive and for what is no archive.
pub fn is_job_archive(name: &str, bytes: &[u8]) -> bool {
    archive::entry_names(name, bytes)
        .is_ok_and(|names| is_odb_tree(names.iter().map(String::as_str)))
}

/// What reading one job may cost.
#[derive(Debug, Clone, Copy)]
struct Limits {
    /// Bytes its compressed files may unpack to, together.
    unpacked: usize,
    /// Work of combining the positive and negative features of user symbols.
    exposure_vertices: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            unpacked: archive::MAX_UNPACKED,
            exposure_vertices: Budget::MAX_VERTICES,
        }
    }
}

/// The files of one job, keyed by their path under the job root.
pub(crate) struct Job<'a> {
    limits: Limits,
    files: HashMap<String, (&'a [u8], bool)>,
    /// Bytes the compressed files may still unpack to.
    unpack_left: Cell<usize>,
    /// The texts of [`Job::shared_text`].
    shared: RefCell<HashMap<String, Option<Rc<str>>>>,
    /// Files that could not be unpacked.
    warnings: RefCell<Warnings>,
}

impl<'a> Job<'a> {
    fn new(files: &[OdbFile<'a>], limits: Limits) -> Result<Self, String> {
        let normalized: Vec<(String, bool, &'a [u8])> = files
            .iter()
            .map(|f| {
                let (p, packed) = normalize(f.path);
                (p, packed, f.data)
            })
            .collect();
        let root = normalized
            .iter()
            .filter_map(|(p, _, _)| {
                if p == MATRIX {
                    Some(String::new())
                } else {
                    p.strip_suffix(MATRIX)
                        .filter(|r| r.ends_with('/'))
                        .map(str::to_owned)
                }
            })
            .min_by_key(String::len)
            .ok_or_else(|| "not an ODB++ job: no matrix/matrix file".to_owned())?;
        let mut map: HashMap<String, (&'a [u8], bool)> = HashMap::new();
        for (p, packed, data) in normalized {
            let Some(rel) = p.strip_prefix(&root) else {
                continue;
            };
            // A plain file wins over a compressed one of the same name.
            match map.get(rel) {
                Some((_, false)) if packed => {}
                _ => {
                    map.insert(rel.to_owned(), (data, packed));
                }
            }
        }
        Ok(Self {
            limits,
            files: map,
            unpack_left: Cell::new(limits.unpacked),
            shared: RefCell::default(),
            warnings: RefCell::default(),
        })
    }

    /// The bytes of a file, unpacked when compressed. A file that cannot be unpacked, or that
    /// goes past what the job may unpack to, reads as missing, with a diagnostic.
    pub(crate) fn bytes(&self, rel: &str) -> Option<Cow<'a, [u8]>> {
        let &(data, _) = self.files.get(rel)?;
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
                        self.limits.unpacked
                    ),
                );
                None
            }
            Err(archive::Fault::Damaged(why)) => {
                self.warnings.borrow_mut().warn(
                    "odb.job.damaged-file",
                    format!("{rel} cannot be unpacked and reads as missing ({why})"),
                );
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

    /// The text of a file: UTF-8, or Latin-1 when it is not valid UTF-8.
    pub(crate) fn text(&self, rel: &str) -> Option<String> {
        let bytes = self.bytes(rel)?;
        let bytes = crate::warning::strip_bom(&bytes);
        Some(match std::str::from_utf8(bytes) {
            Ok(s) => s.to_owned(),
            Err(_) => bytes.iter().map(|&b| char::from(b)).collect(),
        })
    }

    /// Whether a file or folder exists.
    pub(crate) fn has(&self, rel: &str) -> bool {
        self.files.contains_key(rel)
    }

    /// Whether any file lies under folder `rel`.
    pub(crate) fn has_dir(&self, rel: &str) -> bool {
        let prefix = format!("{}/", rel.trim_end_matches('/'));
        self.files.keys().any(|k| k.starts_with(&prefix))
    }
}

/// The steps of a job, in matrix order.
///
/// # Errors
///
/// When the files hold no ODB++ job.
pub fn steps(files: &[OdbFile<'_>]) -> Result<Vec<String>, String> {
    let job = Job::new(files, Limits::default())?;
    let matrix = job.text(MATRIX).unwrap_or_default();
    Ok(build::matrix_steps(&matrix))
}

/// Reads an unpacked ODB++ tree. `name` is the name the design gets.
///
/// # Errors
///
/// When the files hold no ODB++ job (no `matrix/matrix`), or the step asked for is missing.
pub fn read_files(name: &str, files: &[OdbFile<'_>], options: &Options) -> Result<Design, String> {
    read_limited(name, files, options, Limits::default())
}

fn read_limited(
    name: &str,
    files: &[OdbFile<'_>],
    options: &Options,
    limits: Limits,
) -> Result<Design, String> {
    let job = Job::new(files, limits)?;
    let mut design = Design::new(SourceFormat::OdbPlusPlus, name);
    build::read(&job, options, &mut design)?;
    crate::report(&mut design, "job", &job.warnings.take().into_vec());
    Ok(design)
}

/// Reads an ODB++ archive (`.tgz`, `.tar.gz`, `.tar`, `.zip`, also with nested
/// compression) from memory. `name` is the name the design gets; the format is told from the
/// bytes.
///
/// ```no_run
/// use gerber_tools::odb;
///
/// let bytes = std::fs::read("board.tgz").map_err(|e| e.to_string())?;
/// let design = odb::read_archive("board.tgz", &bytes, &odb::Options::default())?;
/// # Ok::<(), String>(())
/// ```
///
/// # Errors
///
/// A damaged archive, one that holds no ODB++ job, or a missing step.
pub fn read_archive(name: &str, bytes: &[u8], options: &Options) -> Result<Design, String> {
    let entries = archive::unpack(name, bytes)?;
    let files: Vec<OdbFile<'_>> = entries
        .iter()
        .map(|(p, d)| OdbFile { path: p, data: d })
        .collect();
    let mut design = read_files(name, &files, options)?;
    if design.board.is_none() {
        design.diagnostics.push(Diagnostic::error(
            "odb.job.no-board",
            "the job has no step to read",
        ));
    }
    Ok(design)
}

#[cfg(test)]
mod tests {
    use super::archive::tests::gzip;
    use super::*;
    use std::fmt::Write as _;

    /// A job of one step with one copper layer, `top`, that holds `features`, and `more`
    /// files.
    fn read_job(features: &[u8], more: &[(&str, &[u8])], limits: Limits) -> Design {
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
        read_limited("job", &files, &Options::default(), limits).unwrap()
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
            Limits {
                exposure_vertices: 50_000,
                ..Limits::default()
            },
        );
        assert_eq!(count(&d, "odb.symbols.too-large"), 1, "{:?}", d.diagnostics);
        assert_eq!(d.board.unwrap().graphics.len(), 1);
        let d = read_job(top, &symbols, Limits::default());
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
            read_job(&packed_top, &more, limits)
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

    #[test]
    fn a_damaged_compressed_file_is_named() {
        let d = read_job(&[0x1F, 0x8B, 8, 0, 0], &[], Limits::default());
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
