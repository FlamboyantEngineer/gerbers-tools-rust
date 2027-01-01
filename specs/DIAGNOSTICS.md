# Diagnostics and limits

## GT-DIAG-1 Form

- **1.1** A diagnostic has a severity, a code and a message that names the file or, for a job, the layer or
  step. Codes are `gerber.<gerber|drill|layers|netlist|write|statistics>.<name>` and `odb.<area>.<name>`; they are stable, the
  messages are not.
- **1.2** Note is `Severity::Info`: the input was read as intended, or a guess was made and named. A warning
  means something is missing or may be wrong. Errors are `odb.job.too-large`,
  `odb.job.unreadable-file` and `gerber.layers.unreadable-file`.
- **1.3** Equal messages of one file merge into one with a count. At most 8 different messages of one code are
  kept for a file; the last one counts the rest (`Warning::others`).
- **1.4** Text quoted from a file is cut at 40 characters where it can be long.
- **1.5** A diagnostic about one file has it in `Diagnostic::file`, by the name or path the caller gave. Where one line is
  to blame, `line` is that of the first occurrence, counted from 1; `count` tells how often it was found, when more
  than once. A program goes by these and the code, never by the message.
- **1.6** A diagnostic about one layer of an ODB++ job has its matrix name in `layer`. `items` has every name that the
  others are about, also those that the message leaves out: layers, steps (the one read first), symbols, designators,
  packed files or other jobs, and for a netlist the nets, or the files when there are several. An ODB++ diagnostic with
  neither is about the step, which is then the only item, or about the job.

## GT-DIAG-2 Gerber files

| Code | Severity | Meaning |
| --- | --- | --- |
| `gerber.gerber.aperture-draw` | note | A draw with an aperture other than a solid circle or rectangle, shown as the area it sweeps |
| `gerber.gerber.aperture-parameter` | warning | An aperture or block without a number it needs, or with a size that cannot be: undefined, or drawn without its hole |
| `gerber.gerber.coordinate-range` | warning | A coordinate or an aperture scale was clamped |
| `gerber.gerber.image-transform` | warning | `%MI`, `%IR` or `%AS` ignored |
| `gerber.gerber.limit` | warning | A limit below was hit |
| `gerber.gerber.macro` | warning | A macro expression too deep, an outline with too few vertices, or a primitive whose sizes cannot be |
| `gerber.gerber.modal-operation` | warning | Coordinates without an operation repeat `D02` or `D03` |
| `gerber.gerber.no-aperture` | warning | A draw before any aperture is selected |
| `gerber.gerber.region-flash` | warning | A flash inside a region ignored |
| `gerber.gerber.step-repeat` | warning | A step and repeat across a block edge not repeated |
| `gerber.gerber.syntax` | warning | Bytes outside ASCII in a command |
| `gerber.gerber.unclosed-block` | warning | An aperture block without its end dropped |
| `gerber.gerber.unclosed-region` | warning | A region without `G37` dropped |
| `gerber.gerber.undefined-aperture` | warning | A D code that is not defined |
| `gerber.gerber.unknown-macro` | warning | An aperture that names no macro |
| `gerber.gerber.unmatched-region-end` | warning | `G37` without `G36` |
| `gerber.gerber.unsupported-command` | warning | An extended command that is not known |
| `gerber.gerber.zero-size-draw` | note | Draws of a zero-size aperture kept as paths |
| `gerber.gerber.no-end` | warning | The file ends without `M02`; its end may be missing |
| `gerber.gerber.undeclared-format` | note | No unit or no number format; inches or 2.4 assumed |
| `gerber.gerber.unreadable-command` | warning | `FS`, `MO`, `LR` or `LS` with a value that cannot be read |

## GT-DIAG-3 Drill files

| Code | Severity | Meaning |
| --- | --- | --- |
| `gerber.drill.coordinate-range` | warning | A coordinate was clamped |
| `gerber.drill.format-from-artwork` | note | The decimal point was moved to fit the artwork or its pads |
| `gerber.drill.layer-pair-ignored` | note | Numbers in a name are not a layer pair of this set |
| `gerber.drill.limit` | warning | More than `MAX_HOLES` holes |
| `gerber.drill.no-tools` | warning | Holes without any tool definition |
| `gerber.drill.outside-artwork` | warning | Holes outside the artwork, and no format that fits |
| `gerber.drill.undeclared-format` | note | The number format was assumed |
| `gerber.drill.undefined-tool` | warning | Holes of an undefined tool dropped |
| `gerber.drill.unsupported` | warning | Program lines, or drawings of a Gerber drill file, that give no hole |
| `gerber.drill.bad-number` | warning | Lines with a coordinate that is no number skipped |
| `gerber.drill.no-end` | warning | A program without `M30` or `M00`; its end may be missing |
| `gerber.drill.tool-diameter` | warning | A tool that drills without a diameter, or wider than 100 mm |

## GT-DIAG-4 Layers and sets

| Code | Severity | Meaning |
| --- | --- | --- |
| `gerber.layers.duplicate-layer` | warning | Two files draw one layer |
| `gerber.layers.edge-plating` | note | The edge of the board is plated, and no file says which edges |
| `gerber.layers.land-limit` | note | More lands than the limit; the rest have no records |
| `gerber.layers.layer-order` | warning | The order of the inner layers is a guess |
| `gerber.layers.missing-file` | warning | A file that a job file lists is not among the files, or may not be followed |
| `gerber.layers.negative-image` | warning | A negative image drawn as positive |
| `gerber.layers.no-hole-to-protect` | warning | Marks of filled, capped, plugged or covered vias at no plated hole |
| `gerber.layers.open-outline` | warning | The board outline does not close |
| `gerber.layers.outline-from-mechanical` | note | The outline comes from mechanical layer 1 |
| `gerber.layers.positive-mask` | warning | A mask that shows the material drawn as openings |
| `gerber.layers.stackup-mismatch` | note | The stack-up of the job file has another number of copper layers than the set; left out |
| `gerber.layers.unidentified` | note | Artwork of an unknown layer kept on a user layer |
| `gerber.layers.unmapped-function` | note | Artwork whose file function has no layer in the model kept on a user layer |
| `gerber.layers.unknown-file` | note | A file that is none of the formats, or a job file outside a group, left out |
| `gerber.layers.unreadable-file` | error | A file of a group that is missing or cannot be read left out |
| `gerber.layers.flat-outline` | warning | Closed drawings of the profile without an area left out |
| `gerber.statistics.merged-holes` | note | In the notes of the hole statistics of a design: its holes were merged (GT-STAT-4.2) |

## GT-DIAG-5 Netlists

| Code | Severity | Meaning |
| --- | --- | --- |
| `gerber.netlist.aligned` | note | The netlist was moved or mirrored to fit the artwork |
| `gerber.netlist.bad-record` | warning | A line or test record that cannot be read, or a conductor without a layer |
| `gerber.netlist.coarse` | note | Copper is compared on a grid coarser than 40 µm |
| `gerber.netlist.limit` | note or warning | Too many points away from copper to look around each, or a layer compared on a coarser grid (note); copper left without nets (warning) |
| `gerber.netlist.misaligned` | warning | Fewer than half the points match the artwork |
| `gerber.netlist.negative-planes` | note | Negative planes get no nets |
| `gerber.netlist.open` | note | Nets on copper that nothing joins |
| `gerber.netlist.outline` | note or warning | The outline comes from `BOARD_EDGE` (note), or parts of it do not close |
| `gerber.netlist.several` | warning | More than one netlist |
| `gerber.netlist.short` | warning | Copper that touches several nets |
| `gerber.netlist.units` | note or warning | No units (note), or unknown or contradicting ones |
| `gerber.netlist.unknown-record` | warning | A record kind that is not read |
| `gerber.netlist.unplaced` | warning | Points that are on no copper |
| `gerber.netlist.split` | note or warning | Objects cut into parts, some not named (note) or on different nets |

## GT-DIAG-6 ODB++ jobs

| Code | Severity | Meaning |
| --- | --- | --- |
| `odb.components.frame` | warning | Pins of a bottom part fit its package in neither view |
| `odb.components.mirror` | warning | A mirrored part on the top placed unmirrored |
| `odb.components.record` | warning | A component without a position left out |
| `odb.drill.backdrill` | note | A backdrill layer left out |
| `odb.drill.symbol` | warning | A drill feature whose symbol is neither round nor square |
| `odb.drill.unsupported` | warning | Drill arcs, surfaces or text left out |
| `odb.eda.missing` | warning | No `eda/data`: no nets and no pads |
| `odb.features.bad-record` | warning | A feature that cannot be read |
| `odb.features.barcode` | warning | Barcodes not drawn |
| `odb.features.line-symbol` | warning | A line or arc whose symbol is not round or square |
| `odb.features.resized` | warning | A resized symbol drawn at its own size |
| `odb.features.symbol-index` | warning | A pad whose symbol number is not defined |
| `odb.features.unclosed-surface` | warning | A surface without `SE` |
| `odb.features.unknown-record` | warning | A record that is no feature |
| `odb.job.damaged-file` | warning | A compressed file that cannot be unpacked |
| `odb.job.panel` | note | A panel step; its copies are not read |
| `odb.job.several` | warning | Other jobs beside the one read |
| `odb.job.step` | note | Which of several steps was read |
| `odb.job.too-large` | error | The compressed files, or the records of all files, pass their limit |
| `odb.layers.misc` | note | Rows outside the board context not read |
| `odb.layers.negative-plane-net` | note | Negative planes for which `eda/data` names no net or several |
| `odb.layers.negative-order` | note | Copper after a negative feature kept as graphics |
| `odb.netlist.aligned` | note | The netlist of the step was moved or mirrored to fit the lands |
| `odb.netlist.bad-record` | warning | A record of the netlist of a job that cannot be read, or that names no net |
| `odb.netlist.misaligned` | warning | Fewer than half the points of the netlist of the step match a land |
| `odb.profile.empty` | warning | A profile without an outline |
| `odb.profile.missing` | warning | No profile |
| `odb.symbols.recursive` | warning | A symbol that holds itself or nests too deep |
| `odb.symbols.too-large` | warning | A symbol, or all placed ones with the package outlines, past a limit |
| `odb.symbols.unknown` | warning | Symbols that are not known |
| `odb.vias.no-hole-to-protect` | warning | Marks of filled, capped, plugged or covered vias at no plated hole |
| `odb.vias.shape` | warning | Via lands that are not round drawn as circles |
| `odb.stackup.copper-weight` | note | A metric copper weight that can be ounces or micrometres |
| `odb.stackup.partial` | note | Copper layers that touch: the stack-up is left out |
| `odb.drill.span` | warning | A drill layer whose ends name no copper, read as through |
| `odb.eda.reference` | warning | References of `eda/data` to what does not exist, or to a feature of another net |
| `odb.features.negative-text` | warning | Negative text not drawn |
| `odb.job.unreadable-file` | error | A file of an unpacked job that is missing or cannot be read |
| `odb.job.too-much-work` | warning | Matching by place past its limit; the rest stays unmatched |
| `odb.layers.missing` | warning or note | A copper row (warning), or a mask or drill row, without a features file |
| `odb.layers.negative-land` | warning | Lands cut by a negative feature but drawn whole |
| `odb.vias.slot` | note | Slots of vias read as slots without a net |

## GT-DIAG-7 Written files

| Code | Severity | Meaning |
| --- | --- | --- |
| `gerber.write.dashed-line` | warning | Dashed or dotted lines written as continuous ones |
| `gerber.write.line-ending` | warning | Lines written without the figures at their ends |
| `gerber.write.unchecked-holes` | warning | Areas too complex to find out whether their holes overlap |
| `gerber.write.text` | warning | Texts left out |
| `gerber.write.unfilled-zone` | warning | Zones without a stored fill left out |

## GT-DIAG-8 Statistics

These are in the notes of the statistics, not in `Design::diagnostics`. All are notes, for ODB++ jobs too.

| Code | Severity | Meaning |
| --- | --- | --- |
| `gerber.statistics.copper-not-followed` | note | The netlist of an ODB++ job is compared with lands only, not searched for shorts and open nets |
| `gerber.statistics.layer-count` | note | No file declares the number of copper layers |
| `gerber.statistics.no-netlist` | note | There is no reference netlist |
| `gerber.statistics.no-profile` | note | No contour of a profile closes, so there is no measured size |
| `gerber.statistics.no-size` | note | The files do not state the size of the board |
| `gerber.statistics.no-stackup` | note | The files declare no stack-up |
| `gerber.statistics.no-pins` | note | The netlist of an ODB++ job names no component pins |
| `gerber.statistics.old-report` | note | A stored netlist report does not hold what was left open |
| `gerber.statistics.partial-layer` | note | Objects may be missing on a layer, so its area is that of the others |
| `gerber.statistics.plane-nets` | note | Only some areas of a negative plane have a net |
| `gerber.statistics.profile-too-large` | note | The profile has too many edges to look for crossings |
| `gerber.statistics.unchecked-opens` | note | Nets that may be open unnoticed |
| `gerber.statistics.unchecked-shorts` | note | Nets that may be in a short unnoticed |
| `gerber.statistics.unbounded-layers` | note | There is no profile, so no layer has a known area inside it |
| `gerber.statistics.unmeasured-layer` | note | Whether a layer has an area inside the profile is not known |

## GT-LIMIT-1 Limits

A small file can ask for a lot of work (repeats, nested blocks, macros), so every expansion is bounded.
Past a limit the rest is left out, or drawn more simply, as the requirement of its area says, with one
diagnostic; an archive is refused.

| Limit | Value | Constant |
| --- | --- | --- |
| Coordinates | ±100 m | `COORD_LIMIT` |
| Objects of one image, copies counted | 2 000 000 | `gerber::MAX_ITEMS` |
| Objects and segments of one image | 20 000 000 | `gerber::MAX_SEGMENTS` |
| Pieces and segments of all macro apertures of one image | 2 000 000 | `MAX_MACRO_SEGMENTS` |
| Depth of a macro expression | 64 | `MAX_EXPRESSION_DEPTH` |
| Depth of aperture blocks | 32 | `MAX_BLOCK_DEPTH` |
| Aperture scale | ±1000 | `MAX_APERTURE_SCALE` |
| Vertices combined for exposure, per image or job | 50 000 000 | `Budget::MAX_VERTICES` |
| Points swept for convex apertures, per image | 20 000 000 | `MAX_CONVEX_SWEEP_POINTS` |
| Edges swept for other apertures, times the points of the path, per image | 200 000 | `MAX_SWEEP_EDGES` |
| Holes and slot pieces of one drill file | 1 000 000 | `excellon::MAX_HOLES` |
| Netlist grid, pixels per layer | 16 000 000 | `MAX_PIXELS` |
| Search around a netlist point | 5 mm | `MAX_SEARCH` |
| Pixels searched per layer | 200 000 000 | `MAX_SEARCH_PIXELS` |
| Bytes of an archive, and of a job's packed files | 1 GiB each | `odb::archive::MAX_UNPACKED` |
| Files of an archive | 500 000 | `odb::archive::MAX_ENTRIES` |
| Bytes of a long name or pax header of a tar | 1 MiB | `MAX_NAME_RECORD` |
| Bytes of a gzip stream held to look for a job | 64 KiB | `WINDOW` |
| Depth of ODB++ symbols | 8 | `MAX_SYMBOL_DEPTH` |
| Pieces and segments of one ODB++ symbol | 100 000 | `MAX_SYMBOL_SEGMENTS` |
| Pieces and segments of all placed ODB++ user symbols and package outlines | 5 000 000 | `MAX_PLACED_SEGMENTS` |
| Different messages of one code and file | 8 | `MAX_VARIANTS` |
| Bytes of macro statements evaluated for one image | 50 000 000 | `MAX_MACRO_BYTES` |
| Vertices of one boolean operation | 2 000 000 | `MAX_HELD_VERTICES` |
| Points where edges meet, in one boolean operation | 1 000 000 | `MAX_CROSSINGS_AT_ONCE` |
| The same, per image (exposure and draws apart) or job | 4 000 000 | `Budget::MAX_CROSSINGS` |
| Pairs of edges looked at to find them, per image (apart) or job | 400 000 000 | `Budget::MAX_PAIRS` |
| Work on the apertures of the images of a set (macros, exposure, sweeps) | 4 times that of one image | `SET_FILES` |
| Pixels painted for the netlist, all layers of a set | 4 000 000 000 | `MAX_PAINT` |
| Grid of a layer over that budget | 200 µm | `MAX_RAISED_PITCH` |
| Parts of copper objects on islands, per set | 10 000 000 | `MAX_PARTS` |
| Artwork positions tried for the shift of a netlist | 50 000 | `MAX_ANCHORS` |
| Records of an ODB++ job's text files | 10 000 000 | `MAX_RECORDS` |
| Comparisons to match holes, lands and clearances of an ODB++ job | 500 000 000 | `MAX_WORK` |
| Vertices combined to cut the lands of an ODB++ job | 50 000 000 | `Budget::MAX_VERTICES` |
| Pairs of edges compared to find crossings in a profile | 20 000 000 | `MAX_PAIRS` |
| Tool diameter | 100 mm | `MAX_DIAMETER` |
| Holes and slot pieces of the drill files of a set | 2 000 000 | `MAX_SET_HOLES` |
| Land records of a set | 500 000 | `MAX_LANDS` |
| Objects of the images of a set | 4 000 000, and one for 3 bytes of its files | `MAX_SET_ITEMS` |
| Objects and segments of the images of a set | 20 000 000, and one for 3 bytes of its files | `MAX_SET_SEGMENTS` |

- **1.1** `MAX_ITEMS`, `MAX_SEGMENTS`, `MAX_HOLES`, `MAX_UNPACKED` and `MAX_ENTRIES` are public. For an ODB++ job
  the caller can set the bytes, files and records (`odb::Limits`, in `odb::Options`); the constants are its defaults.
  For a set of files `Limits`, in `SetOptions`, lowers the objects, segments and holes of the set and, by `work`, the
  budgets for exposure, sweeps, macros and netlist painting. A value above the default counts as the default. No other
  limit can be changed.
- **1.2** A set has limits of its own, because each of its files can stay within those of one file. The bytes count
  so that a set without repeats is never cut. Files past the limit keep their layer, with `gerber.gerber.limit` or
  `gerber.drill.limit`. A file is read only up to what the files before it left.
- **1.3** The limits on aperture geometry are asked before the work is done: vertices before a curve is
  flattened, macro statements before they are evaluated, crossings before areas are combined.
- **1.4** A record of an ODB++ job is a line, an attribute of a feature or a layer name of `eda/data`. A line, arc, pad,
  text or barcode counts for two and a component for three, since they take more memory; a name or text of 200
  bytes or more counts again each time it is copied. A job at this limit takes up to about 4 GB of memory.
