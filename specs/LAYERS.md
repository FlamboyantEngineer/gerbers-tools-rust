# Files, layers and the board of a set

Code: `src/layers.rs` (identification) and `src/lib.rs` (`read_set`, `read_file`). What a caller can say about a file
comes before all this ([SETS.md](SETS.md)). Drill holes are in
[EXCELLON.md](EXCELLON.md), nets in [NETLIST.md](NETLIST.md).

## GT-LAYER-1 What a file is

`layers::identify` decides from the contents, in this order:

- **1.1** An IPC-D-356 netlist: only `C` and `P` records and three-digit record numbers, however many, up to
  its first test or conductor record. A file without such a record is none.
- **1.2** A drill file: the first line that is neither empty nor a comment is `M48`.
- **1.3** Gerber: `%FS` anywhere, or in the first 4096 bytes `%MO`, or `G04` and `D0`, or a format or unit command
  inside a `%…%` block of several commands (`%INTOP*FSLAX24Y24*MOMM*%`).
- **1.4** A drill file: in the first 4096 bytes a tool definition (`T<n>` and `C<d>`, and nothing but letters with
  numbers in the line), or `METRIC` or `INCH`, alone or with zeros and digits after a comma, beside another drill
  block. Also a file of nothing but the blocks of a drill program up to the first with X and Y, which comes after
  a tool selection, `M71` or `M72`. A parts list or prose is none of these.
- **1.5** Anything else is `Unknown`; in a set it is left out with the note `gerber.layers.unknown-file`. So is
  a job file, which only a group reads (GT-GROUP-4.1); the message says so.
- **1.6** Extensions alone never decide what a file is. `is_gerber_extension`, `is_drill_extension`,
  `is_netlist_extension` and `is_job_extension` help a program choose files to load; `txt` counts as a drill
  extension.
- **1.7** `role_of_name` puts them together, with the names of archives and of an ODB++ matrix (GT-ODB-1), and tells
  what a file is for from its path. It says nothing of a `txt` file: only the artwork beside it tells
  (GT-GROUP-1.2).

## GT-LAYER-2 Layer from the file function

- **2.1** The first of these that names a layer decides: the file's own `TF.FileFunction` (also as a
  `G04 #@!` comment), the job file's `FileFunction`, the file name.
- **2.2** The values are, in any case of letters:

| File function | Model layer |
| --- | --- |
| `Copper,L<n>,Top` / `Bot` | top / bottom copper |
| `Copper,L<n>,Inr` | `Copper(n - 1)` |
| `Soldermask` | solder mask of the side |
| `Legend` | silkscreen of the side |
| `Paste`, `Solderpaste` | solder paste of the side |
| `Glue` | adhesive of the side |
| `AssemblyDrawing`, `Component` | fabrication drawing of the side |
| `Profile` | board outline |
| `Keep-out`, `Keepout` | keep-out |
| `Plated`, `NonPlated`, `MixedPlating`, `Drillmap` | drill |

- **2.3** The side is `Top`, `Bot` or `Bottom` in any field; without one, the top.
- **2.4** Other functions (`Vcut`, `Rout`, `Viafill`, `Other`, …) name no layer. Unless the file name does, the file
  goes on a user layer with the note `gerber.layers.unmapped-function`, which names the function. Those of closed vias (GT-LAYER-8) get a user
  layer of their own without a note. `LayerInfo::function` of the board has the function as it was read.

## GT-LAYER-3 Layer from the file name

Folders and case do not matter. The first rule that fits decides.

- **3.1** Altium's descriptive names with the extension `gbr`: `_Copper_Signal_<Top|Bot|n>`, `_Profile`, and
  `_Legend`, `_Paste` or `_Soldermask` with `_Top` or `_Bot`, a number after it or not.
- **3.2** KiCad's last two name parts (separated by `-`, `_`, `.` or a space): `F` or `B` with `Cu`, `Mask`,
  `Silk`, `SilkS`,
  `Silkscreen`, `Paste`, `Fab`, `CrtYd`, `Courtyard`, `Adhes` or `Adhesive`; `In<n>_Cu`;
  `Edge_Cuts`; `drl_map`; `Margin` (mechanical 0); the drawing, comment and eco layers (user 0 to 3);
  `User_<n>` (mechanical `n`).
- **3.3** A last name part `outline` or `profile` is the board outline. This rule, and `Margin` and the user layers
  of 3.2, do not count when the extension names a copper, mask, silkscreen, paste, adhesive or fabrication layer
  (3.4): then they belong to the project name (`low-margin.GTL`).
- **3.4** Extensions:

| Extension | Model layer |
| --- | --- |
| `gtl` `cmp` `top` / `gbl` `sol` `bot` | copper |
| `g<n>` / `gp<n>` | inner copper `n` / inner plane `n` (negative), 1 to 253 |
| `gts` `stc` `smt` / `gbs` `sts` `smb` | solder mask |
| `gto` `plc` `sst` / `gbo` `pls` `ssb` | silkscreen |
| `gtp` `crc` `spt` / `gbp` `crs` `spb` | solder paste |
| `gta` / `gba` | adhesive |
| `ast` / `asb` | fabrication drawing |
| `gko` `gml` `gm` `dim` | board outline |
| `gm<n>` | mechanical `n` |
| `gd<n>` `gg<n>` | drill drawing and guide |

- **3.5** Names of one to three words, which count joined (`solder_mask_top`): `top`, `bottom` or `bot` with nothing, `copper`, `layer`, `mask`,
  `soldermask`, `silk`, `silkscreen`, `legend`, `overlay`, `paste` or `solderpaste`, in either order; and
  `BoardOutline`. A board name may stand before them (`amp_copper_top`), but not before a side alone: `my_board_top`
  can be the name of a board.
- **3.6** Artwork without a file function that no rule names is kept on a user layer of its own, from number 4 on, with the note
  `gerber.layers.unidentified`.

## GT-LAYER-4 Graphics

- **4.1** Every object of an image becomes one `Graphic` on the layer, in file order: strokes keep their
  width, flashes and regions are filled, clear objects have `clear` set. There are no pads, tracks,
  vias, zones or components: only X2 files say which object is one, and they do not say its layers. Pins named by
  X2 files are test points (GT-NET-8.4).
- **4.2** `Board::layers` lists each layer once, in the order of the files, named after the first file
  that draws it. Two files on one layer are both drawn, with `gerber.layers.duplicate-layer` (not for
  drill layers).

## GT-LAYER-5 Copper stack

- **5.1** The number of copper layers is the largest of: the layers seen (an inner layer `n` needs
  `n + 2`, bottom copper 2, top copper 1), the level `L<n>` of a bottom copper file, the job file's
  `LayerNumber`, and the pairs of drill files (not those of GT-DRILL-6.3).
- **5.2** Inner files that share a number (`.G1` and `.GP1`) are numbered again, signals first, then
  planes, with `gerber.layers.layer-order`: the files do not hold the true order.
- **5.3** The thickness is the job file's, else 1.6 mm (GT-SET-3.2). The stack-up is the job's `MaterialStackup` when it
  has as many copper layers as the board, else it is left out with the note `gerber.layers.stackup-mismatch`. Its rows
  `Copper`, `Dielectric`, `SolderMask`, `Legend` and `SolderPaste` give the thickness, name, material, permittivity,
  loss tangent and colour (`R<n>G<n>B<n>`, `#rrggbb` or the name of a usual ink); others are skipped. The first mask
  and legend with a colour give those of the board.

## GT-LAYER-6 Polarity

- **6.1** A copper layer is negative when its image is (`%IPNEG*%`), its `FilePolarity` (or the job
  file's) is `Negative`, or, without a `FilePolarity`, its extension is `gp<n>`. It is listed in
  `Board::negative_planes`; its graphics stay what the file draws, the parts without copper.
- **6.2** A solder mask image shows the openings. One marked `Positive` shows the mask and is drawn as if it
  were the openings, with `gerber.layers.positive-mask`.
- **6.3** Any other negative image is drawn as positive, with `gerber.layers.negative-image`.

## GT-LAYER-7 Board outline

- **7.1** The dark strokes, regions and drawn centre lines of the outline layer are joined at end points
  up to 10 µm apart into closed contours; nested ones are cut-outs. Flashes take no part. The drawings
  also stay graphics of the layer. Boards of a panel that touch are outlines of their own when each is drawn
  whole. Closed drawings without an area are left out, with `gerber.layers.flat-outline`.
- **7.2** When the outline layer has nothing to join, mechanical layer 1 is used if it closes, with the note
  `gerber.layers.outline-from-mechanical`; then a netlist's `BOARD_EDGE` (GT-NET-7).
- **7.3** Strokes that do not close give `gerber.layers.open-outline`. If a closed contour covers the whole
  drawing, or they cover at least half its box together, the closed contours are the outline. If not, the box of the drawing
  is the outline and the closed contours are cut-outs. A box without an area is no outline: 7.2 goes on.

## GT-LAYER-8 Closed vias

- **8.1** A file whose function is `Viafill`, or KiCad's `Other,Filling`, `Other,Capping`, `Other,Plugging-Front|Back`
  or `Other,Covering-Front|Back`, marks the vias that are filled, capped, plugged or covered. Each plated hole
  within 3 µm in X and in Y of the centre of one of its dark filled objects gets that in `Hole::protection`.
- **8.2** `Other,Tenting-Front|Back` changes nothing: the solder mask shows it.
- **8.3** A layer pair in the name of a filling or capping file (`-filling-front-in1`, GT-DRILL-6.2) limits it to the
  holes with that span. A mark on one side counts only for holes that reach the side.
- **8.4** Marks at no such hole give one `gerber.layers.no-hole-to-protect` for the file.
