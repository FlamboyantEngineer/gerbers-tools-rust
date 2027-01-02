# Excellon drill files

Code: `src/excellon.rs`; joining several drill files, and the check against the artwork, is in
`src/lib.rs`. Entry points: `excellon::read`, `read_bytes`, `read_with`. The result is a `DrillFile`:
holes and slots, plating, layer pair, warnings.

## GT-DRILL-1 Blocks

- **1.1** One line is one block; it ends with LF, CR or both. Letters may be lower case; spaces inside a block, an `N<number>` in front
  and everything after `;` are dropped. Bytes outside ASCII are ignored.
- **1.2** `M30` or `M00`, alone or with coordinates, ends the program. Park coordinates there are no holes.
  A program without either is read as far as it goes, with `gerber.drill.no-end`: a cut file looks like that.
- **1.3** `M48` starts the header, `%` or `M95` ends it. A header not closed ends at the first coordinates
  or the first tool selection.
- **1.4** A program line with coordinates and a code that is not supported gives
  `gerber.drill.unsupported`. A `G` block of that kind still moves to its first position, except a dwell
  (`G04`) and `G92`. Operator messages (`M45`, `M47`, `M97`, `M98`) are ignored.

## GT-DRILL-2 Number format

- **2.1** `METRIC` and `M71` select millimetres, `INCH` and `M72` inches. The default is inches.
- **2.2** A number with a decimal point is read as written.
- **2.3** Integers use the declared digits: a pattern such as `000.000` on the unit line, a comment
  `FILE_FORMAT=<i>:<d>` or KiCad's `FORMAT={<i>:<d>/ …}`. Without one: 3.3 metric, 2.4 inch.
- **2.4** `LZ` means leading zeros are written and trailing ones may be missing, `TZ` the reverse. KiCad's
  `suppress leading zeros`, `suppress trailing zeros` and `keep zeros` say the same.
- **2.5** When the file does not declare its zeros, and writes integers: leading zeros count as written
  when an integer X or Y has at least two digits starting with 0 after an optional sign, else as
  omitted. A misplaced sign, as in `X0-1`, disqualifies that field. Pattern steps count.
  Operator messages, dwell times, `G92` presets and park coordinates do not. An Allegro file that declares no
  digits either uses 4.4 metric or 2.5 inch. `gerber.drill.undeclared-format` (a note) names the reading.
- **2.6** In a set, a file that writes integers without declaring their digits and whose holes lie outside the artwork
  is read again with the decimal point one or two places left or right. The reading that overlaps the
  artwork best is kept, with `gerber.drill.format-from-artwork` in place of the first note. When none
  fits, the first reading stays, with `gerber.drill.outside-artwork`. Outside means more than 5 % of the
  artwork's larger side, and at least 1 mm, beyond the outline layer's box, or beyond the box of all
  layers when the set has no outline layer. Declared zeros stay as declared, and get no first note. A format
  with declared digits is never changed.
  The same is done with four or more holes inside the artwork when fewer than a tenth of them are in the middle of a copper
  shape, for a reading that has at least half of them there: ten times too close to the origin is inside, too.
- **2.7** A line with a coordinate that is no number (`X1.0.5`, `X1,5`, `X` alone) is skipped, with
  `gerber.drill.bad-number`.
- **2.8** `DrillFile::format` is the unit and format its integers were read with, `None` without integers, and
  `format_assumed` tells that the file does not declare its digits or its zeros, even if every integer is zero.
  A format in `ReadOptions` is used in
  place of all that the file declares and the reader would assume, the unit too.

## GT-DRILL-3 Tools

- **3.1** `T<n>…C<d>` defines a tool with its diameter, in the unit in force; other tool words are ignored.
  After the header it also selects the tool. `T<n>` alone selects it. Coordinates behind either are drilled with
  it. A tool behind coordinates is selected for the next hole, with `gerber.drill.unsupported`. When a number
  of four digits is no tool, its first two are taken and the others are a compensation index (`T0302`).
- **3.2** Holes of a tool that is not defined are dropped, with `gerber.drill.undefined-tool` and their
  number.
- **3.3** `C0,8` is `C0.8`. A tool that drills without a diameter above 0 gives `gerber.drill.tool-diameter`; its
  holes keep the diameter 0. Holes wider than 100 mm (`MAX_DIAMETER`) are dropped with the same code: such a
  size comes from another unit or from text.
- **3.4** A tool without a definition has the diameter an Allegro comment gives it
  (`;T01 Holesize 1. = 10.000000 … MILS`, or `MM`, `INCH`).
- **3.5** `DrillFile::tools` lists the tools with a diameter once each, in the order the file names them, and each hole has
  the number of its tool. A number that is defined again has its last diameter there; the holes keep theirs.

## GT-DRILL-4 Holes, slots and routes

- **4.1** Coordinates in drill mode (`G05`, the start) give one hole. A missing X or Y keeps its value.
  `G90` and `G91` (or `ICI,OFF` and `ICI,ON`) select absolute and incremental.
- **4.2** `X…Y…G85X…Y…` gives a slot between the centres of its ends.
- **4.3** `G00` moves, `G01` gives a slot from the last point to this one, `G02` and `G03` an arc, by its
  centre (I, J from the start) or its radius (`A`, at most half a turn). `M16` and `M17` end the route. `M15`
  and one of these without a cut between them give a round hole.
- **4.4** An arc becomes a chain of straight slots at most 10 µm (`ARC_TOLERANCE`) from the true arc.
- **4.5** `R<n>X…Y…` repeats the last hole `n` times, each a step further. `M25`, `M01` and `M02X…Y…` repeat a
  pattern, each copy a step from the last; `M08` ends it. `R<n>M02X…Y…` repeats the pattern `n` times. Without
  X and Y a pattern is not repeated.
- **4.6** `G93X…Y…` sets the zero that later absolute coordinates are added to.
- **4.7** Repeats that mirror or swap axes (`M70`, `M80`, `M90`), cutter compensation (`G41`, `G42`), canned cycles
  (`G84` and `G87` behind a position too) and text are not supported. The next copy of a pattern counts from the
  one that is not drawn.
- **4.8** `G05`, `G90` and `G91` may also follow the coordinates of a block, and count for it.
- **4.9** The pieces of one cut share a number (`Drilled::route`): from `M15`, `G00` or the choice of a tool to the next of
  these, to `M16`, `M17` or `G05`. A standalone `G00` or `G05` ends the cut even without coordinates.
  Each copy of a pattern has numbers of its own. Holes and `G85` slots have none.

## GT-DRILL-5 Plating

- **5.1** The first that says so decides, per hole: the tool (a comment `TYPE=PLATED`, `TYPE=NON_PLATED`,
  `TYPE=PTH` or `TYPE=NPTH`, or `#@! TA.AperFunction,Plated|NonPlated`, before its definition), an Allegro
  tool comment, the file's `FileFunction`, the job file's, and a word of the file name (`PTH`, `plated…`,
  `NPTH…`, `nonplated…`, `unplated…`, or `non` or `not` before `PTH` or `plated…`). A name with both kinds says
  nothing.
- **5.2** A hole nothing says anything about counts as plated on the board.
- **5.3** A tool (in a Gerber drill file, an aperture) with the function `ViaDrill,<type>`, such as `Plated,PTH,ViaDrill,VII`,
  makes vias closed as that IPC-4761 type says (`Hole::protection`). A one-sided type is taken to be on the top,
  since the file does not name the side. `TD` or `TD.AperFunction` clears plating and via type for
  subsequent definitions. Deleting an unrelated attribute leaves both in force.
- **5.4** In `#@!` comments, file and aperture functions use the X2 escapes of GT-GERBER-9.3. The last
  file function before the end of the program gives the file's plating and layer pair.

## GT-DRILL-6 Layer pair

- **6.1** `Plated,<a>,<b>,…` (or `NonPlated`, `MixedPlating`) in the `FileFunction` gives the copper layers,
  1 at the top, in either order, up to 255; the job file's value is used when the file has none.
- **6.2** Without one, KiCad names give the pair (`-front-in1`, `-in1-in2`, `-in2-back`), or a name that ends
  in `-<a>-<b>`, `a` below `b`, up to 64, without leading zeros and not after a four-digit year.
- **6.3** A pair read only from numbers in a name is used when the set has that many copper layers. If not,
  the holes go through, with the note `gerber.drill.layer-pair-ignored`.
- **6.4** A pair from the top to the bottom is a through hole (`Hole::span` is `None`).

## GT-DRILL-7 On the board

- **7.1** Every hole and slot becomes a `Hole`: its centre, the tool diameter, for a slot its whole length
  and its direction, plating and span. Holes are not joined to pads or vias.
- **7.2** A Gerber file whose function is `Plated`, `NonPlated` or `MixedPlating` also gives holes: filled
  circles, flashed obrounds, and lines and arcs drawn with a round aperture. The 100 mm tool diameter
  limit also applies to lines and arcs. Wider drawings, clear objects and other shapes stay
  artwork on the drill layer, the dark ones with one `gerber.drill.unsupported` for the file. In a `MixedPlating` file,
  the aperture's `TA.AperFunction,Plated` or `TA.AperFunction,NonPlated` determines plating first,
  then the file name. Rule 7.3 applies to duplicates and 5.2 supplies the default.
- **7.3** A hole in both an Excellon and a Gerber drill file (same span, ends within 3 µm in X and in Y,
  diameter within 4 µm, either direction) counts once, from the Excellon file. When that file does not say
  whether it is plated, the Gerber file does; plated wins when Gerber files disagree. The same goes
  for its via type. Several tools at the same Excellon position and diameter share that evidence.
  A nearby position receives evidence only from Gerber holes within tolerance of that position.
- **7.4** Each hole has a `HoleRecord` in `Board::fabrication`, with its file in `source`, an index into
  `hole_sources`, the drill files in input order across both formats.
- **7.5** Its function is that of the tool or the aperture (`TA.AperFunction`): `ViaDrill`, `ComponentDrill`,
  `ComponentDrill,PressFit`, `MechanicalDrill`, `CastellatedDrill` or `BackDrill`, behind `Plated,PTH,` or alone. No
  size and no name makes a hole a via, and no file function names a microvia.
- **7.6** Its plating is `Stated` by the tool, a comment, the file function of the file or the job, or the caller;
  `Inferred` from the file name; else `Unknown`, and the hole counts as plated (5.2). Its span is `Stated` by the pair
  of the file function or the caller, `Inferred` from the file name (6.2), and `Unknown` for a hole that goes through
  because nothing says otherwise.
- **7.7** What a Gerber drill file adds to the same hole of an Excellon file (7.3) counts: its function when the
  Excellon file has none, and the better evidence when both agree.
- **7.8** The basis of the diameter is always `Unspecified`. Programs write the finished diameter by convention, but
  neither format nor a job file has a field that says so.

## Known gaps

- Depths, feeds and speeds are ignored.
