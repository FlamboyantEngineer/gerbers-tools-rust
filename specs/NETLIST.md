# IPC-D-356 netlists and nets

Code: `src/ipc356.rs` reads the records, `src/netlist.rs` gives their nets to the copper. A Gerber file
says what copper there is; the netlist says which net it is at a few points. The reader works out the
connected copper and names it.

## GT-IPC-1 Records

- **1.1** Records are lines with fixed columns, read up to `999`. `C` lines are comments. A line ends with LF,
  CR LF or CR. A file is a netlist when only `C`, `P` and numbered records come before its first test or
  conductor record, however many they are. A column is a character; a line whose fields are filled up by
  the bytes of UTF-8 is told by its blank columns.
- **1.2** `P  UNITS`: `CUST 0` or `CUST` 0.0001 inch, `CUST 1` or `SI` 0.001 mm, `CUST 2` 0.0001 inch with angles
  in radians. Without a record: inches, with a note. An unknown or a second, different value gives
  `gerber.netlist.units`; the first known one is used, and the message says which.
- **1.3** `P  NNAME<n>` gives the full name for the short one in the net field; KiCad's `NNAMEM0000` for `M0000`
  too. Other parameters are ignored.
- **1.4** `317`, `307`, `327`, `367` and their `0xx` forms are test points: net (columns 4 to 17), reference (21
  to 26), pin (28 to 31), `M` for a mid-net point (32). Then, by letter and in any column: `D` hole diameter
  with `P` or `U`, `A` access side, `X` `Y` position, a second `X` `Y` size, `R` rotation, `S` mask, and
  `L<a>L<b>` the layers of a blind or buried via. A long reference may push the rest to the right.
  A pin that fills its columns and goes on, with something other than `M`, `D` and four columns, or `A<nn>X`,
  goes on to the next blank, if the position comes after it.
- **1.5** A test point without a position is skipped with `gerber.netlist.bad-record`, as is a line that cannot
  be read and a continuation of nothing. A size without Y takes its X.
- **1.6** `378` and `078` are conductors: net, layer, width and paths. Coordinates keep the last X or Y; a space
  goes on, `*` starts a new path, also at the end of a line for the line that continues it.
- **1.7** `389` and `089` are outlines, by kind: `BOARD_EDGE`, `PANEL_EDGE`, …
- **1.8** `099` is skipped; another number gives `gerber.netlist.unknown-record`.
- **1.9** An empty net name and `N/C` mean no net.

## GT-NET-1 Which points count

- **1.1** All netlists of a set are used; more than one gives `gerber.netlist.several`.
- **1.2** Tooling holes (`367`) give no net. An unplated hole has a net when its land is larger than the hole:
  the land's own copper gets it on the access layer, with access 0 (or none) on both outer layers. The hole
  never joins layers. Without such a land it gives no net.
- **1.3** A plated hole with access 0 (or none) counts on all layers, one with a layer pair on the layers
  between. With another access it counts on the layers of the plated hole that is drilled there; without
  one, on its access layer, where 2 can mean both the second layer and the bottom unless the file also uses
  a higher number. Another point counts on its access layer, 1 at the top. Access 2 on a surface pad means the
  bottom, unless the file also uses a higher layer number within the stack.
- **1.4** A conductor without a layer is left out with `gerber.netlist.bad-record`, unless the board has one
  copper layer.

## GT-NET-2 Lining up

- **2.1** Each netlist is lined up by itself. Up to 400 points are compared with plated holes and flash
  centres, within 50 µm. When at least half match, the netlist is used as it is.
- **2.2** Otherwise a shift is looked for, also with X, Y or both mirrored. One that matches at least half the
  points, and 20 points in a hundred more than before, is used, with the note `gerber.netlist.aligned`.
  The points must agree on at least 3 different pads or holes, 4 for a mirrored netlist: one or two points fit
  somewhere on any board.
  If there is none, `gerber.netlist.misaligned` warns and the netlist is used as it is.
- **2.3** Turned or scaled netlists are not supported.

## GT-NET-3 Connected copper

- **3.1** Each positive copper layer is drawn into a grid in file order, so clear objects cut copper. Pixels
  that touch by an edge are one island.
- **3.2** The grid is 10 µm, or coarser so that the largest layer has at most 16 million pixels. Above 40 µm
  the note `gerber.netlist.coarse` says that narrow gaps may close. A layer whose objects overlap so much that
  drawing them passes the budget (`MAX_PAINT`) gets a coarser grid of its own, up to 200 µm, or is left out;
  `gerber.netlist.limit` says so.
- **3.3** Plated holes and slots join the islands at their centre, within their radius, on the layers they span.
- **3.4** Negative planes are left out: they get no nets and join nothing, with the note
  `gerber.netlist.negative-planes`.

## GT-NET-4 Naming islands

- **4.1** An island takes the net of the points on it: of the copper at the point, or the nearest within half
  the land, at least one pixel and at most 5 mm. A plated hole reaches copper within its own radius (that of
  the drilled hole when the record gives none). Half its land counts only when it is on no copper on any
  layer, and only on the first and last layer it reaches: an inner land may have been left out, and what is
  there is then another net's plane or trace. Vertices of conductor records count as
  points. So do objects with an X2 net.
- **4.2** An island with one net gives it to its objects that have none. An object cut in parts gets a net only
  when all named parts agree. A part that is on no other object, such as the inside of a clear letter, does
  not count. With a part on other copper that no point names, an area keeps its net and a line gets none. An
  X2 net is never changed. `gerber.netlist.split` reports parts that disagree (warning) or are not named (note).
- **4.3** An island with several nets gives none, with `gerber.netlist.short` and at most five examples.
- **4.4** A net on islands that nothing joins gives the note `gerber.netlist.open`, not when the board has
  negative planes.
- **4.5** Points with a net that are on no copper are counted in `gerber.netlist.unplaced`.

## GT-NET-5 Board nets

- **5.1** Every net named in a netlist is in `Board::nets`, on copper or not. Without a netlist the board has
  the X2 nets only and nothing in this file applies.

## GT-NET-6 Shortened KiCad names

- **6.1** When all X2 net names come from KiCad files, a netlist name that is a shortened form of one X2 name
  (capitals, the last 14 characters, the last 10 with `#<n>`, or the last 58) takes the full name, if the two
  share copper and neither shares copper with another candidate.

## GT-NET-7 Outline

- **7.1** When the set gives no board outline, the netlist's `BOARD_EDGE` paths are it, if they close, with the
  note `gerber.netlist.outline`. Parts that do not close are left out with a warning of the same code.

## GT-NET-8 Component pins

- **8.1** A point with a reference and a pin is a pin of a component, listed in `Board::test_points`, unless its reference is `VIA` in any
  case of letters. Its net is one of `Board::nets`, by the full name (GT-NET-6), or none.
- **8.2** A pin comes once for each of its nets, at its first point, in the order of the files.
- **8.3** Its position is moved and mirrored as GT-NET-2 lines up its netlist. Its side is the top for access 1 and the
  bottom for the last layer, or for access 2 as in GT-NET-1.3. Any other access gives no side.
- **8.4** The dark flashes and regions of the outer copper files that name a pin (GT-GERBER-9.4) give it too, first, once
  for each net, at the centre of its first object; a pin on both sides has no side. Pins of the netlist that these
  name already are left out, also when it cuts the designator to six characters and the pin to four.

## GT-NET-9 The report

- **9.1** `NetlistReport` holds all that the comparison found; the diagnostics `gerber.netlist.short`, `open`,
  `split` and `unplaced` are sentences about it, with the number (`Diagnostic::count`) and at most five examples.
  A diagnostic about shorts has the place of the first.
- **9.2** A short has one place for each of its nets, an open net one on each part of its copper: the layer and the
  position on the board of a netlist point, a conductor vertex or an object with an X2 net. Open nets are
  not looked for on a board with negative planes (GT-NET-4.4).
- **9.3** A split object is given by its index in `Board::graphics`, with the nets of its parts, and a point without
  copper by its netlist and its index there.
- **9.4** Each netlist comes with its records and its `Placement`: the mirroring, the shift and the share of the points that
  match (GT-NET-2). `Placement::apply` gives the board position of a record. Net names in the records are those of the board (GT-NET-6).
- **9.5** `NetlistReport::coverage` holds what the check leaves open: the points on copper with several nets or on several
  pieces of copper, and the nets that may be shorted or open unnoticed (GT-STAT-3.3, 3.5). `Placement::residual` is how far
  the pads and holes still are from the points, the median in X and in Y.
- **9.6** The order is by net, layer and position, the same on every read.

## Known gaps

- The board gets no components or pads from designators and pins, only its test points (GT-NET-8).
- Adjacency data (`379`) and resistance or tolerance parameters are not read.
