# Statistics of a board

`gerber_tools::statistics` gives the areas, the drill list, the holes to plug, the thickness and the build of a board that
was read. The types and rules are those of
[`ecad_model::statistics`](https://github.com/FlamboyantEngineer/pcb-viewer-rust/blob/dev/specs/STATISTICS.md) (`PV-STAT`);
this file has what is particular to fabrication files. [STATISTICS-LAYERS.md](STATISTICS-LAYERS.md) is about the files themselves
and [STATISTICS-NETLIST.md](STATISTICS-NETLIST.md) about reference netlists.

Code: `src/statistics.rs`. Tests: `tests/statistics.rs`, `tests/statistics_sources.rs`, `tests/statistics_parity.rs`.

## GT-STAT-1 What the files give

- **1.1** `statistics::of(design)`, `SetRead::statistics()` and `odb::JobRead::statistics()` measure a Gerber set or an ODB++ job. `with` takes options.
  A design without a board gives `None`.
- **1.2** A layer without a file is `None`, not 0. Without an outline the inverse areas are `None`.
- **1.3** A mask or silkscreen that was drawn against its polarity (GT-LAYER-6.2, 6.3) is turned back, so the mask is what
  the file shows as mask. The notes of `Design::diagnostics` carry the layer for this.
- **1.4** The holes to plug are those that the files mark as filled or plugged (GT-LAYER-8). Without marks they are `None`:
  most Gerber sets do not say.
- **1.5** A thickness that no file states is not measured as one: the board that is measured has the thickness 0, which the
  shared statistics take as unknown. That is 1.6 mm, which the readers fill in, and for an ODB++ job with a stack-up the
  sum that the reader made of it. The summary then says `ThicknessSource::Assumed`, or `Stackup`. A thickness that
  a file states is in `FabricationData::thickness`, so a stated 1.6 mm counts as stated. The
  board that is measured has a stated thickness in both places, also when only the report on the files has it.
- **1.6** The build comes from the stack-up of the job file or of the ODB++ job. Without one, `Build::assumed` is set.
- **1.7** The text of an ODB++ job is drawn by no font here and has no area, with the note `model.statistics.text`.
- **1.8** `statistics::details(design)`, `SetRead::details()` and `JobRead::details()` give all detailed statistics of the shared model
  (`DetailedStatistics`), for Gerber and ODB++ alike. `details_with` takes the options of both. Every public type of
  `ecad_model::statistics` is in `gerber_tools::statistics` too.
- **1.9** `prepare` gives a `Prepared` board, with the rules of 1.3 and 1.5 applied. The `Measurements` it hands out
  measure single parts, and work out each area once for all of them.
- **1.10** The same board gives the same figures from its own file, a Gerber set and an ODB++ job, within what their numbers
  round to, as far as each states what they need. What a source does not state is `None`, with a note.
  The place of the origin, the order of the files and repeated records change nothing. These stay different:
  - A drill file does not say that the solder mask covers a via, so nothing is `tented`. A job shows it on its mask layers.
  - A drill file does not say whether a diameter is the finished one, so finished sizes are unknown.
  - Nothing in a Gerber set gives the net of a negative plane. Its copper is anonymous, and it has no clearance between nets.
  - A job has no words for BGA and thermal lands, so these counts are `None`.
  - The back drills of a job are left out (GT-ODB-8.4), so its holes are those before back drilling.
  - A stack-up of a job in which a dielectric has no thickness is not kept (GT-ODB-10.3). A Gerber set keeps the known part.
  - No reader finds flexible parts or other stack-ups in regions of the board. `construction.regions` is empty.

## Checked with

13 KiCad demo boards of two and four layers were measured from their own files, from Gerber and drill files of KiCad 7.0.11 and
from ODB++ jobs of KiCad 9.0.8. Areas, holes, pads and nets agreed, and widths and clearances did within the 10 µm to which
KiCad rounds the places in a job. Where they differed, the job had other content: KiCad writes a custom pad as its anchor only,
filled shapes on the mask with a line around them, and no stack-up.
