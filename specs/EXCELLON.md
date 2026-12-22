# Excellon drill files

Code: `src/excellon.rs`; joining several drill files, and the check against the artwork, is in
`src/lib.rs`. Entry points: `excellon::read`, `read_bytes`, `read_named`. The result is a `DrillFile`:
holes and slots, plating, layer pair, warnings.

## GT-DRILL-1 Blocks

- **1.1** One line is one block. Letters may be lower case; spaces inside a block, an `N<number>` in front
  and everything after `;` are dropped. Bytes outside ASCII are ignored.
- **1.2** `M30` or `M00`, alone or with coordinates, ends the program. Park coordinates there are no holes.
- **1.3** `M48` starts the header, `%` or `M95` ends it. A header not closed ends at the first coordinates
  or the first tool selection.
- **1.4** A program line with coordinates and a code that is not supported gives
  `gerber.drill.unsupported`. Operator messages (`M45`, `M47`, `M97`, `M98`) are ignored.

## GT-DRILL-2 Number format

- **2.1** `METRIC` and `M71` select millimetres, `INCH` and `M72` inches. The default is inches.
- **2.2** A number with a decimal point is read as written.
- **2.3** Integers use the declared digits: a pattern such as `000.000` on the unit line, a comment
  `FILE_FORMAT=<i>:<d>` or KiCad's `FORMAT={<i>:<d>/ …}`. Without one: 3.3 metric, 2.4 inch.
- **2.4** `LZ` means leading zeros are written and trailing ones may be missing, `TZ` the reverse. KiCad's
  `suppress leading zeros`, `suppress trailing zeros` and `keep zeros` say the same.
- **2.5** When the file does not declare its zeros, and writes integers: leading zeros count as written
  when some number of the program starts with 0, else as omitted. An Allegro file that declares no
  digits either uses 4.4 metric or 2.5 inch. `gerber.drill.undeclared-format` (a note) names the reading.
- **2.6** In a set, a file that declares neither digits nor zeros and whose holes lie outside the artwork
  is read again with the decimal point one or two places left or right. The reading that overlaps the
  artwork best is kept, with `gerber.drill.format-from-artwork` in place of the first note. When none
  fits, the first reading stays, with `gerber.drill.outside-artwork`. Outside means more than 5 % of the
  artwork's larger side, and at least 1 mm, beyond the outline layer's box, or beyond the box of all
  layers when the set has no outline layer. A declared format is never changed.

## GT-DRILL-3 Tools

- **3.1** `T<n>…C<d>` defines a tool with its diameter, in the unit in force; other tool words are ignored.
  After the header it also selects the tool. `T<n>` alone selects it.
- **3.2** Holes of a tool that is not defined are dropped, with `gerber.drill.undefined-tool` and their
  number.

## GT-DRILL-4 Holes, slots and routes

- **4.1** Coordinates in drill mode (`G05`, the start) give one hole. A missing X or Y keeps its value.
  `G90` and `G91` (or `ICI,OFF` and `ICI,ON`) select absolute and incremental.
- **4.2** `X…Y…G85X…Y…` gives a slot between the centres of its ends.
- **4.3** `G00` moves, `G01` gives a slot from the last point to this one, `G02` and `G03` an arc, by its
  centre (I, J from the start) or its radius (`A`, at most half a turn). `M16` and `M17` end the route.
- **4.4** An arc becomes a chain of straight slots at most 10 µm (`ARC_TOLERANCE`) from the true arc.
- **4.5** `R<n>X…Y…` repeats the last hole `n` times, each a step further. `M25`, `M01` and `M02X…Y…` repeat a
  pattern, each copy a step from the last; `M08` ends it.
- **4.6** `G93X…Y…` sets the zero that later absolute coordinates are added to.
- **4.7** Repeats that mirror or swap axes (`M70`, `M80`, `M90`), cutter compensation, canned cycles and
  text are not supported.

## GT-DRILL-5 Plating

- **5.1** The first that says so decides, per hole: the tool (a comment `TYPE=PLATED`, `TYPE=NON_PLATED`,
  `TYPE=PTH` or `TYPE=NPTH`, or `#@! TA.AperFunction,Plated|NonPlated`, before its definition), an Allegro
  tool comment, the file's `FileFunction`, the job file's, and a word of the file name (`PTH`, `plated`,
  `NPTH`, `nonplated`, `unplated`).
- **5.2** A hole nothing says anything about counts as plated on the board.

## GT-DRILL-6 Layer pair

- **6.1** `Plated,<a>,<b>,…` (or `NonPlated`, `MixedPlating`) in the `FileFunction` gives the copper layers,
  1 at the top; the job file's value is used when the file has none.
- **6.2** Without one, KiCad names give the pair (`-front-in1`, `-in1-in2`, `-in2-back`), or a name that ends
  in `-<a>-<b>`, `a` below `b`, up to 64, without leading zeros and not after a four-digit year.
- **6.3** A pair read only from numbers in a name is used when the set has that many copper layers. If not,
  the holes go through, with the note `gerber.drill.layer-pair-ignored`.
- **6.4** A pair from the top to the bottom is a through hole (`Hole::span` is `None`).

## GT-DRILL-7 On the board

- **7.1** Every hole and slot becomes a `Hole`: its centre, the tool diameter, for a slot its whole length
  and its direction, plating and span. Holes are not joined to pads or vias.
- **7.2** A Gerber file whose function is `Plated`, `NonPlated` or `MixedPlating` also gives holes: filled
  circles, and lines and arcs drawn with a round aperture. Clear and other objects stay artwork on the
  drill layer. In a `MixedPlating` file a word of the file name decides the plating (GT-DRILL-5.1), else the
  same hole in an Excellon file, else 5.2.
- **7.3** A hole in both an Excellon and a Gerber drill file (same span, same place, ends and diameter to
  the micrometre, either direction) counts once, from the Excellon file. When that file does not say
  whether it is plated, the Gerber file does; plated wins when Gerber files disagree.

## Known gaps

- Aperture functions (`TA.AperFunction`) of a Gerber drill file with the function `MixedPlating` are not read, so
  they do not tell plated holes from others.
- Depths, feeds and speeds are ignored.
