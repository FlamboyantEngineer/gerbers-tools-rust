# Layer and profile coverage

What the files of a board supply of its layers and its outline, against what they declare. `SetRead::layer_coverage()`
gives it for a Gerber set and `odb::JobRead::layer_coverage()` for an ODB++ job, both as a `LayerCoverage`. It needs what
the reader learned about the files, so a `Design` alone is not enough.
`layer_coverage_with(prepared, measurements)` adds what is left of each layer inside the profile. It measures areas, which takes
seconds on a large board, so `layer_coverage()` leaves it out.

Code: `src/statistics/layers.rs`, with the facts of `SetRead` (`files`, `declared`, `profile`) and `odb::JobRead`
(`layers`, `profile`). Tests: `tests/statistics_layers.rs`.

## GT-STAT-2 Layer and profile coverage

- **2.1** `copper.declared` is the number of copper layers that the files state, and `declared_by` says where: the
  `LayerNumber` of the job file, else the copper rows of its `MaterialStackup`, else the highest number in the file
  function of a bottom copper file (`Copper,L4,Bot`). For an ODB++ job it is the number of copper rows in the matrix.
  Without any of these it is `None`, with the note `gerber.statistics.layer-count`.
- **2.2** Each copper file has a place from the top, counted from 1: that of the caller's hint, else the number in its file
  function, else that of the layer it was read as (`FileReport::position`). Two files with one number in their
  functions share the place, although the board has them on two layers (GT-LAYER-5.2).
- **2.3** `files` counts the copper files, `drawing_files` those that draw something (2.4), `supplied` the places with a
  file, `nonempty` the places where a file draws something, `missing` lists the places up to the declared number without a file, and `duplicates` those with several files.
  A matrix row is supplied when the step has a `features` file for it. `missing` is `None` when no number is declared.
- **2.4** A file draws something when it has a dark object with an area: a line with a width, a flash, a region, or text in an
  ODB++ job. Whether a later clear object erases it again, or it
  lies beside the board, does not count here but in 2.8. A negative copper layer is never empty,
  since its copper is what it does not draw, so it counts in `drawing_files` and `nonempty`. `mask`, `legend` and `paste` have the files and the empty ones of each
  side, so those that draw something are the difference; an empty mask file is one without an opening.
- **2.5** `profile` has the contours of the outline. `closed` are the outlines and cut-outs of the board, `open` the
  chains of lines and arcs that do not close within 10 µm, and `flat` the closed drawings that enclose no area. A chain
  that comes back to its start without enclosing an area, such as an even figure of eight, counts as open. The box that stands for an
  outline that does not close (GT-LAYER-7) is no contour. In an ODB++ job a contour whose ends are more than 10 µm
  apart is open and one without an area flat; the board keeps both. `self_intersecting` counts the closed contours of which two
  edges that do not follow each other share a point. An end that misses the start by up to 10 µm is no crossing. It is `None`, with `gerber.statistics.profile-too-large`, when this takes more than 20 million
  comparisons. `source` is the profile, mechanical layer 1 or the board edge of a netlist.
- **2.6** `size.declared` is `GeneralSpecs.Size` of the job file, `None` with `gerber.statistics.no-size` where there is
  none, as in every ODB++ job. `size.measured` is the box around the closed contours, on the centre of the line, `None`
  with `gerber.statistics.no-profile` without one. `size.difference` is the measured size less the declared one. KiCad
  declares the size with the width of the line, so its boards differ by that.
- **2.7** `copper.stackup` is the number of copper layers in the stack-up of the job file, or in the matrix, whose rows are the
  stack-up of a job. `stackup_difference` is that number less the supplied places. Both are `None` without a stack-up
  that has copper, with `gerber.statistics.no-stackup`.
- **2.8** `resolved` tells how many of the layers with a file have an area inside the profile (`nonzero`), how many have none
  (`zero`) and for how many it is not known (`unavailable`): copper by its places (2.2), mask, legend and paste by their sides.
  `layers` has the area of each. The areas are those of the shared statistics (`BoardStatistics`, `PasteStatistics`): the
  copper, the ink, the paste, and for the solder mask its openings, which are the inverse of the mask. A layer drawn
  against its polarity is turned as in GT-STAT-1.3, and a negative plane that is cleared everywhere has none. A place that
  several files draw has an area when one of their layers has.
  By default this is the finished board: what drilled holes take away does not count, so a layer with only a pad or
  opening that is drilled away has none. With `StatisticsOptions::subtract_holes` off the artwork counts, and
  `holes_subtracted` tells which it was. An area is 0 up to 1e-6 mm² and 0.25 nm along the walls of all holes, which is what
  rounding leaves of equal shapes. `profile` is `Stated`, `Inferred` for mechanical layer 1 and for drawings that the
  reader closes or takes the box of, or `Unavailable`.
- **2.9** An area that is not known is `None` and never 0. Without a profile that is every layer, with
  `gerber.statistics.unbounded-layers`. It is also a layer without an area on which objects may be missing, with
  `gerber.statistics.unmeasured-layer`: the reader left some out, or a text or a zone without a fill has no area here. A
  layer that has an area all the same keeps it and has `is_partial`, with `gerber.statistics.partial-layer`. A note of
  the reader that names layers concerns only these (GT-DIAG-1.6), and one that names none concerns all.
  A negative image that the shared statistics do not turn is unavailable too: paste, and mask and legend of an ODB++ job.
