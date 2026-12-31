# Hole data completeness

`gerber_tools::statistics::holes` tells how many holes each drill file has, which of them are there twice or contradict each
other, and how much of the plating, the layers and the diameters the files state. The sizes and counts of the holes of the
board itself are in [`ecad_model::statistics`](https://github.com/FlamboyantEngineer/pcb-viewer-rust/blob/dev/specs/STATISTICS.md).

Code: `src/statistics/holes.rs`. Tests: `tests/statistics_holes.rs`, `tests/statistics_parity.rs`.

## GT-STAT-4 Holes of the files

- **4.1** `SetRead::hole_statistics()` counts the holes of the drill files of a Gerber set as each file has them, before
  repeats become one hole of the board (GT-DRILL-7.3). A set without a drill file has no rows, and shares without a percentage.
- **4.2** `holes::of(design)` counts from the records of a design (GT-ODB-11.5, GT-DRILL-7.4), and gives `None` without a board. For an ODB++ job
  that is all of its drill layers. An unplated hole of a pin counts as one through the board. The board of a Gerber set no longer has the repeats of a Gerber drill file, and has
  the pieces of a routed cut one by one: the note `gerber.statistics.merged-holes` says so.
- **4.3** `files` lists every drill file or drill layer in the order of reading, also one without holes. `groups` counts by
  file, diameter, plating, layers and the evidence of both. Plating and layers that nothing states are `None`; the usual value that the model holds is
  not shown.
- **4.4** A slot counts apart from round holes. The pieces of one routed cut (GT-DRILL-4.9) are one slot.
  The straight segments of one Gerber drill arc likewise count as a single slot.
- **4.5** Holes are at one place when both are round or both slots, their ends are within 3 µm in either direction, and the layers
  they go through overlap. Routed cuts of several pieces compare their ends and the box around those of all pieces.
  Holes that are each near the next are at one place, in whatever order the files have them. Blind vias that only meet at a layer are different holes.
  A hole without known layers is the only other hole at its place. Where there are several on different known layers it is
  a hole of its own, since nothing tells which it is. So is an unplated hole more than 4 µm wider than a plated one when
  the layers of either are unknown, since it may be a back drill. On a board of two copper layers every hole goes through both. A hole is compared with up to 64 different slots of about its centre and length.
- **4.6** Holes at one place contradict each other when their diameters differ by more than 4 µm, when one is plated and
  another is not, when they join different layers, or when the files close them in different ways. Unknown plating or layers, and a file that does not say how a via is
  closed, contradict nothing. `conflicts` counts the places by what differs.
- **4.7** `all` is the sum of `unique` (one for each place without a contradiction), `duplicates` (the others at those
  places) and `conflicting` (all at the other places).
- **4.8** `plating` and `span` give how many holes are stated, inferred or unknown (GT-DRILL-7.6, GT-ODB-11.6) in number and percent
  of all; `known` is stated or inferred.
- **4.9** `diameter` gives how many diameters are stated as finished, as that of the tool, or as neither.
  `finished_known` also has the holes whose tool states a finished diameter beside another one (GT-ODB-11.7). The
  diameters of Excellon and Gerber files are always unspecified (GT-DRILL-7.8).
- **4.10** Protection comes from the tools of the drill files. Marks on layers of their own (GT-LAYER-8) are not in it.
- **4.11** The notes repeat what the reader said about holes that it left out: `odb.drill.backdrill`, `gerber.drill.limit`
  and, for a Gerber drill file, `gerber.gerber.limit`.
- **4.12** The rules for one place are those of the shared statistics (PV-STAT-3.4, 13.13): 3 µm, 4 µm in diameter, and a
  back drill is a hole of its own, which contradicts nothing. That is one that the files call so, one of the
  same layers and diameter as such a one that is not known to be plated, or an unplated one more than 4 µm wider than the plated ones at its place, which
  are on other layers. A wider unplated hole on the same layers as a plated one is the same opening when no file calls
  it a back drill, and contradicts it in plating and diameter. `unique` and one hole for each of `conflicts.places` are then the
  round holes, slots and back drills of `DrillingStatistics`. The two differ by purpose where
  - files contradict each other in the layers: this report counts one place with a contradiction, and the board has a hole
    for each pair of layers, since it could have both;
  - a cut is routed in several pieces: this report counts one slot as the file has it, and the board has its pieces;
  - a Gerber drill file has a hole that an Excellon file has too: the board drops it (GT-DRILL-7.3), so it no longer links
    two holes that are each within 3 µm of it but not of each other, and a diameter up to 4 µm apart or another plating
    is no contradiction there;
  - a file calls a plated hole a back drill, which contradicts itself: this report counts it with the other back drills of
    its layers, and the board takes it as the hole that these widen.
