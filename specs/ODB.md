# ODB++ jobs

Code: `src/odb/mod.rs` (the job), `parse.rs` (files), `symbols.rs` (standard symbols), `build.rs` (the
board). Entry points: `odb::read_archive`, `odb::read_files`, `odb::steps`, `odb::is_job_archive`,
`odb::is_job_archive_in`, `odb::is_odb_tree`, `odb::find_jobs`, `odb::is_job_file`, `odb::open_job`,
`odb::open_archive`, `odb::job_steps`, `odb::archive_steps`. Archives are in [ARCHIVES.md](ARCHIVES.md).

## GT-ODB-1 The job

- **1.1** A job is a set of paths with a `matrix/matrix` file, at the root or below one leading folder path
  (the shortest one counts, the first of several). Paths ignore case and may use `\`. Only the folders of GT-ODB-1.6 are read.
- **1.2** A file may be packed by gzip or `compress`, with the suffix `.z`, `.Z` or `.gz` or without one: its
  first bytes decide. A plain file wins over a packed one of the same name. A file that cannot be unpacked
  is missing for the reader, with `odb.job.damaged-file`. So is an attribute list or a netlist where a zip is damaged;
  damage in the files that the board needs is an error (GT-ARCHIVE-3.3).
- **1.3** Text is UTF-8, or Latin-1 when it is not valid UTF-8.
- **1.4** Errors: no `matrix/matrix` (`Error::NotAJob`), a matrix that cannot be read or has no steps (`Matrix`),
  a step asked for that does not exist (`MissingStep`), and those of the archive (GT-ARCHIVE-3.3). A design that is returned always has a board.
- **1.5** `misc/info` gives the version (`ODB_VERSION_MAJOR.MINOR`), the generator (`SAVE_APP`, else
  `ODB_SOURCE`) and the default `UNITS`. No version is refused.
- **1.6** `find_jobs` lists the unpacked jobs among paths with `/`: one for each folder that holds a `matrix/matrix`,
  plain or packed, with the files in its folders `matrix`, `misc`, `steps`, `symbols` and `fonts`, in any case of
  letters. Other files beside them are not part of the job. `is_job_file` asks the same of one path.
  Discovery, `is_job_file` and opening ignore letter case, leading `./` and extra separators
  after the job folder. For example, `fab//matrix/matrix` and `fab/steps/pcb/profile`
  belong to one job. The two names in `matrix/matrix` still need a single separator.
  The filesystem root `/` stays separate from the current folder.
  When several paths name the same file, the first plain one wins, or the first packed one
  if all are packed. The job keeps the spelling of its selected matrix and its folder.
- **1.7** `is_archive_name` goes by the extension: `tgz`, `tar.gz`, `tar`, `tar.z`, `zip`, `odb`, `odb++` or `odbpp`.
  The contents decide.
- **1.8** `open_job` reads an unpacked job from an `ecad_model::files::SourceFiles`: only the files the board needs, one
  after another. Both `open_job` and `job_steps` ask the source for the matrix once.
  A file that is missing or cannot be read counts as missing, with the error
  `odb.job.unreadable-file`, which says why; when it is the matrix, the job is an error (`Unreadable`).
  `open_archive` does the same for an archive.

- **1.9** When there are more jobs than the one read, `odb.job.several` names their folders. One that the job keeps in
  a folder of its own, such as `user` or `input`, is not named. `Options::root` picks a job by its
  folder (`JobFiles::root`), in any case of letters; without a job there it is `NotAJob`. The jobs of an archive are listed by `find_jobs` over
  `archive::entry_names`.

- **1.10** `read_files_with`, `read_archive_with`, `open_job_with` and `open_archive_with` read the same and give a `JobRead`:
  the design with the name of the step, the rows of the matrix and what the step has for each, the contours of the
  profile that do not close, the netlist (GT-ODB-12), and the thickness that the job states (GT-ODB-10.4), also when the board has another one.

## GT-ODB-2 Step

- **2.1** `Options::step` names the step, in any case of letters. Without it: the first step with `eda/data` or
  a component layer that is no panel, else the first with such data, else the first that is no panel, else
  the first. An empty name, or one with a `/` or `\`, is no step, even if listed in the matrix. When there are several,
  the note `odb.job.step` names them.
- **2.2** A panel (a `STEP-REPEAT` in `stephdr`) is not expanded: only its own features are read, with the
  note `odb.job.panel`.

- **2.3** `steps`, `job_steps` and `archive_steps` list the steps in matrix order for a tree in memory, a source of files and an
  archive. A `Step` says whether it is a panel, whether it has `eda/data` or a component layer (`parts`), and whether
  it is the one that 2.1 reads by itself (`preferred`).

## GT-ODB-3 Units

- **3.1** Each file declares its units (`UNITS=` or `U`, in any case of letters, before the first record with a
  coordinate); if not, the job's count, else inches. This holds for user symbols too.
- **3.2** Coordinates are inches or millimetres, symbol sizes mils or micrometres. An `I` or `M` after a symbol
  in the `$` table sets the unit of that symbol.

## GT-ODB-4 Layers

- **4.1** Matrix rows are read by `ROW`. `SIGNAL`, `POWER_GROUND` and `MIXED` rows are copper, the first the top
  and the last the bottom. A negative one is listed in `Board::negative_planes`.
- **4.2** `SOLDER_MASK`, `SOLDER_PASTE` and `SILK_SCREEN` are on the top when above the first copper row, on the
  bottom when below the last. Without copper a name with `bot` is the bottom.
- **4.3** `DRILL` is the drill layer. `ROUT`, `DOCUMENT` and other rows, coverlays included, become user layers
  from number 4 on. Dielectric and component rows draw nothing.
- **4.4** Rows whose context is not `BOARD` are not read, with the note `odb.layers.misc`.
- **4.5** A copper row without a features file is empty, with the warning `odb.layers.missing`; for mask and
  drill rows it is a note.

## GT-ODB-5 Features

- **5.1** Read are `L` line, `A` arc, `P` pad, `S` surface with its contours, and `T` text; `B` barcodes are not
  drawn (`odb.features.barcode`). Another record gives `odb.features.unknown-record`.
  The notes about features name their layer.
- **5.2** A record that cannot be read gives `odb.features.bad-record` and keeps its number, so references from
  `eda/data` stay right. A surface without `SE` is closed, with `odb.features.unclosed-surface`. An unreadable
  contour record or pad orientation gives `odb.features.bad-record` too; the rest of the feature is kept.
- **5.3** Lines and arcs need a round or square symbol; others are skipped with `odb.features.line-symbol`
  (or `odb.features.symbol-index` when the table has no such number). A
  square symbol gives a line square ends that do not turn with it, and an arc round ends.
- **5.4** Orientations are 0 to 7 (quarter turns clockwise, 4 to 7 mirrored) and `8 <angle>` or `9 <angle>`, where 9 is
  mirrored. A feature is turned first and mirrored in X after that, as the ODB++ specification says.
- **5.5** Negative features are clear graphics. Copper drawn after the first negative feature of its layer stays
  graphics in file order, never tracks or zones, so the clearance does not cut it; the note
  `odb.layers.negative-order` counts them. Pads are drawn after all graphics, so a later negative feature is cut
  out of a pin's land, which becomes a custom one, or is no land when nothing is left. A via's land is only
  removed whole; `odb.layers.negative-land` counts lands that are cut but drawn whole.
- **5.6** A resized symbol (`-1 <symbol> <factor>`) is drawn at its own size, with `odb.features.resized`.
- **5.7** Text becomes a `BoardText` with its height, character width and line width (12 mil times its factor),
  drawn in the viewer's stroke font. The fonts of the job are not read. Negative text is left out, with
  `odb.features.negative-text`. A quote ends a text only before white space, `;` or the end of the line.
- **5.8** Islands of a surface can all come before the holes: a hole belongs to the innermost earlier island that
  contains it, else to the last one. A hole before any island is left out, with `odb.features.bad-record`.

## GT-ODB-6 Symbols

- **6.1** A symbol in `symbols/<name>/features` is used before a standard one of the same name. Its features are
  combined into filled areas, negative ones cut out. Text in symbols is not drawn. A land whose user symbol
  has the outline of the standard one keeps the standard shape. Lines, arcs and drills need a standard symbol
  and always use it.
- **6.2** Standard symbols: `r` `s` `rect` (with rounded `xr` or chamfered `xc` corners, all or the ones named)
  `oval` `di` `oct` `donut_r` `donut_s` `donut_sr` `donut_rc` `donut_o` `hex_l` `hex_s` `bfr` `bfs` `tri`
  `oval_h` `el` `thr` `ths` `s_ths` `s_tho` `sr_ths` `rc_ths` `rc_tho` `moire` `hole` `null`.
- **6.3** Rounded and square thermal forms are drawn alike: `thr` as `ths`, `s_tho` as `s_ths`, `rc_tho` as
  `rc_ths`, all with straight gaps. `sr_ths` is a square with a round inside, like `donut_sr`. A ring whose hole
  has no size is solid; one whose hole covers the outline draws nothing.
- **6.4** Any other symbol is not drawn; `odb.symbols.unknown` counts the features and gives five names.
  Notes about symbols name every layer that uses them, also inside other symbols.
- **6.5** Symbols nest up to 8 deep. A deeper one, or one that holds itself, is not drawn, with
  `odb.symbols.recursive`.

## GT-ODB-7 Nets and copper

- **7.1** `eda/data` gives the nets and, by feature number, what copper is: a component pin, a via, a trace or a
  plane. `$NONE$` is no net. The later of two nets that claim one feature gets it; `odb.eda.reference` counts
  these, and references to a component, layer or feature that does not exist.
  Without the file, `odb.eda.missing` warns, and copper has neither nets nor pads.
- **7.2** Pads and surfaces of a pin become pads of its component. Lands at the same place (within 1 µm) on several
  layers are one pad, with a shape for each layer that differs and the drill within it. The number is the
  name in the component's `TOP` record, else the package's pin name, else its position. A second record of the hole of a
  pin (both ends within 3 µm) is no other pad but a board hole, which keeps its record.
- **7.3** Lands with a circle, rectangle, rounded or chamfered rectangle, oval or octagon keep that shape;
  others become custom pads.
- **7.4** The features of a via with a plated hole become one via per hole, with the diameter on each layer.
  Lands that are not round are drawn as circles of their longer side (`odb.vias.shape`). Lands without a hole
  stay graphics with the net. A slot of a via is a slot without a net, with the note `odb.vias.slot`.
- **7.5** Round lines and arcs on positive copper become tracks, but in a job that has nets those stay graphics that
  have no net and are in no trace subnet: they are text and drawings in copper. Surfaces with a net become filled zones,
  everything else graphics.
- **7.6** KiCad's `DOCUMENT` layers `filling_<top>-<bottom>`, `capping_<top>-<bottom>`, `plugging_front|back` and
  `covering_front|back` hold a pad at each via that is closed that way. It is set as the `protection` of the via or
  plated hole there (within 3 µm); the first two only on those with the span of the layer. Pads at none give
  `odb.vias.no-hole-to-protect`. The layers are drawn too.
- **7.7** The features of a negative copper layer are all of its gaps, so `Board::plane_clearance` is 0 and the model adds no
  gaps of its own around pins and vias. None can hold the net of the plane. When the
  `PLN` subnets of `eda/data` name one net there, the layer gets a zone of that net without a fill, with the outline and the
  openings of the board. With several nets (a split plane) or none it gets no zone, and the note
  `odb.layers.negative-plane-net` names it.
- **7.8** `Via::mask` comes from the filled features of the mask layer on each side the via reaches, in the order of
  the file. A round opening centred on it (within 3 µm) gives its diameter, another one over its centre the
  diameter of its land; a negative one covers it again. Without an opening the via is covered. Openings of
  pads are drawings only: `Pad::mask` and `Pad::paste` are off, since setting them would draw each twice.
- **7.9** `Board::lengths` is empty. A host that wants them calls `Board::update_lengths`.
- **7.10** Components and what is made from one feature have the `ID` of the record in `id`. A pad has that of its
  uppermost land, or of its hole without one; a via that of its hole. Several areas of one feature have the same.

## GT-ODB-8 Drills

- **8.1** Pads and lines on a drill layer with a round or square symbol are holes and slots, and so is a pad with an
  oval one, as KiCad writes a slot. Another symbol gives
  `odb.drill.symbol`, arcs, surfaces and text `odb.drill.unsupported`.
- **8.2** Plated is decided by the tool table (`PLATED`, `VIA`, `NON_PLATED`), else the letter of a
  `hole` symbol (`p`, `v`, `n`), else the `.drill` attribute, else yes.
- **8.3** The span is `START_NAME` to `END_NAME`, in either order; without them, through. A row that is not copper
  stands for the nearest copper towards the other end. A name that is not in the matrix, or only one name, is
  read as through, with `odb.drill.span`.
- **8.4** A hole of no pin and no via is a board hole. Backdrills are left out, with the note
  `odb.drill.backdrill`.
- **8.5** Rout layers are drawings, not holes or cut-outs. A rout is a tool path: whether it cuts out the board,
  an opening or a slot, on which side of the path the material goes and whether the wall is plated depend on
  optional attributes and on conventions of the shop. Openings of the board come from the step profile. A layer
  that the model has no name for, such as this one or a document, has its `TYPE` in `LayerInfo::function`, with
  `ADD_TYPE` behind a comma.

## GT-ODB-9 Components

- **9.1** `CMP` records of the component layers give designator, position, rotation, side, footprint (the package
  name) and properties. The value is the property `VALUE`, else the part name; the part name is also the
  property `part_name`. `.comp_height` gives the height, and a part with `.no_pop` is not fitted
  (`Component::do_not_populate`), unless its value is 0.
- **9.2** A record without a readable position is left out, with `odb.components.record`; later ones keep their
  numbers. `COMP_+_TOP` is the top and `COMP_+_BOT` the bottom, wherever their rows are.
- **9.3** Packages of bottom parts are written as seen from below or from the top. The positions of the
  component's pins decide which; when they do not, the mirror flag does, and `odb.components.frame` warns when
  neither fits within 5 µm.
- **9.4** Package outlines are drawn on the fabrication layer of the side. There are no 3D models.
- **9.5** Attributes of a component whose name has no dot in front are the user's own. They become properties, with
  the name in lower case and the value `true` when they have none. A `PRP` record of the same name wins. A
  whole number that is also the index of a text is read as that text.

## GT-ODB-10 Outline and stack-up

- **10.1** The step's `profile` gives outlines and cut-outs, also drawn on the outline layer. Without one, or with
  an empty one, `odb.profile.missing` or `odb.profile.empty` warns.
- **10.2** The stack-up comes from the matrix order and each layer's `attrlist`: `.layer_dielectric` (the thickness
  of a dielectric or mask layer), `.dielectric_constant`, `.loss_tangent`. `DIELECTRIC_TYPE` and `DIELECTRIC_NAME` of the matrix say whether it
  is a core or a prepreg, and of which material. The thickness of a copper layer is the
  first of these that is given and positive:
  1. `.layer_dielectric` in the layer's units, in a job with `ODB_SOURCE=KiCad EDA`. KiCad 11 writes it for copper
     too, and puts micrometres in the weight of a metric job but ounces in that of an inch job.
  2. `.copper_weight`: ounces (34.8 µm each) in an inch file. In a metric file it is in micrometres, but a value
     below 5 is in ounces: some writers keep them, and the copper of a board is thicker than that. The note
     `odb.stackup.copper-weight` tells how a metric value up to 10 is read.
  3. One ounce.
- **10.3** It is kept only when there are dielectric layers and all have a thickness; the board thickness is then
  the sum of the copper, dielectric and mask thicknesses. If not, `THICKNESS` of a through drill
  layer's tool table counts, then `.board_thickness` (10.4), else 1.6 mm. Nor is it kept when two copper layers have no dielectric between
  them, unless `THICKNESS` agrees with the sum within 10 %; the note is `odb.stackup.partial`.
- **10.4** `FabricationData::thickness` is the thickness that the job states: `THICKNESS` of a through drill layer's tool
  table, else `.board_thickness` in the `attrlist` of the step, else in that of `misc`. The attribute is in mils or micrometres; a
  value that would be thinner than 20 µm is in inches or millimetres.
- **10.5** `FabricationData::assumed_layers` lists the copper layers of the stack-up that have one ounce because the job
  gives them no thickness.

## GT-ODB-11 Lands and holes

`Board::fabrication` has what the job says of lands and holes. Options are read by their number, as the
format orders them.

- **11.1** The function of a land is the first of these that a feature of it has: `.test_point` (`Test`), `.pad_usage` via
  (`Via`) or global or local fiducial (`Fiducial`), `.pad_usage` tooling hole, `.mount_hole`, `.tooling_hole` or `.mechanical`
  (`Mechanical`), `.smd` (`SurfaceMount`).
- **11.2** Without one, a pin has that of the mount type of its package pin in `eda/data`: `S`, `D` (`SurfaceMount`),
  `T`, `R`, `P` (`ThroughHole`), `H` (`Mechanical`); else `ThroughHole` when it has a hole that the job says is plated. Copper of a via subnet
  is `Via`. Any other land has none.
- **11.3** A land that became a `Pad` has a record of that owner when its use is known, and a `Via` always has one. Another positive pad feature on a positive
  copper layer has one of its first graphic, with its position, symbol size, shape and rotation. Without a function,
  a feature with a thermal or moire symbol or a longer side below 50 µm is no land.
- **11.4** Test points are lands with the function `Test`. `Board::test_points` stays empty: it is for pins without a
  pad.
- **11.5** Every hole has a record of its pad, via or `Hole`. Its function is `Microvia` with `.via_type` laser or photo, or a tool
  with `TYPE2` `LASER` or `PHOTO`; `Via` with `.via_type`, `.drill` via, `.pad_usage` via, a tool of `TYPE` `VIA` or a via
  subnet; `Mechanical` as in 11.1; `PressFit` with `.plated_type` press-fit, `TYPE2` `PRESS_FIT` or the mount type `P`. Else a
  hole of a pin is `Mechanical` with the mount type `H`, and `Component` when the job says that it is plated.
- **11.6** Its plating is `Stated` when 8.2 finds it, else `Unknown`. Its span is `Stated` when both ends of its layer
  are read (8.3), else `Unknown`. Its `source` is the drill layer, an index into `hole_sources`.
- **11.7** The tool is that of the D-code. The diameter of the hole is `Finished` when it is the `FINISH_SIZE` of the
  tool, else `Drilled` when it is its `DRILL_SIZE`, both within 1 µm, else `Unspecified`. `finished` is the `FINISH_SIZE` where that is another
  diameter. Sizes that are missing or 0 say nothing. A feature whose D-code names no tool, as KiCad writes them, has what all tools
  of its diameter and plating agree on.
- **11.8** `FabricationData::unstated` lists `Bga`, `Connector`, `Thermal` and `Castellated`: nothing
  that is read here tells such a land from others.

## GT-ODB-12 Netlist

- **12.1** `steps/<step>/netlists/cadnet/netlist` is read into `JobRead::netlist`, a `NetlistReport` like that of an
  IPC-D-356 file. `$<number> <name>` names a net, and `$NONE$` is no net. A point is
  `<net> <radius> <x> <y> <side> [<width> <height>] <end> <cover>`, in the units of the file, with `v` behind it for a via.
  A point without a width and a height is drilled, and its radius is that of the hole. KiCad writes the diameter there. The side is `T`, `D` (bottom), `B` (both) or `I` (inside).
  Lines with `H` or `#` in front are skipped. Any other record, or a net without a name line, gives `odb.netlist.bad-record`. The facts come from
  what KiCad writes; no job of another program was at hand.
- **12.2** A point is compared with the lands on its side whose centre or hole is within 50 µm: pads, vias and flashed
  copper. Without one, it is compared with the pads whose copper is around it. On none it is in `unplaced`, on lands without its net in `CheckCoverage::mismatched`, and on lands of its net
  and another in `ambiguous`. The nets of the board do not change. Shorts and open nets are not looked for.
- **12.3** The netlist is lined up with the lands as GT-NET-2.1 and 2.2 say, because KiCad moves it by the drill origin and
  not the layers. The notes are `odb.netlist.aligned` and `odb.netlist.misaligned`. `Placement::matched` is the share of its points
  with a land.

## Known gaps

- Not read: other netlists than `cadnet`, `matrix/stackup.xml`, `bom`, `extents`, `wheels`, `forms`, `flows`, the job's fonts, and symbol
  attributes. The holes of backdrill layers have no records.
- Panels are not expanded, routs are not holes, barcodes, negative text and resizing are not drawn.
- Of the system attributes of components only `.comp_height` and `.no_pop` are read. `.comp_ignore` says that a
  program may pass over a part, not that the part is left off the board.
- Of closed vias, only KiCad's layer names are known, not how other programs write them.
