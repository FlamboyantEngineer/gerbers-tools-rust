# Apertures

Code: `src/aperture.rs` (shapes, macros, exposure) and `src/gerber.rs` (definition, placing, sweeps).

## GT-APERTURE-1 Definition

- **1.1** `%ADD<n><template>,<modifiers>*%` defines aperture `n`. Modifiers are numbers separated by
  `X`, in file units. Defining a number again replaces the aperture for later objects only.
- **1.2** `C` needs a diameter, `R` and `O` a width and a height, `P` an outer diameter and a number of
  vertices. A missing or unreadable modifier gives `gerber.gerber.aperture-parameter`, and the number
  is left undefined, even when it was defined before. So does a negative size. A definition or a block
  (`%AB`) whose D number cannot be read gives the same warning and is dropped, a block with its content.
- **1.3** Empty optional modifiers read as 0, and trailing `X` signs are dropped.
- **1.4** A template that is no standard letter names a macro. An unknown name gives
  `gerber.gerber.unknown-macro`. A macro must be defined before it is used.

## GT-APERTURE-2 Standard shapes

- **2.1** `C` is a disc, `R` a rectangle, `O` a stadium with half-circle ends (a disc when both sides are
  equal), `P` a regular polygon of 3 to 12 vertices (clamped), the first at the rotation angle from +X.
- **2.2** One further modifier is a round hole, two are the width and height of a rectangular hole (an
  old form). Copper under a hole is not erased: the shape has the hole. A hole that reaches past the
  aperture only cuts what the aperture has, and one of negative size is no hole, both with
  `gerber.gerber.aperture-parameter`.

## GT-APERTURE-3 Macros

- **3.1** `%AM<name>*…%` stores the statements. They are evaluated at each `%AD` that uses the macro,
  with `$1`, `$2`, … set to the modifiers. Variables without a value are 0.
- **3.2** Expressions have numbers, `$n`, `+`, `-`, `x` or `X`, `/`, signs and parentheses, `x` and `/`
  before `+` and `-`. A result that is not finite is 0. Up to 64 nested signs or parentheses are
  accepted. More than 64 nested levels
  (`MAX_EXPRESSION_DEPTH`) read as 0 with `gerber.gerber.macro`.
- **3.3** `$n=<expression>` sets a variable for the statements after it.
- **3.4** Primitives: 0 comment, 1 circle, 2 and 20 vector line, 21 centre line, 22 lower-left line,
  4 outline, 5 polygon (3 to 12 vertices), 6 moiré (at most 32 rings), 7 thermal. Others are ignored
  without a note.
- **3.5** The rotation of every primitive turns it about the macro's origin, not about its own centre.
- **3.6** An outline that declares more vertices than it gives uses those it has, with
  `gerber.gerber.macro`; one with fewer than two after its start is left out. A missing rotation is 0: the
  coordinates come in pairs, so an odd one after them is the rotation. A vector line of no length
  is left out. A circle of negative diameter, and a thermal whose inner diameter is not smaller than the
  outer one, are left out with `gerber.gerber.macro`.
- **3.7** Thermals are drawn as polygons within half the model tolerance (5 µm) of the true arcs.

## GT-APERTURE-4 Exposure and flashes

- **4.1** Exposure off removes only what the same aperture drew before it. It never erases other
  objects of the image: the hole shows what lies below.
- **4.2** The dark parts of one aperture are merged, so a flash gives one graphic for each separate area.
  Curves of merged parts are flattened within 1 µm. An aperture with a single dark part keeps its exact
  shape (a disc stays a disc). An outline that crosses itself is dark in all its lobes: dark parts never
  cancel each other.
- **4.3** `%ABD<n>*%` to `%AB*%` defines a block aperture. A flash places a copy of every object, mirrored,
  rotated and scaled; a clear flash inverts the polarity of the objects. Objects without a net of their
  own take the net of the flash.
- **4.4** Blocks nest up to 32 deep (`MAX_BLOCK_DEPTH`). Deeper ones are drawn into the block around them
  with `gerber.gerber.limit`. A block open at the end of the file is dropped with
  `gerber.gerber.unclosed-block`.

## GT-APERTURE-5 Draws with other apertures

The specification allows draws only with solid circles (and, in old files, rectangles). Files with
others are shown as the area the aperture covers, with one note `gerber.gerber.aperture-draw`.

- **5.1** This holds for obrounds, polygons, macros, blocks, any aperture with a hole, and rectangles along
  arcs.
- **5.2** A disc of the aperture becomes a stroke as wide as the disc. The other parts give filled
  polygons, their curves flattened within 1 µm (`SWEEP_TOLERANCE`).
- **5.3** The first body of a draw keeps the drawn centre line in `Item::path`, from which a board profile
  is built.
- **5.4** A draw of no length is a flash.
- **5.5** Past the sweep budgets ([DIAGNOSTICS.md](DIAGNOSTICS.md)), or when the parts of one draw meet in too
  many points, the merged parts of the aperture are not combined along the draw: non-convex ones are
  shown at its two ends only, and convex ones sweep straight from end to end, each as an object of its
  own, with `gerber.gerber.limit`.
