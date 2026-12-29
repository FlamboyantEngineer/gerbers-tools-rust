# What a caller adds and learns

Code: `src/set.rs`, `src/lib.rs` (`read_set_with`) and `src/groups.rs` (`open_group_with`). `read_set`, `read_file`,
`read_group` and `open_group` are these two without options, and give the board only.

## GT-SET-1 Hints

A `FileHint` says what the caller knows about one file. It is found by the name of the file as the caller gives it:
`SourceBytes::name`, or the path in `GerberGroup::documents`. What it says counts more than the file, the job file and
the name. A hint for a file that is not there does nothing. The contents decide whether a file is Gerber, a drill
file or a netlist, whatever the hint.

- **1.1** `layer` and `negative` are for a Gerber file, in place of GT-LAYER-2, 3 and 6.1.
- **1.2** A copper layer that was given is never numbered again. Files that share a number (GT-LAYER-5.2) take the
  numbers that are left.
- **1.3** `plated` and `span` are for a drill file, also for a Gerber file on the drill layer, which then gives holes as
  one of GT-DRILL-7.2 does. The span is two copper layers counted from 1 at the top, in either order.
  `drill_format` is for an Excellon file (GT-DRILL-2.8).

## GT-SET-2 Reports

`SetRead::files` has a `FileReport` for each file that was read, in their order.

- **2.1** `kind` is what the file was read as. A Gerber file has the layer its graphics are on, after GT-LAYER-5.2 and
  user layers too. `function` is its file function, or that of the job file, also when it names no layer. `negative` is
  that of GT-LAYER-6.1.
- **2.2** For a drill file, `span` is that of its holes, and `drill_format` with `drill_format_assumed` is GT-DRILL-2.8,
  after the check against the artwork (GT-DRILL-2.6).
- **2.3** `position` is the place of a copper file from the top, counted from 1 (GT-STAT-2.2), and `objects` is how many
  objects a Gerber file draws, without clear ones and those without an area.

## GT-SET-3 The set

- **3.1** `SetRead::netlist` has the netlists with every record and what their check found (GT-NET-9).
- **3.2** `SetRead::thickness` is the thickness that a job file gives. Without one the board has the usual 1.6 mm, which is
  a guess.
- **3.3** `Design::source.generator` is the `TF.GenerationSoftware` of the first artwork that has one, else that of the
  job file: vendor, program and version with spaces between them.
- **3.4** `SetRead::declared` has the number of layers, the copper layers of the stack-up and the size that the job file
  gives, also when the stack-up is left out (GT-LAYER-5.3). `SetRead::profile` tells what the outline was made from and how
  many drawings do not close.
- **3.5** `Limits` lowers what a set may take (GT-LIMIT-1.1).
