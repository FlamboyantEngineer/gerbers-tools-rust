//! Areas, holes and layers of a board that was read, in the types of [`ecad_model::statistics`].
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

pub use ecad_model::statistics::{
    BoardStatistics, Build, BuildLayer, BuildPart, CopperSurface, DrillCount, FinishedThickness,
    HolesToPlug, PlugHole, StatisticsOptions, Surface, ThicknessSource, both_sides,
};

use ecad_model::layer::{DEFAULT_BOARD_THICKNESS, Layer};
use ecad_model::{Design, SourceFormat};

use crate::SetRead;

/// The statistics of the board of a design that this crate read. `None` without a board.
///
/// The text of an ODB++ job has no area, since this crate has no font; [`BoardStatistics::notes`] says so.
pub fn of(design: &Design) -> Option<BoardStatistics> {
    with(design, &StatisticsOptions::default())
}

/// [`of`] with `options`. The layers that the reader drew against their polarity are added to
/// [`StatisticsOptions::inverted`].
pub fn with(design: &Design, options: &StatisticsOptions) -> Option<BoardStatistics> {
    let mut options = options.clone();
    let turned = design.diagnostics.iter().filter(|d| {
        matches!(
            &*d.code,
            "gerber.layers.positive-mask" | "gerber.layers.negative-image"
        )
    });
    let layers = turned.filter_map(|d| d.layer.as_deref()?.parse::<Layer>().ok());
    options.inverted.extend(layers);
    let mut found = BoardStatistics::with(design.board.as_ref()?, &options);
    // The readers fill in the usual thickness and do not say so in the design.
    let is_read = matches!(
        design.source.format,
        SourceFormat::Gerber | SourceFormat::OdbPlusPlus
    );
    let thickness = &mut found.thickness;
    if is_read
        && thickness.source == ThicknessSource::Board
        && thickness.value == DEFAULT_BOARD_THICKNESS
    {
        thickness.source = ThicknessSource::Assumed;
    }
    Some(found)
}

impl SetRead {
    /// The statistics of the board, as [`of`] gives them. They also tell a thickness of 1.6 mm that the job file states
    /// from the usual one.
    pub fn statistics(&self) -> Option<BoardStatistics> {
        let mut found = of(&self.design)?;
        if self.thickness == Some(found.thickness.value)
            && found.thickness.source == ThicknessSource::Assumed
        {
            found.thickness.source = ThicknessSource::Board;
        }
        Some(found)
    }
}
