# Gerber: RS-274X and X2

Code: `src/gerber.rs`. Entry points: `gerber::read`, `gerber::read_bytes`. The result is an `Image`:
the drawn objects in file order, the file attributes, the image polarity and the warnings. How an
image becomes a board layer is in [LAYERS.md](LAYERS.md).

## GT-GERBER-1 Syntax

- **1.1** The file is read as bytes. Text between `%` signs is one block of extended commands, split
  at `*`; everything else is words ended by `*`. Line breaks may stand between words, and
  anywhere in an extended command, including between the letters of `AM`.
- **1.2** Word letters may be lower case, except in `G04`, `M00` and `M02`. Other bytes outside ASCII in a word are ignored with
  `gerber.gerber.syntax`. Attribute values are read as GT-CORE-1.9 says.
- **1.3** `M02` and `M00`, also written `M2` and `M0`, end the image; what follows is not read. `M01` does
  nothing. A file that is not empty and ends without them is read as far as it goes, with
  `gerber.gerber.no-end`: nothing else tells that it was cut short.
- **1.4** `G04` is a comment. A comment that starts with `#@!` and then `TF`, `TA`, `TO` or `TD` is
  read as that X2 command.
- **1.5** A sequence number (`N` and digits) at the start of a word is dropped, before a comment or an end
  code too, then the prefixes `G54` and `G55`. Unknown G codes are ignored.
- **1.6** An unknown extended command gives `gerber.gerber.unsupported-command` with at most 40 of its
  characters. `IN` and `LN` are accepted and ignored.
- **1.7** `FS`, `MO`, `LR` and `LS` with a value that cannot be read give `gerber.gerber.unreadable-command`.
  The number format then stays, the unit is the inch, and apertures are not rotated or scaled.

## GT-GERBER-2 Units, format and coordinates

- **2.1** `%MOMM*%` selects millimetres, `%MOIN*%` (or anything else) inches; `G70` and `G71` select
  inches and millimetres. Without any of them the unit is inch, with one note
  `gerber.gerber.undeclared-format` at the first aperture or coordinate.
- **2.2** `%FS…X<i><d>Y<i><d>*%` sets integer and decimal digits, 0 to 9 each, for X (and I) and Y
  (and J) apart. Y takes X's digits when omitted. If an axis has fewer or more than two digits,
  the entire command is ignored (1.7), including its zero suppression and distance mode.
  Without a readable `%FS` the format is 2.4, with one note `gerber.gerber.undeclared-format`
  at the first coordinate without a decimal point.
- **2.3** `L` means leading zeros omitted (the default), `T` trailing zeros omitted: short numbers are
  then filled up on the right.
- **2.4** A number with a decimal point is read as written, whatever `%FS` says.
- **2.5** `A` or `G90` selects absolute, `I` or `G91` incremental coordinates. A missing X or Y keeps
  the current position (absolute) or adds nothing (incremental).
- **2.6** A coordinate beyond 100 m is clamped with `gerber.gerber.coordinate-range`.

## GT-GERBER-3 Operations

- **3.1** `D01` draws from the current point with the selected aperture, `D02` moves, `D03` flashes.
  `D10` and above select an aperture, also for an operation in the same block. `D00` and `D04` to `D09`
  are ignored.
- **3.2** A block with coordinates and no D code repeats the last operation (`D01` at the start).
  When that is not `D01`, `gerber.gerber.modal-operation` says so.
- **3.3** `G01` draws lines, `G02` clockwise and `G03` counter-clockwise arcs. An arc block with
  neither I nor J, or with both zero, draws a line: no circle has its centre at its start.
- **3.4** A draw or flash with no aperture selected gives `gerber.gerber.no-aperture`, with an
  undefined D code `gerber.gerber.undefined-aperture`; nothing is drawn.
- **3.5** Each object takes the polarity in force: `%LPC*%` clear, `%LPD*%` dark (the default). A clear
  object is kept as a clear graphic in its place in the order; it is not cut from earlier ones.

## GT-GERBER-4 Arcs

- **4.1** `G75` (multi quadrant, the default) puts the centre at the start point plus (I, J). Equal end
  points make a full circle.
- **4.2** `G74` (single quadrant) ignores the signs of I and J and picks, of the four possible centres,
  the one with the best matching radii whose arc is at most half a turn. When none fits the draw is a
  line. Equal end points draw nothing but the aperture itself.

## GT-GERBER-5 Draws

- **5.1** A solid circular aperture gives a line or arc stroked with its diameter. A draw of no length
  gives a disc.
- **5.2** A solid rectangle along a line gives the filled convex area it covers. Along an arc, and for
  every other aperture, see [APERTURES.md](APERTURES.md), GT-APERTURE-5.
- **5.3** A zero-size aperture draws no image. Its path is kept, not stroked (`gerber::NOT_STROKED`, a
  negative width), since it may be a board profile, with one note `gerber.gerber.zero-size-draw`.

## GT-GERBER-6 Regions

- **6.1** `G36` to `G37` collects contours; `D02` ends one contour and starts the next. Every contour
  gives one filled polygon with the net and polarity in force at `G37`. Arc segments stay arcs.
- **6.2** No aperture is needed inside a region, and none is applied. A flash there is ignored with
  `gerber.gerber.region-flash`.
- **6.3** Contours are not checked for closing or for crossing themselves; a cut-in stays part of the
  contour. A region open at the end of the file, or at another `G36`, is dropped with
  `gerber.gerber.unclosed-region`. `G37` alone gives `gerber.gerber.unmatched-region-end`.

## GT-GERBER-7 Aperture transformations

- **7.1** `%LM` (`N`, `X`, `Y`, `XY`), `%LR<degrees>` and `%LS<factor>` change flashes and draws made
  after them: first mirror and scale, then rotate, about the aperture's origin.
- **7.2** The scale is clamped to ±1000 (`MAX_APERTURE_SCALE`) with `gerber.gerber.coordinate-range`. A
  negative scale mirrors both axes; widths take its size. A scale of 0 counts as unreadable (1.7).

## GT-GERBER-8 Step and repeat

- **8.1** `%SRX<n>Y<m>I<dx>J<dy>*%` repeats the objects up to the next `%SR` command `n` by `m` times,
  column by column; polarity order is kept inside each copy and copies follow each other. The end of
  the file also closes it.
- **8.2** A step and repeat opened in an aperture block ends with the block. One that crosses the edge
  of a block is not repeated and gives `gerber.gerber.step-repeat`.

## GT-GERBER-9 X2 attributes

- **9.1** `%TF.<Name>,<values>*%` is stored in `Image::file_attributes` under the name without its dot;
  a later value replaces an earlier one. All names are kept, standard or not.
- **9.2** `%TO.N,<net>*%` sets the net of the objects after it, until `%TO.N` again, `%TD.N*%` or
  `%TD*%`. An empty name and `N/C` mean no net. Only the first name of a list is used.
- **9.3** `\uXXXX` and `\UXXXXXXXX` escapes are decoded, UTF-16 pairs included. Literal and escaped control
  characters are dropped and a malformed escape stays as written. Drill plating and via protection use
  the decoded aperture function.
- **9.4** `%TO.P,<designator>,<pin>[,<name>]*%` sets `Item::pin` of the objects after it, until `%TO.P` again, `%TD.P*%`
  or `%TD*%`. `Item::function` is the `TA.AperFunction` in force where the aperture was defined, or at the end of a
  region, as written. An object of an aperture block keeps its own pin and else takes that of the flash. Other
  attributes, `.C` among them, are ignored. Drill plating and via type are GT-DRILL-7.2 and 5.3.

## GT-GERBER-10 Deprecated image commands

- **10.1** `%IPNEG*%` marks the image negative (`Image::image_negative`).
- **10.2** `%SF` scales X by its A and Y by its B value, and `%OF` moves the image by an offset. Contents of
  an aperture block are not moved.
- **10.3** `%MI`, `%IR` and `%AS` are read only to see whether they change anything; one that does
  gives `gerber.gerber.image-transform` and is ignored.

## Known gaps

- X3 component layers are not turned into components.
- `%IF` (include file), `%KO` (knockout), `%PF` and the other obsolete RS-274-D additions are not
  supported (GT-GERBER-1.6).
- Contours that cross themselves are passed on as they are.
