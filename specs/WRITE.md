# Writing Gerber and Excellon

Code: `src/write.rs`, `src/write/`. Entry points: `write::layer` for a layer as Gerber, `write::drill_sets` and
`write::drill` for the holes as Excellon. Each file is a `Written`: the text, the number of objects in it and
diagnostics. IPC-D-356, ODB++ and job files are not written.

## GT-WRITE-1 What is written

- **1.1** `layer` writes one layer of a `Board`, wherever the board comes from: copper, solder mask, solder paste,
  silkscreen, outline or any other. A program with shapes of its own puts them into an empty board as graphics.
- **1.2** A whole board is one call for each layer and one for each of its drill sets. The caller names the files.
- **1.3** A file read back by this crate shows the same areas: exact where the shapes and the digits allow, else
  within 1 µm for curves turned into lines, and half a step of the coordinates.
- **1.4** The unit, the integer digits (1 to 6) and the decimal digits (3 to 6) are the caller's; 4.6 in millimetres is
  the default. A coordinate that the digits do not hold is an error (`WriteError::OutOfRange`), and so are other
  digits (`WriteError::Digits`). Sizes of apertures and tools are exact to a nanometre in either unit.
- **1.5** Pads count with their shape on that layer: layer overrides, the mask geometry and margin, and the paste
  margins of the model. Vias have their land on copper, and their opening on the mask of a side that they reach.

## GT-WRITE-2 The Gerber file

- **2.1** The file is ASCII with LF line ends and ends with `M02`. The same input gives the same bytes. An aperture is
  defined once for each function it has.
- **2.2** `FileFunction` follows from the layer: `Copper,L<n>,Top|Inr|Bot`, `Soldermask`, `Legend`, `Paste`, `Glue` and
  `AssemblyDrawing` with the side, `Profile,NP` (`P` when the board has plated edges or its build options say so), `Drillmap`, and
  `OtherDrawing,<name of the layer>` for courtyards, mechanical, user and keep-out layers. The caller can give another
  one, and a mechanical, user, courtyard or keep-out layer with a function of the format in `LayerInfo::function`, such as
  `Vcut,Top`, has that. `FilePolarity` is `Negative` for a solder mask, which is drawn as its openings, and for a negative plane.
- **2.3** `GenerationSoftware` and `CreationDate` are written when the caller gives them. Nothing reads a clock.
- **2.4** Objects on copper have the net (`TO.N`), pads the part and pad number (`TO.P`); other objects of a part have
  its designator on every layer (`TO.C`). Characters with a meaning in the format, control characters and all
  outside ASCII are `\uXXXX` or `\UXXXXXXXX`.
- **2.5** Apertures on copper have an `AperFunction`: `Conductor` for tracks, `ViaPad`, and for pads by their kind
  `ComponentPad`, `SMDPad,CuDef` (`SMDef` with a negative mask margin), `WasherPad` or `ConnectorPad`. That of the
  outline is `Profile`. Graphics have none: the board does not say what they are.

## GT-WRITE-3 Pads and planes

- **3.1** A pad is one flash. Circles, rectangles and obrounds along the axes use the standard apertures, whatever the
  board calls the shape. Filled graphics and zones of these shapes are flashes too.
- **3.2** Any other pad is a macro at the position of the pad: outlines with their holes, and discs for round corners.
  Several areas are joined first when one of them has a hole. Macros have no variables.
- **3.3** A pad with an outline of more than 5000 corners is a region for each of its areas.
- **3.4** A negative plane is written as an inverted picture when nothing but tracks and graphics make it, as in a
  board read from Gerber. With zones on it, or with drilled pads or vias through it, it is refused
  (`WriteError::NegativePlane`): the caller gives its copper as filled zones and takes the layer out of
  `negative_planes`.

## GT-WRITE-4 Order, areas and lines

- **4.1** The order is zones, tracks, graphics, pads, vias, each in the order of the board. A clear graphic is written
  with clear polarity in its place, so it cuts what was drawn before it and nothing later.
- **4.2** A filled area is a region. Its holes are joined to the outline by horizontal cut-ins, not cut with clear
  polarity, which would also erase what lies in the hole. Where holes overlap or cross the outline, each place is cut
  once: the areas that are left are written with lines in place of their curves. An area too complex for that (see the
  limits of one boolean operation) is written as if its holes were apart, with `gerber.write.unchecked-holes`.
- **4.3** Arcs stay arcs, in regions and in strokes. An arc whose centre the digits do not hold is a chain of lines.
- **4.4** Lines, arcs and the edges of closed shapes are drawn with a round aperture. Bézier curves and ellipses are
  chains of lines.
- **4.5** The outline layer is drawn from the outlines and cut-outs of the board. Only a board without them uses the
  graphics of the layer.

## GT-WRITE-5 The Excellon file

- **5.1** `drill_sets` lists the files a board needs: one for each plating and pair of copper layers. The holes are
  those of pads, vias and `Board::holes`; those of pads go through the board. Holes without a size are none.
- **5.2** Coordinates have a decimal point and the decimal digits of the format. The unit is `METRIC` or `INCH`.
- **5.3** Tools are ordered by diameter, their holes by position. The `FileFunction` names plating, layers and `PTH`,
  `NPTH`, `Blind` or `Buried`; an `AperFunction` names what a tool drills, with the IPC-4761 type of closed vias.
- **5.4** Slots are routed between the centres of their ends (`G00`, `M15`, `G01`, `M16`).
- **5.5** Two holes with the same place, slot and diameter are drilled once.

## GT-WRITE-6 What is left out

- **6.1** A line without a width has that of `Options::hairline`, 0.1 mm if nothing else is asked for; the outline too.
  A filled shape without one has no line around it. A negative width draws no line.
- **6.2** Visible texts are left out with `gerber.write.text`: the crate has no font. The caller turns them into
  graphics. Zones without a stored fill are left out with `gerber.write.unfilled-zone`. Dashed lines become continuous
  (`gerber.write.dashed-line`), and figures at the ends of lines are missing (`gerber.write.line-ending`).
- **6.3** Each of these is one warning for the layer with the number in `count`. Keep-outs are no artwork and are left
  out without a note, but for those on the layer `KeepOut`.
