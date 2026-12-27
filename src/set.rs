//! What a caller says about the files of a set, and what the reader decided about each.

use std::collections::BTreeMap;

use ecad_model::Design;
use ecad_model::files::Loaded;
use ecad_model::geometry::Coord;
use ecad_model::layer::{Layer, LayerSpan};

use crate::{FileKind, NetlistReport, excellon, gerber};
#[cfg(feature = "serde")]
use serde::{Deserialize, Serialize};

/// How to read a set, for [`read_set_with`](crate::read_set_with) and
/// [`open_group_with`](crate::open_group_with).
#[derive(Debug, Clone, Default, PartialEq)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
#[cfg_attr(feature = "serde", serde(default))]
pub struct SetOptions {
    /// What the caller knows about its files, by their names as it gives them.
    pub hints: BTreeMap<String, FileHint>,
    /// The most the set may take.
    pub limits: Limits,
}

impl SetOptions {
    /// Adds what is known about the file `name`.
    #[must_use]
    pub fn with_hint(mut self, name: impl Into<String>, hint: FileHint) -> Self {
        self.hints.insert(name.into(), hint);
        self
    }
}

/// What a caller knows about one file. A field that is set counts more than what the file, the job
/// file and the name say.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
#[cfg_attr(feature = "serde", serde(default))]
pub struct FileHint {
    /// The layer a Gerber file draws. An inner layer keeps its number. A file on [`Layer::Drill`]
    /// gives holes when `plated` or `span` is set too, or its file function is that of a drill file.
    pub layer: Option<Layer>,
    /// Whether a Gerber file is a negative image, such as that of a plane.
    pub negative: Option<bool>,
    /// Whether the holes of a drill file are plated.
    pub plated: Option<bool>,
    /// The first and the last copper layer the holes of a drill file join, counted from 1 at the
    /// top.
    pub span: Option<(u8, u8)>,
    /// The unit and the number format of an Excellon file.
    pub drill_format: Option<excellon::Format>,
}

/// The most that the files of a set may give together, and the work they may take. The defaults
/// suit a desktop; a program that reads files of strangers can set less. A value above its default
/// counts as the default.
#[derive(Debug, Clone, Copy, PartialEq)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
#[cfg_attr(feature = "serde", serde(default))]
pub struct Limits {
    /// Objects of the Gerber files, copies counted. At the default, a set may have more when its
    /// text holds them without repeats.
    pub objects: usize,
    /// Objects and segments of outlines, in the same way.
    pub segments: usize,
    /// Holes and pieces of slots.
    pub holes: usize,
    /// Work on aperture shapes and on following copper for a netlist, as a share of the usual
    /// limits: 1.0 is all of it.
    pub work: f64,
}

impl Limits {
    /// The share of the usual work, from 0 to 1.
    pub(crate) fn share(&self) -> f64 {
        if self.work < 1.0 {
            self.work.max(0.0)
        } else {
            1.0
        }
    }
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            objects: 2 * gerber::MAX_ITEMS,
            segments: gerber::MAX_SEGMENTS,
            holes: 2 * excellon::MAX_HOLES,
            work: 1.0,
        }
    }
}

/// A set as it was read.
#[derive(Debug, Clone, Default, PartialEq)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
#[cfg_attr(feature = "serde", serde(default))]
#[non_exhaustive]
pub struct SetRead {
    /// The board, and the problems.
    pub design: Design,
    /// What each file was read as, in the order of the files.
    pub files: Vec<FileReport>,
    /// The IPC-D-356 netlists, how they lie on the board and what their check found; `None`
    /// without one.
    pub netlist: Option<NetlistReport>,
    /// The thickness that the job file gives. Without one
    /// [`Board::thickness`](ecad_model::board::Board::thickness) is only the usual 1.6 mm.
    pub thickness: Option<Coord>,
    /// The files that were read from the source, in alphabetical order. Empty for a set from
    /// memory.
    pub read: Vec<String>,
    /// The files that are missing or cannot be read, also those that only the job file names, in
    /// alphabetical order.
    pub missing: Vec<String>,
}

impl From<SetRead> for Loaded {
    fn from(set: SetRead) -> Self {
        let mut loaded = Self::default();
        loaded.design = set.design;
        loaded.read = set.read;
        loaded.missing = set.missing;
        loaded
    }
}

/// What one file of a set was read as.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
#[non_exhaustive]
pub struct FileReport {
    /// The name of the file as the caller gave it.
    pub name: String,
    /// What it is. A Gerber file has the layer that its graphics are on.
    pub kind: FileKind,
    /// The file function it has, or else the one that the job file gives it.
    pub function: Option<String>,
    /// Whether it is a negative image.
    #[cfg_attr(feature = "serde", serde(default))]
    pub negative: bool,
    /// The copper layers its holes join, for a blind or buried drill file.
    pub span: Option<LayerSpan>,
    /// The format that an Excellon file was read with; `None` when all its numbers have a decimal
    /// point.
    pub drill_format: Option<excellon::Format>,
    /// Whether [`FileReport::drill_format`] is a guess.
    #[cfg_attr(feature = "serde", serde(default))]
    pub drill_format_assumed: bool,
}
