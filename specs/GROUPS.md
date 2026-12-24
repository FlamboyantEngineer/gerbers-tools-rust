# Groups and job files

Code: `src/groups.rs`. `group_files` finds the boards among many paths; `read_group` reads one of them;
`open_group` takes its files from a source, and `read_group_with_test_points` also returns the records of its netlists.

## GT-GROUP-1 Paths

- **1.1** Paths are relative and use `/`. A path with `:`, `\`, a NUL, or an empty, `.` or `..` part is
  left out.
- **1.2** Files count by extension only: Gerber, drill, netlist and job extensions (`src/layers.rs`). A `txt`
  file counts only beside artwork of the same board name. `group_files` asks its callback for job files and
  opens nothing else.
- **1.3** The board name of a file is its name without the part that names a layer (also in words, as
  `copper_top` or `solder_mask_bottom`, GT-LAYER-3.5), plating, a drill layer
  pair, KiCad's name of a layer of closed vias (`-filling-front-back`, `-plugging-front`),
  `-job`, or Altium's `Fabrication Testpoint Report for`. Case does not matter. A drill file whose whole name is that of some artwork keeps its digits (`amp_1_2.drl`).
  The parts of a drill name come off one by one (`amp-RoundHoles-Plated`, `amp-PTH-1-2`) until artwork in the
  folder has the name. A file named after its layer only (`copper_top.gbr`, `profile.gbr`, `drill_1_16.xln`) has no
  board name.

## GT-GROUP-2 Loose files

- **2.1** Files of one folder that no job claims form one group, unless two or more board names in it have
  more than one file each: then each name forms a group, and the files without a board name form one.
- **2.2** A group takes the board name, or, when it holds several names or several files without one, the folder's (`Gerbers` at the root).
- **2.3** A netlist joins the group of its name, else the only group of a folder without job files, else it
  stands alone.
- **2.4** Drill files in a folder `NC Drill` and netlists in `Test Points` join the artwork of the same name in
  the folder `Gerber` beside them, when only one such folder has it.
- **2.5** Groups come sorted by the path of their first file.

## GT-GROUP-3 Job files

- **3.1** A `.gbrjob` file is JSON, in UTF-8 or Latin-1 (GT-CORE-1.9). Read are `FilesAttributes[].Path`, `FileFunction` (a string or a list of
  strings), `FilePolarity`, and `GeneralSpecs.LayerNumber`, `BoardThickness` (mm, above 0 and below 1000)
  and `Finish`. The rest is ignored, `MaterialStackup` and `DesignRules` too.
- **3.2** A `Path` is taken from the job's folder; `..` works inside the given files. An absolute path, or
  one with `:`, is not followed. An entry with a `FileFunction` may name a file with any extension. Case is ignored when that leaves one file. An entry whose file is missing
  is left out without a note.
- **3.3** The documents of the group are the job file, its files in order, then the drill files and netlists
  of the same board name in its folder. A netlist of another name is taken when it is the only one and
  nothing else in the folder could own it.
- **3.4** Jobs may share files. A job that cannot be read is a group of its own, so that opening it shows why.

## GT-GROUP-4 Reading

- **4.1** The first document is the job file, if there is one. Then its files are read with the functions and
  polarity it gives, after the files' own attributes (GT-LAYER-2.1). Without a job file the documents are
  read as a set.
- **4.2** Errors: no documents (`Error::NoFiles`); a job file that is not first (`MisplacedJob`); a job that is
  not JSON, has no `FilesAttributes` list, or none of whose files is given (`Manifest`). `open_group` also has those of 4.5.
- **4.3** `read_group_with_test_points` returns every point of the netlists, at the positions of the file, with
  the net names of the board (GT-NET-6).
- **4.4** `open_group` reads the documents from an `ecad_model::files::SourceFiles`, one after another, and keeps none of
  them, except a drill file that does not declare its format. The design is that of `read_group_bytes`. With it come the
  documents that were read and those that were missing or unreadable.
- **4.5** There, a document that is missing or cannot be read is left out with the error
  `gerber.layers.unreadable-file`, which says why. When it is the job file, or when no document can be read, the
  group is an error (`Unreadable`).
