# Statistics of a board

`gerber_tools::statistics` gives the areas, the drill list, the holes to plug, the thickness and the build of a board that
was read. The types and rules are those of
[`ecad_model::statistics`](https://github.com/FlamboyantEngineer/pcb-viewer-rust/blob/dev/specs/STATISTICS.md) (`PV-STAT`);
this file has what is particular to fabrication files.

Code: `src/statistics.rs`. Tests: `tests/statistics.rs`.

## GT-STAT-1 What the files give

- **1.1** `statistics::of(design)` and `SetRead::statistics()` measure a Gerber set or an ODB++ job. `with` takes options.
  A design without a board gives `None`.
- **1.2** A layer without a file is `None`, not 0. Without an outline the inverse areas are `None`.
- **1.3** A mask or silkscreen that was drawn against its polarity (GT-LAYER-6.2, 6.3) is turned back, so the mask is what
  the file shows as mask. The notes of `Design::diagnostics` carry the layer for this.
- **1.4** The holes to plug are those that the files mark as filled or plugged (GT-LAYER-8). Without marks they are `None`:
  most Gerber sets do not say.
- **1.5** A thickness of 1.6 mm that no file states is `ThicknessSource::Assumed`. From a design alone, a stated 1.6 mm
  looks the same; `SetRead::statistics()` tells them apart.
- **1.6** The build comes from the stack-up of the job file or of the ODB++ job. Without one, `Build::assumed` is set.
- **1.7** The text of an ODB++ job is drawn by no font here and has no area, with the note `model.statistics.text`.
