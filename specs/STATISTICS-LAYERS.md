# Layer and profile coverage

What the files of a board supply of its layers and its outline, against what they declare. `SetRead::layer_coverage()`
gives it for a Gerber set and `odb::JobRead::layer_coverage()` for an ODB++ job, both as a `LayerCoverage`. It needs what
the reader learned about the files, so a `Design` alone is not enough.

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
- **2.3** `files` counts the copper files, `supplied` the places with one, `nonempty` the places where a file draws
  something, `missing` lists the places up to the declared number without a file, and `duplicates` those with several files.
  A matrix row is supplied when the step has a `features` file for it. `missing` is `None` when no number is declared.
- **2.4** A file draws something when it has a dark object with an area: a line with a width, a flash, a region, or text in an
  ODB++ job. Whether a later clear object erases it again does not count. A negative copper layer is never empty,
  since its copper is what it does not draw. `mask`, `legend` and `paste` have the files and the empty ones of each
  side; an empty mask file is one without an opening.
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
