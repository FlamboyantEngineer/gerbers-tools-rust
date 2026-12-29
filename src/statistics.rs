//! Areas, holes and layers of a board that was read, in the types of [`ecad_model::statistics`], which are all here too.
//!
//! [`of`] gives the usual figures and [`details`] everything else, from the outline to the paste. [`prepare`] is for a
//! program that wants some of it: it hands out [`Measurements`] that count as the reader read.
//!
//! ```
//! use ecad_model::geometry::mm;
//! use gerber_tools::{SourceFile, read_set, statistics};
//!
//! let outline = "%FSLAX46Y46*%%MOMM*%%ADD10C,0.1*%D10*X0Y0D02*X20000000D01*Y10000000D01*X0D01*Y0D01*M02*";
//! let copper = "%FSLAX46Y46*%%MOMM*%%ADD10R,4X2*%D10*X5000000Y5000000D03*M02*";
//! let mask = "%FSLAX46Y46*%%MOMM*%%ADD10R,2X1*%D10*X5000000Y5000000D03*M02*";
//! let drill = "M48\nMETRIC\nT1C0.8\n%\nT1\nX15.0Y5.0\nX16.0Y5.0\nM30\n";
//! let design = read_set(&[
//!     SourceFile { name: "b-Edge_Cuts.gbr", text: outline },
//!     SourceFile { name: "b-F_Cu.gbr", text: copper },
//!     SourceFile { name: "b-F_Mask.gbr", text: mask },
//!     SourceFile { name: "b-PTH.drl", text: drill },
//! ]);
//! let found = statistics::of(&design).unwrap();
//! assert!((found.board_mm2.unwrap() - 200.0).abs() < 1e-3);
//! assert!((found.copper[0].surface.unwrap().covered_mm2 - 8.0).abs() < 1e-3);
//! assert!((found.exposed_copper[0].unwrap().covered_mm2 - 2.0).abs() < 1e-3);
//! assert_eq!((found.drills[0].diameter, found.drills[0].count), (mm(0.8), 2));
//! // No file has the silkscreen or says how holes are closed.
//! assert!(found.silkscreen[0].is_none() && found.to_plug.is_none());
//! ```

pub mod holes;
pub mod layers;
pub mod netlist;

// Everything of the shared statistics, so that a new part of them is here without a change.
pub use ecad_model::statistics::*;

use std::borrow::Cow;

use ecad_model::board::Board;
use ecad_model::geometry::Coord;
use ecad_model::layer::{DEFAULT_BOARD_THICKNESS, Layer};
use ecad_model::{Design, Diagnostic, SourceFormat};

use crate::SetRead;
use crate::odb::JobRead;

/// The statistics of the board of a design that this crate read. `None` without a board.
///
/// The text of an ODB++ job has no area, since this crate has no font; [`BoardStatistics::notes`] says so.
pub fn of(design: &Design) -> Option<BoardStatistics> {
    with(design, &StatisticsOptions::default())
}

/// [`of`] with `options`. The layers that the reader drew against their polarity are added to
/// [`StatisticsOptions::inverted`].
pub fn with(design: &Design, options: &StatisticsOptions) -> Option<BoardStatistics> {
    Some(prepare(design, options)?.measurements().summary())
}

/// The detailed statistics of the board of a design that this crate read. `None` without a board.
///
/// ```
/// use gerber_tools::{SourceFile, read_set, statistics};
///
/// let copper = "%FSLAX46Y46*%%MOMM*%%ADD10R,4X2*%D10*X5000000Y5000000D03*M02*";
/// let design = read_set(&[SourceFile { name: "b-F_Cu.gbr", text: copper }]);
/// let found: statistics::DetailedStatistics = statistics::details(&design).unwrap();
/// # let _ = found;
/// ```
pub fn details(design: &Design) -> Option<DetailedStatistics> {
    details_with(
        design,
        &StatisticsOptions::default(),
        &DetailOptions::default(),
    )
}

/// [`details`] with options for the areas, as [`with`] takes them, and for the details.
pub fn details_with(
    design: &Design,
    options: &StatisticsOptions,
    details: &DetailOptions,
) -> Option<DetailedStatistics> {
    Some(prepare(design, options)?.measurements().details(details))
}

/// Prepares the board of a design that this crate read for measuring. `None` without a board.
///
/// ```
/// use gerber_tools::statistics::{self, DetailOptions, StatisticsOptions};
/// use gerber_tools::{SourceFile, read_set};
///
/// let copper = "%FSLAX46Y46*%%MOMM*%%ADD10R,4X2*%D10*X5000000Y5000000D03*M02*";
/// let design = read_set(&[SourceFile { name: "b-F_Cu.gbr", text: copper }]);
/// let prepared = statistics::prepare(&design, &StatisticsOptions::default()).unwrap();
/// // Both use the same areas, which are worked out once.
/// let measurements = prepared.measurements();
/// let summary = measurements.summary();
/// let pads = measurements.pads(&DetailOptions::default());
/// # let _ = (summary, pads);
/// ```
pub fn prepare<'a>(design: &'a Design, options: &StatisticsOptions) -> Option<Prepared<'a>> {
    Prepared::new(design, options, None)
}

/// A board that this crate read, and how to measure it: with the layers turned that are drawn against their polarity,
/// and without a thickness that no file states.
#[derive(Debug, Clone)]
pub struct Prepared<'a> {
    board: Cow<'a, Board>,
    options: StatisticsOptions,
}

impl<'a> Prepared<'a> {
    /// `stated` is the thickness that a file gives, where the caller knows it.
    pub(crate) fn new(
        design: &'a Design,
        options: &StatisticsOptions,
        stated: Option<Coord>,
    ) -> Option<Self> {
        let mut options = options.clone();
        let turned = design.diagnostics.iter().filter(|d| {
            matches!(
                &*d.code,
                "gerber.layers.positive-mask" | "gerber.layers.negative-image"
            )
        });
        let layers = turned.filter_map(|d| d.layer.as_deref()?.parse::<Layer>().ok());
        options.inverted.extend(layers);
        let mut board = Cow::Borrowed(design.board.as_ref()?);
        // The readers fill in the usual thickness, or the sum of the stack-up of a job, and do not say so in the
        // design. The shared statistics know the usual one of a board without a stack-up, but take either as declared
        // beside a complete one.
        let is_filled_in = match design.source.format {
            SourceFormat::Gerber => board.thickness == DEFAULT_BOARD_THICKNESS,
            SourceFormat::OdbPlusPlus => {
                board.thickness == DEFAULT_BOARD_THICKNESS || !board.stackup.is_empty()
            }
            _ => false,
        };
        // Reports that an older version stored have the stated one beside the design only.
        let stated = stated.or(board.fabrication.thickness);
        let thickness = match stated {
            Some(stated) => stated,
            None if is_filled_in => 0,
            None => board.thickness,
        };
        if (board.thickness, board.fabrication.thickness) != (thickness, stated) {
            let board = board.to_mut();
            board.thickness = thickness;
            board.fabrication.thickness = stated;
        }
        Some(Self { board, options })
    }

    /// The board as it is measured. Its thickness is 0 when no file states one.
    pub fn board(&self) -> &Board {
        &self.board
    }

    /// The options, with the layers that are turned.
    pub fn options(&self) -> &StatisticsOptions {
        &self.options
    }

    /// Keeps the board and its options beyond the lifetime of the design.
    /// Reuses the owned board when preparing it already required a copy.
    pub fn into_owned(self) -> (Board, StatisticsOptions) {
        (self.board.into_owned(), self.options)
    }

    /// The board being measured. Ask one for all that is wanted, since it keeps the areas.
    pub fn measurements(&self) -> Measurements<'_> {
        Measurements::new(&self.board, &self.options)
    }
}

/// What a set and a job have in common: both know the thickness that a file states.
macro_rules! measured_as_read {
    ($read:ty) => {
        impl $read {
            /// [`prepare`] for this board. A thickness of 1.6 mm that a file states counts as stated.
            pub fn prepare(&self, options: &StatisticsOptions) -> Option<Prepared<'_>> {
                Prepared::new(&self.design, options, self.thickness)
            }

            /// The statistics of the board, as [`of`] gives them.
            pub fn statistics(&self) -> Option<BoardStatistics> {
                let prepared = self.prepare(&StatisticsOptions::default())?;
                Some(prepared.measurements().summary())
            }

            /// The detailed statistics of the board, as [`details`] gives them.
            pub fn details(&self) -> Option<DetailedStatistics> {
                let prepared = self.prepare(&StatisticsOptions::default())?;
                Some(prepared.measurements().details(&DetailOptions::default()))
            }

            /// What the comparison with the reference netlists found, and how much copper has a known net. `None` without
            /// a board.
            pub fn netlist_coverage(&self) -> Option<netlist::NetlistCoverage> {
                let prepared = self.prepare(&StatisticsOptions::default())?;
                let measurements = prepared.measurements();
                let report = self.netlist.as_ref();
                Some(netlist::coverage(report, &prepared, &measurements))
            }
        }
    };
}

measured_as_read!(SetRead);
measured_as_read!(JobRead);

/// A note on something that the files do not tell.
fn note(code: &str, message: &str) -> Diagnostic {
    Diagnostic::info(format!("gerber.statistics.{code}"), message)
}
